//! El intérprete de Python de `kravn_run_python`: CPython compilado para WASI, corriendo en wasmtime. Espejo de
//! `interpreter/{executor,worker}.ts`, que usa Pyodide.
//!
//! El código lo escribe un modelo y se trata como hostil. Cada ejecución arranca un Python nuevo, con su memoria y
//! su disco (`fs.rs`), y al terminar no queda nada de ella. Lo único que alcanza del host está en `wasi.rs`.

mod fs;
mod wasi;
mod zlib;

use anyhow::{bail, Context, Result};
use fs::{Errno, Fs, ROOT};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Mutex};
use wasi::{Ctx, Exit};
use wasmtime::{Config, Engine, InstancePre, Linker, Module, Store, StoreLimitsBuilder, Trap};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MEMORY: usize = 768 << 20;
/// Lo que puede haber en el disco a la vez, contando los archivos que se le dan.
const MAX_DISK: usize = 128 << 20;
const MAX_NODES: usize = 4096;
const MAX_OUTPUT_BYTES: usize = 15 << 20;
const MAX_OUTPUT_FILES: usize = 10;
/// En unidades de UTF-16, como lo cuenta el TS.
const MAX_LOG: usize = 20_000;
/// La que usa CPython para probar esta compilación.
const MAX_STACK: usize = 16 << 20;

const WORK: &str = "/work";
/// 1980: antes de eso, un zip no puede guardar la fecha.
const BASE_TIME: u64 = 315_532_800_000_000_000;

pub struct Outcome {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
    pub outputs: Vec<Output>,
    pub timed_out: bool,
}

impl Outcome {
    fn failed(stderr: String) -> Self {
        Self {
            ok: false,
            stdout: String::new(),
            stderr,
            outputs: Vec::new(),
            timed_out: false,
        }
    }
}

pub struct Output {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Dónde está Python si no lo dice `KRAVN_PYTHON_DIR`: al lado del programa. Al desarrollar, donde lo deja
/// `scripts/fetch-python.sh`.
pub fn beside() -> PathBuf {
    if cfg!(any(test, debug_assertions)) {
        return Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/python");
    }
    let program = std::env::current_exe().unwrap_or_default();
    program.with_file_name("python")
}

/// Python listo para correr: el módulo compilado y el disco del que parte cada ejecución.
struct Ready {
    engine: Engine,
    python: InstancePre<Ctx>,
    base: Fs,
}

#[derive(Clone)]
pub struct Interpreter {
    /// Lo que baja `scripts/fetch-python.sh`.
    dir: PathBuf,
    timeout: Duration,
    /// Se prepara con el primer uso. Quien lo tiene tomado está corriendo: se corre de a uno, en orden de llegada.
    ready: Arc<Mutex<Option<Ready>>>,
}

impl Interpreter {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            timeout: TIMEOUT,
            ready: Arc::default(),
        }
    }

    pub async fn run(&self, code: String, files: Vec<(String, Vec<u8>)>) -> Outcome {
        let mut ready = self.ready.clone().lock_owned().await;
        let (this, (tx, rx)) = (self.clone(), oneshot::channel());
        // Un hilo propio, y no uno de tokio: son segundos de cálculo, necesita más pila y no tiene que demorar el
        // apagado. El turno se va con él, así que sigue tomado aunque quien pidió se haya ido.
        let thread = std::thread::Builder::new()
            .name("python".into())
            .stack_size(2 * MAX_STACK);
        let started = thread.spawn(move || {
            let done = this.prepare(&mut ready).map(|ready| ready.run(&code, files, this.timeout));
            let _ = tx.send(done.unwrap_or_else(|error| {
                tracing::warn!(error = %format!("{error:#}"), "the Python interpreter is not available");
                Outcome::failed(error.to_string())
            }));
        });
        if let Err(error) = started {
            return Outcome::failed(error.to_string());
        }
        rx.await
            .unwrap_or_else(|_| Outcome::failed("Interpreter worker exited unexpectedly.".into()))
    }

    fn prepare<'a>(&self, ready: &'a mut Option<Ready>) -> Result<&'a Ready> {
        if ready.is_none() {
            let started = Instant::now();
            *ready = Some(Ready::load(&self.dir)?);
            tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                "Python interpreter ready"
            );
        }
        Ok(ready.as_ref().expect("recién se guardó"))
    }
}

impl Ready {
    fn load(dir: &Path) -> Result<Self> {
        let wasm = dir.join("python.wasm");
        if !wasm.is_file() {
            let missing = anyhow::anyhow!("{} does not exist", wasm.display());
            return Err(missing.context("The Python runtime is not installed on this server: run crates/scripts/fetch-python.sh, or set KRAVN_PYTHON_DIR."));
        }
        let mut config = Config::new();
        config
            .epoch_interruption(true)
            .max_wasm_stack(MAX_STACK)
            // No se usa, pero wasmtime controla que no sea menor.
            .async_stack_size(MAX_STACK);
        let (engine, python) = compile(&config, &wasm)
            .map_err(|e| anyhow::anyhow!("{e:#}"))
            .context("The Python runtime cannot be loaded.")?;
        let mut base = Fs::new(usize::MAX / 2, usize::MAX / 2);
        for part in ["lib", "wheels"] {
            copy(&mut base, dir, part)
                .with_context(|| format!("The Python runtime cannot be read: {part}"))?;
        }
        base.save(
            "/lib/python3.14/zlib.py",
            include_bytes!("zlib.py"),
            BASE_TIME,
        )
        .map_err(|e| anyhow::anyhow!("zlib.py: {e:?}"))?;
        let mut ready = Self {
            engine,
            python,
            base,
        };
        let setup = include_str!("setup.py");
        let (store, end) = ready.start(ready.base.clone(), &["-c", setup], TIMEOUT * 10);
        if !matches!(end, End::Exit(0)) {
            let [_, err] = store.data().logs();
            bail!(
                "The Python library cannot be prepared: {end:?} {}",
                String::from_utf8_lossy(err)
            );
        }
        ready.base = store.into_data().fs;
        ready.base.freeze(MAX_DISK, MAX_NODES);
        Ok(ready)
    }

    /// Corre Python hasta que termina, falla o se le acaba el tiempo.
    fn start(&self, fs: Fs, args: &[&str], timeout: Duration) -> (Store<Ctx>, End) {
        let deadline = Instant::now() + timeout;
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY)
            .instances(1)
            .build();
        let args = ["python", "-I", "-X", "utf8"]
            .iter()
            .chain(args)
            .map(|a| a.to_string())
            .collect();
        let env = vec!["HOME=/tmp".to_owned()];
        // Un carácter ocupa hasta tres bytes por cada unidad de UTF-16.
        let ctx = Ctx::new(fs, limits, args, env, 3 * MAX_LOG, deadline);
        let mut store = Store::new(&self.engine, ctx);
        store.limiter(|ctx| &mut ctx.limits);
        store.set_epoch_deadline(1);
        // Se corre de a uno, así que adelantar la época corta a esta ejecución y a ninguna otra: el hilo que cuenta
        // el tiempo termina antes que ella.
        let end = std::thread::scope(|scope| {
            let (_running, stopped) = mpsc::channel::<()>();
            scope.spawn(move || {
                let left = deadline.saturating_duration_since(Instant::now());
                if stopped.recv_timeout(left) == Err(mpsc::RecvTimeoutError::Timeout) {
                    self.engine.increment_epoch();
                }
            });
            let python = self.python.instantiate(&mut store)?;
            store.data_mut().memory = python.get_memory(&mut store, "memory");
            python
                .get_typed_func::<(), ()>(&mut store, "_start")?
                .call(&mut store, ())
        });
        let end = match end {
            // Una espera de Python se corta al llegar la hora, y puede terminar sola antes que la interrupción.
            _ if Instant::now() >= deadline => End::Timeout,
            Ok(()) => End::Exit(0),
            Err(e) => match (e.downcast_ref::<Exit>(), e.downcast_ref::<Trap>()) {
                (Some(exit), _) => End::Exit(exit.0),
                (_, Some(Trap::Interrupt)) => End::Timeout,
                (_, Some(trap)) => End::Crash(trap.to_string()),
                _ => End::Crash(format!("{e:#}")),
            },
        };
        (store, end)
    }

    fn run(&self, code: &str, files: Vec<(String, Vec<u8>)>, timeout: Duration) -> Outcome {
        let mut fs = self.base.clone();
        let made = [WORK, "/tmp", "/run"]
            .into_iter()
            .try_for_each(|dir| fs.mkdir(ROOT, dir, BASE_TIME))
            .and_then(|()| fs.save("/run/main.py", include_bytes!("run.py"), BASE_TIME))
            .and_then(|()| fs.save("/run/cell.py", code.as_bytes(), BASE_TIME));
        let mut inputs = HashSet::new();
        let mut failed = made.err().map(|error| (error, "code"));
        for (name, bytes) in &files {
            let safe = base_name(name);
            if let Err(error) = fs.save(&format!("{WORK}/{safe}"), bytes, BASE_TIME) {
                failed = failed.or(Some((error, name)));
            }
            inputs.insert(safe);
        }
        if let Some((error, name)) = failed {
            return Outcome::failed(match error {
                Errno::Nospc => format!(
                    "The files do not fit in the sandbox ({} MB in total).",
                    MAX_DISK >> 20
                ),
                _ => format!("The file cannot be used because of its name: {name}"),
            });
        }
        // El nombre sale en los errores de Python, y es el que muestra Pyodide.
        let boot = "exec(compile(open('/run/main.py').read(), '<exec>', 'exec'))";
        let (store, end) = self.start(fs, &["-c", boot], timeout);
        let ctx = store.data();
        let [stdout, stderr] = ctx
            .logs()
            .map(|log| cut(&String::from_utf8_lossy(log), MAX_LOG).to_owned());
        match end {
            End::Timeout => Outcome {
                timed_out: true,
                ..Outcome::failed(format!(
                    "Execution timed out after {} ms.",
                    timeout.as_millis()
                ))
            },
            End::Crash(why) => Outcome {
                stdout,
                ..Outcome::failed(format!("{stderr}{why}"))
            },
            End::Exit(code) => Outcome {
                ok: code == 0,
                stdout,
                stderr,
                outputs: outputs(&ctx.fs, &inputs),
                timed_out: false,
            },
        }
    }
}

#[derive(Debug)]
enum End {
    Exit(i32),
    Timeout,
    Crash(String),
}

fn compile(config: &Config, wasm: &Path) -> wasmtime::Result<(Engine, InstancePre<Ctx>)> {
    let engine = Engine::new(config)?;
    let mut linker = Linker::new(&engine);
    wasi::link(&mut linker)?;
    let python = linker.instantiate_pre(&Module::from_file(&engine, wasm)?)?;
    Ok((engine, python))
}

/// El último nombre de una ruta, como `path.basename`.
fn base_name(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit('/').next().unwrap_or(path)
}

/// El principio de un texto, contado como JavaScript.
pub fn cut(text: &str, max: usize) -> &str {
    let mut units = 0;
    let end = text.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units > max
    });
    end.map_or(text, |(at, _)| &text[..at])
}

/// Los archivos que dejó en la carpeta de trabajo y no estaban, hasta los topes.
fn outputs(fs: &Fs, inputs: &HashSet<&str>) -> Vec<Output> {
    let mut out = Vec::new();
    let mut total = 0;
    let Ok(work) = fs.find(ROOT, WORK) else {
        return out;
    };
    for (_, name, ino) in fs.list(work, 0).into_iter().flatten() {
        // Las carpetas no tienen contenido: no salen.
        let Ok(bytes) = fs.bytes(ino) else {
            continue;
        };
        if inputs.contains(name) {
            continue;
        }
        total += bytes.len();
        if total > MAX_OUTPUT_BYTES || out.len() >= MAX_OUTPUT_FILES {
            break;
        }
        out.push(Output {
            name: name.chars().map(plain).collect(),
            bytes: bytes.to_vec(),
        });
    }
    out
}

/// Los nombres los elige el código y terminan en una descarga: sin saltos de línea, barras de Windows ni marcas
/// que den vuelta el texto y escondan la extensión.
fn plain(c: char) -> char {
    match c {
        '\\' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '_',
        c if c.is_control() => '_',
        c => c,
    }
}

/// Copia una carpeta del host al disco en memoria, sin seguir enlaces.
fn copy(fs: &mut Fs, dir: &Path, part: &str) -> Result<()> {
    let mut left = vec![part.to_owned()];
    while let Some(part) = left.pop() {
        fs.mkdir(ROOT, &part, BASE_TIME)
            .map_err(|e| anyhow::anyhow!("{part}: {e:?}"))?;
        for entry in std::fs::read_dir(dir.join(&part))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = format!("{part}/{}", entry.file_name().to_string_lossy());
            if kind.is_dir() {
                left.push(path);
            } else if kind.is_file() {
                let data = std::fs::read(entry.path())?;
                fs.save(&path, &data, BASE_TIME)
                    .map_err(|e| anyhow::anyhow!("{path}: {e:?}"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub mod tests;
