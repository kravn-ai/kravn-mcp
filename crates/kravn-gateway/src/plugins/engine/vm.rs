//! Un motor de JavaScript con un plugin adentro. Es sincrónico: corre hasta que el plugin espera algo de afuera,
//! y ahí vuelve. De esperar se ocupa `worker.rs`.

use crate::logstore::{Level, LogStore};
use crate::plugins::api::{Host, Redirect, Request};
use crate::plugins::js;
use anyhow::{anyhow, bail, Context as _, Result};
use base64::prelude::{Engine as _, BASE64_STANDARD};
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{Context, Ctx, Function, Module, Object, Runtime, TypedArray};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

const PRELUDE: &str = include_str!("prelude.js");
/// Dónde queda, en el contexto, lo que devuelve el preludio.
const ENTRY: &str = "__kravn";

const STACK: usize = 512 << 10;
/// Lo que puede quedar esperando: pedidos y tiempos.
const MAX_WAITING: usize = 1000;
/// Un renglón más largo se corta.
const MAX_LINE: usize = 10_000;

/// Hasta dónde puede llegar un plugin.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Lo que puede ocupar.
    pub memory: usize,
    /// Cuánto puede correr sin esperar nada. Mientras corre no atiende otra llamada.
    pub burst: Duration,
    /// Cuánto puede tardar una llamada, con lo que espere.
    pub call: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 128 << 20,
            burst: Duration::from_secs(2),
            call: Duration::from_secs(30),
        }
    }
}

pub enum Outcome {
    /// Lo que devolvió, en JSON.
    Done(String),
    /// Lo que lanzó el plugin.
    Failed(String),
    /// El motor no dio más, o no pudo recibir la entrada: el plugin no llegó a decidir nada.
    Limit(String),
    /// Un gancho frenó el pedido.
    Denied(String),
}

/// Algo de afuera que el plugin espera.
pub enum Wait {
    Sleep(Duration),
    Fetch(Request),
}

/// Lo que llegó: el error, o los datos de la respuesta y su cuerpo.
pub type Arrived = Result<(String, Vec<u8>), String>;

pub enum Task {
    Load(Arc<str>),
    /// La entrada (`hook` o `server`), el número de llamada y lo que recibe.
    Call(&'static str, u64, String),
    Event(u32, Arrived),
}

#[derive(Default)]
struct Shared {
    outcomes: Mutex<Vec<(u64, Outcome)>>,
    waits: Mutex<Vec<(u32, Wait)>>,
    waiting: AtomicUsize,
    /// Se sabe después de cargarlo.
    id: OnceLock<String>,
    /// Hasta cuándo puede correr.
    deadline: Mutex<Option<Instant>>,
    stopped: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Vm {
    context: Context,
    runtime: Runtime,
    shared: Arc<Shared>,
    limits: Limits,
}

/// Se pasó del tiempo. El motor no se puede seguir usando: quedó por la mitad.
pub struct Stopped;

impl Vm {
    pub fn new(limits: Limits, host: Arc<dyn Host>, logs: Arc<LogStore>) -> Result<Self> {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(limits.memory);
        runtime.set_max_stack_size(STACK);
        runtime.set_loader(NoImports, NoImports);
        let shared = Arc::new(Shared::default());
        let clock = shared.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let late = lock(&clock.deadline).is_some_and(|d| Instant::now() > d);
            if late {
                clock.stopped.store(true, Ordering::Relaxed);
            }
            late
        })));
        let context = Context::full(&runtime)?;
        context.with(|ctx| {
            let prelude: Function = ctx.eval(PRELUDE)?;
            let entry: Object = prelude.call((native(&ctx, &shared, host, logs)?,))?;
            let hide = "(name, value) => { Object.defineProperty(globalThis, name, { value }); }";
            ctx.eval::<Function, _>(hide)?.call::<_, ()>((ENTRY, entry))
        })?;
        Ok(Self {
            context,
            runtime,
            shared,
            limits,
        })
    }

    pub fn name(&self, id: &str) {
        let _ = self.shared.id.set(id.to_owned());
    }

    /// Corre hasta que no quede nada por hacer sin esperar.
    pub fn run(&mut self, task: Task) -> Result<(), Stopped> {
        *lock(&self.shared.deadline) = Some(Instant::now() + self.limits.burst);
        // Si no entra, falla antes de que corra el plugin.
        let failed: fn(u64, String) -> (u64, Outcome) = match task {
            Task::Load(_) => |id, error| (id, Outcome::Failed(error)),
            _ => |id, error| (id, Outcome::Limit(error)),
        };
        let id = match task {
            Task::Load(_) => Some(0),
            Task::Call(_, id, _) => Some(id),
            Task::Event(..) => {
                self.shared.waiting.fetch_sub(1, Ordering::Relaxed);
                None
            }
        };
        self.context.with(|ctx| {
            if let Err(error) = enter(&ctx, task) {
                let error = thrown(&ctx, &error);
                lock(&self.shared.outcomes).extend(id.map(|id| failed(id, error)));
            }
            // Un paso que falla no frena a los demás: su promesa ya lo sabe.
            while ctx.drain_jobs().is_err() && !self.stopped() {}
        });
        *lock(&self.shared.deadline) = None;
        if self.stopped() {
            return Err(Stopped);
        }
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.shared.stopped.load(Ordering::Relaxed)
    }

    pub fn outcomes(&self) -> Vec<(u64, Outcome)> {
        std::mem::take(&mut lock(&self.shared.outcomes))
    }

    pub fn waits(&self) -> Vec<(u32, Wait)> {
        std::mem::take(&mut lock(&self.shared.waits))
    }

    /// Si espera algo. Sin nada que esperar, una promesa pendiente no se va a cumplir nunca.
    pub fn is_waiting(&self) -> bool {
        self.shared.waiting.load(Ordering::Relaxed) > 0
    }

    /// Si se quedó sin lugar: conviene empezar de nuevo.
    pub fn is_full(&self) -> bool {
        self.runtime.run_gc();
        let used = self.runtime.memory_usage().malloc_size;
        usize::try_from(used).map_or(true, |used| used > self.limits.memory / 4 * 3)
    }
}

fn entry<'js>(ctx: &Ctx<'js>, name: &str) -> rquickjs::Result<Function<'js>> {
    ctx.globals().get::<_, Object>(ENTRY)?.get(name)
}

fn enter(ctx: &Ctx, task: Task) -> rquickjs::Result<()> {
    match task {
        Task::Load(source) => {
            let module = Module::declare(ctx.clone(), "plugin", source.as_bytes())?;
            let (module, ready) = module.eval()?;
            entry(ctx, "load")?.call((0, ready, module.namespace()?))
        }
        Task::Call(kind, id, input) => entry(ctx, kind)?.call((id as f64, input)),
        Task::Event(token, Ok((meta, body))) => {
            // Una copia adentro del motor, para que cuente en su límite de memoria.
            let body = TypedArray::<u8>::new_copy(ctx.clone(), body)?;
            entry(ctx, "event")?.call((token, None::<String>, meta, body))
        }
        Task::Event(token, Err(error)) => entry(ctx, "event")?.call((token, error)),
    }
}

/// El texto de una falla.
fn thrown(ctx: &Ctx, error: &rquickjs::Error) -> String {
    let value = ctx.catch();
    // QuickJS lanza `null` cuando no le queda lugar ni para armar el error.
    if value.is_null() {
        return "out of memory".into();
    }
    let message = value.as_exception().and_then(|e| e.message());
    let text = || value.as_string().and_then(|s| s.to_string().ok());
    message.or_else(text).unwrap_or_else(|| error.to_string())
}

/// Un plugin es un solo archivo: no hay de dónde traer otro.
struct NoImports;

const NO_IMPORTS: &str = "a plugin must be a single self-contained module, and Node.js modules are not available. Bundle what it needs into the file.";

impl Resolver for NoImports {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        _: &str,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let text = format!("Cannot import '{name}': {NO_IMPORTS}");
        Err(rquickjs::Exception::throw_message(ctx, &text))
    }
}

impl Loader for NoImports {
    fn load<'js>(
        &mut self,
        _: &Ctx<'js>,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        Err(rquickjs::Error::new_loading_message(name, NO_IMPORTS))
    }
}

// ─── Lo que el preludio puede pedir ──────────────────────────────────────────────────────────────

/// Los bytes entran así. Salen en base64, que QuickJS hace solo: leer su memoria desde acá sería `unsafe`.
type Bytes<'js> = TypedArray<'js, u8>;

fn native<'js>(
    ctx: &Ctx<'js>,
    shared: &Arc<Shared>,
    host: Arc<dyn Host>,
    logs: Arc<LogStore>,
) -> rquickjs::Result<Object<'js>> {
    let out = Object::new(ctx.clone())?;
    let this = shared.clone();
    let settle = move |id: f64, kind: String, text: String| {
        let outcome = match kind.as_str() {
            "ok" => Outcome::Done(text),
            "deny" => Outcome::Denied(text),
            "limit" => Outcome::Limit(text),
            _ => Outcome::Failed(text),
        };
        lock(&this.outcomes).push((id as u64, outcome));
    };
    out.set("settle", Function::new(ctx.clone(), settle)?)?;
    let this = shared.clone();
    let log = move |line: String| {
        let id = this.id.get().map_or("(loading)", String::as_str);
        let line = format!("[plugin:{id}] {}", js::clip(&line, MAX_LINE));
        logs.add(Level::Info, line, None);
    };
    out.set("log", Function::new(ctx.clone(), log)?)?;
    let this = shared.clone();
    let start = move |ctx: Ctx, token: u32, kind: String, data: String, body: Option<String>| {
        let wait = match kind.as_str() {
            _ if this.waiting.load(Ordering::Relaxed) >= MAX_WAITING => {
                Err(anyhow!("too many requests and timers are waiting"))
            }
            "sleep" => data
                .parse()
                .map(|ms: f64| Wait::Sleep(Duration::from_secs_f64(ms / 1000.0)))
                .context("the delay is not valid"),
            _ => request(&data, body.as_deref()).map(Wait::Fetch),
        };
        let wait = check(&ctx, wait)?;
        this.waiting.fetch_add(1, Ordering::Relaxed);
        lock(&this.waits).push((token, wait));
        rquickjs::Result::Ok(())
    };
    out.set("start", Function::new(ctx.clone(), start)?)?;

    let encode = |ctx: Ctx<'js>, text: String| Bytes::new_copy(ctx, text);
    out.set("encode", Function::new(ctx.clone(), encode)?)?;
    let decode = |ctx: Ctx, bytes: String, fatal: bool| {
        let bytes = BASE64_STANDARD.decode(bytes).unwrap_or_default();
        let text = String::from_utf8(bytes);
        check_type(
            &ctx,
            match text {
                Err(_) if fatal => Err("The encoded data was not valid for encoding utf-8"),
                Err(error) => Ok(String::from_utf8_lossy(error.as_bytes()).into_owned()),
                Ok(text) => Ok(text),
            },
        )
    };
    out.set("decode", Function::new(ctx.clone(), decode)?)?;
    let random = move |ctx: Ctx<'js>, bytes: usize| Bytes::new_copy(ctx, host.random(bytes));
    out.set("random", Function::new(ctx.clone(), random)?)?;

    let url = |ctx: Ctx, text: String, base: Option<String>| {
        let base = base.map(|base| Url::parse(&base)).transpose();
        let url = base.and_then(|base| Url::options().base_url(base.as_ref()).parse(&text));
        check_type(&ctx, url.map(|url| parts(&url)).map_err(|_| "Invalid URL"))
    };
    out.set("url", Function::new(ctx.clone(), url)?)?;
    let change = |ctx: Ctx, href: String, part: String, value: String| {
        let url = Url::parse(&href).map_err(|_| "Invalid URL");
        check_type(&ctx, url.map(|url| parts(&changed(url, &part, &value))))
    };
    out.set("change", Function::new(ctx.clone(), change)?)?;
    let query = |text: String| {
        let pairs: Vec<_> = form_urlencoded::parse(text.as_bytes()).collect();
        json!(pairs).to_string()
    };
    out.set("query", Function::new(ctx.clone(), query)?)?;
    let form = |pairs: String| {
        let pairs: Vec<(String, String)> = serde_json::from_str(&pairs).unwrap_or_default();
        let mut out = form_urlencoded::Serializer::new(String::new());
        out.extend_pairs(pairs).finish()
    };
    out.set("form", Function::new(ctx.clone(), form)?)?;
    Ok(out)
}

fn check<T>(ctx: &Ctx, result: Result<T>) -> rquickjs::Result<T> {
    result.map_err(|e| rquickjs::Exception::throw_message(ctx, &e.to_string()))
}

fn check_type<T>(ctx: &Ctx, result: Result<T, &str>) -> rquickjs::Result<T> {
    result.map_err(|text| rquickjs::Exception::throw_type(ctx, text))
}

/// Las partes de una dirección, con los nombres de `URL`.
fn parts(url: &Url) -> String {
    use url::quirks;
    json!({
        "href": quirks::href(url),
        "origin": quirks::origin(url),
        "protocol": quirks::protocol(url),
        "username": quirks::username(url),
        "password": quirks::password(url),
        "host": quirks::host(url),
        "hostname": quirks::hostname(url),
        "port": quirks::port(url),
        "pathname": quirks::pathname(url),
        "search": quirks::search(url),
        "hash": quirks::hash(url),
    })
    .to_string()
}

/// Un cambio que no vale se ignora, como en `URL`.
fn changed(mut url: Url, part: &str, value: &str) -> Url {
    use url::quirks;
    let _ = match part {
        "protocol" => quirks::set_protocol(&mut url, value),
        "username" => quirks::set_username(&mut url, value),
        "password" => quirks::set_password(&mut url, value),
        "host" => quirks::set_host(&mut url, value),
        "hostname" => quirks::set_hostname(&mut url, value),
        "port" => quirks::set_port(&mut url, value),
        "pathname" => {
            quirks::set_pathname(&mut url, value);
            Ok(())
        }
        "search" => {
            quirks::set_search(&mut url, value);
            Ok(())
        }
        _ => {
            quirks::set_hash(&mut url, value);
            Ok(())
        }
    };
    url
}

#[derive(Deserialize)]
struct Asked {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    redirect: Value,
}

const METHODS: [&str; 7] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

fn request(data: &str, body: Option<&str>) -> Result<Request> {
    let asked: Asked = serde_json::from_str(data)?;
    let method = METHODS
        .iter()
        .find(|m| m.eq_ignore_ascii_case(&asked.method));
    let Some(method) = method else {
        bail!("'{}' is not a method that can be used.", asked.method);
    };
    let mut request = Request::new(method, asked.url);
    request.redirect = match asked.redirect.as_str() {
        Some("error") => Redirect::Error,
        Some("manual") => Redirect::Manual,
        _ => Redirect::Follow,
    };
    request.body = body.map(|b| BASE64_STANDARD.decode(b)).transpose()?;
    for (name, value) in asked.headers {
        request = request.header(name, value);
    }
    Ok(request)
}
