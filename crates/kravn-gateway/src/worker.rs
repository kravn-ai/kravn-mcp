//! Leer un archivo ajeno, en un proceso aparte.
//!
//! Los formatos de oficina son complejos y vienen comprimidos: uno hecho a propósito puede pedir una memoria sin
//! fin, no terminar nunca o hacer fallar a quien lo lee. Acá eso cuesta un error y nada más: el proceso tiene un
//! tope de memoria y de tiempo, no recibe el entorno del gateway, y si se cae, se cae solo.
//!
//! El proceso es el mismo programa, llamado con [`ARG`]. Recibe el trabajo en una línea de JSON seguida del
//! archivo, y contesta por la salida.

use crate::text::extract;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{exit, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

const ARG: &str = "read-file";
/// Alcanza para una foto de 50 megapíxeles y para las planillas y los documentos de verdad. Se suma a lo que usan el
/// gateway y el intérprete: si cambia, cambia el tope de memoria del chart.
const MAX_MEMORY: usize = 640 * 1024 * 1024;
const MAX_TIME: Duration = Duration::from_secs(30);
/// Cuántos a la vez. Los demás esperan.
static TURNS: Semaphore = Semaphore::const_new(1);

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Job {
    /// El texto de un documento.
    Text { name: String, mime: String },
    /// Una foto HEIC como JPEG.
    Jpeg,
}

impl Job {
    fn run(&self, file: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::Text { name, mime } => Ok(serde_json::to_vec(&extract::read(name, mime, file)?)?),
            Self::Jpeg => jpeg(file),
        }
    }
}

/// Hace un trabajo en otro proceso. El error se le puede mostrar al usuario.
pub async fn run(job: Job, file: Vec<u8>) -> Result<Vec<u8>> {
    // Las pruebas de la biblioteca no son el programa: ahí se hace en el lugar. Lo demás, en `tests/worker.rs`.
    if cfg!(test) {
        return tokio::task::spawn_blocking(move || job.run(&file)).await?;
    }
    let program = std::env::current_exe().context("the file reader is not available")?;
    run_with(&program, &job, &file).await
}

pub async fn run_with(program: &Path, job: &Job, file: &[u8]) -> Result<Vec<u8>> {
    let _turn = TURNS.acquire().await?;
    let mut child = Command::new(program)
        .arg(ARG)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("the file reader is not available")?;
    let mut input = child
        .stdin
        .take()
        .context("the file reader is not available")?;
    let mut head = serde_json::to_vec(job)?;
    head.push(b'\n');
    let send = async move {
        // Si el otro lado ya contestó, no le interesa el resto.
        let _ = input.write_all(&head).await;
        let _ = input.write_all(file).await;
    };
    let done = async { tokio::join!(send, child.wait_with_output()).1 };
    // Se corta solo antes: esto es por si no pudo ni empezar.
    let done = tokio::time::timeout(MAX_TIME + Duration::from_secs(5), done).await;
    let done = done.map_err(|_| anyhow!("the file takes too long to read"))??;
    match done.status.code() {
        Some(0) => Ok(done.stdout),
        Some(1) => bail!("{}", String::from_utf8_lossy(&done.stderr).trim()),
        _ => bail!("the file could not be read"),
    }
}

/// Si a este proceso lo llamaron para leer un archivo, lo lee y termina. Va antes que todo lo demás.
pub fn serve_if_asked() {
    if std::env::args().nth(1).as_deref() == Some(ARG) {
        // Lo que se escribe por ahí le llega al usuario, y un fallo del lector no le dice nada.
        std::panic::set_hook(Box::new(|_| {}));
        let (code, out) = serve();
        let sent = match code {
            0 => std::io::stdout().write_all(&out),
            _ => std::io::stderr().write_all(&out),
        };
        exit(if sent.is_ok() { code } else { 2 });
    }
}

fn serve() -> (i32, Vec<u8>) {
    let failed = |text: &str| (1, text.as_bytes().to_vec());
    let (done, result) = channel();
    // Aparte, y con lugar de sobra para lo que esté muy anidado.
    let thread = std::thread::Builder::new().stack_size(256 * 1024 * 1024);
    let reader = thread.spawn(move || {
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input)?;
        let end = input.iter().position(|b| *b == b'\n');
        let end = end.context("no job")?;
        let job: Job = serde_json::from_slice(&input[..end])?;
        // Si esto falla sin avisar, el canal se cierra.
        let _ = done.send(job.run(&input[end + 1..]));
        anyhow::Ok(())
    });
    if reader.is_err() {
        return failed("the file reader is not available");
    }
    let start = std::time::Instant::now();
    loop {
        match result.recv_timeout(Duration::from_millis(5)) {
            Ok(Ok(out)) => return (0, out),
            Ok(Err(e)) => return failed(&e.to_string()),
            Err(RecvTimeoutError::Disconnected) => {
                return failed("the file is damaged and could not be read")
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let memory = memory_stats::memory_stats().map_or(0, |m| m.physical_mem);
        if memory > MAX_MEMORY {
            return failed("the file takes too much memory to read");
        }
        if start.elapsed() > MAX_TIME {
            return failed("the file takes too long to read");
        }
    }
}

fn jpeg(heic: &[u8]) -> Result<Vec<u8>> {
    let mut limits = heif_oxide::Limits::default();
    limits.max_pixels = 50_000_000;
    let image = heif_oxide::decode_bytes_with(heic, &limits)?;
    let (width, height) = (image.width.try_into()?, image.height.try_into()?);
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 85).encode(
        &image.to_rgba8(),
        width,
        height,
        jpeg_encoder::ColorType::Rgba,
    )?;
    Ok(out)
}
