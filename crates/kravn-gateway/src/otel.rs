//! Trazas de OpenTelemetry por OTLP/HTTP, si `KRAVN_OTEL_ENABLED` las pide. Espejo de `otel.ts`.
//!
//! Hay un tramo por pedido y uno por herramienta. Dicen qué se hizo, cuánto tardó y si falló; nunca con qué
//! datos: la dirección completa y el mensaje de un error pueden llevar un token, así que no se mandan.

use crate::config::{self, Hidden};
use crate::metrics::Handler;
use crate::outbound::{reason, Outbound, Route};
use crate::version::app_version;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{StatusCode, Url};
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

/// Los mismos números que usa por defecto el SDK de OpenTelemetry.
const MAX_QUEUE: usize = 2048;
const MAX_BATCH: usize = 512;
const EVERY: Duration = Duration::from_secs(5);
const EXPORT_TIMEOUT: Duration = Duration::from_secs(10);
/// Lo más que el cierre espera a que salga lo pendiente.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

/// Uno por proceso, como el log.
static TRACER: OnceLock<Tracer> = OnceLock::new();

struct Tracer {
    queue: mpsc::Sender<Value>,
    stop: CancellationToken,
    exporter: Mutex<Option<JoinHandle<()>>>,
}

tokio::task_local! {
    /// El tramo en curso, del que cuelgan los que se abran adentro.
    static CURRENT: Context;
}

#[derive(Clone, Copy)]
struct Context {
    trace: u128,
    span: u64,
}

/// Empieza a mandar trazas. Nunca corta el arranque: sin trazas, Kravn funciona igual.
pub fn start(config: &config::Otel, outbound: Arc<Outbound>) {
    // La dirección puede llevar una clave. Al log va solo el servidor.
    let server = Url::parse(&config.endpoint).map(|url| url.origin().ascii_serialization());
    let Ok(server) = server else {
        tracing::warn!(
            "OpenTelemetry init failed; continuing without tracing: the OTLP endpoint is not a URL"
        );
        return;
    };
    let (queue, spans) = mpsc::channel(MAX_QUEUE);
    let stop = CancellationToken::new();
    let exporter = Exporter {
        outbound,
        endpoint: config.endpoint.clone(),
        headers: headers(&config.headers),
        resource: json!({ "attributes": [
            attribute("service.name", config.service.as_str().into()),
            attribute("service.version", app_version().into()),
        ]}),
        failing: false,
    };
    let exporter = tokio::spawn(exporter.run(spans, stop.clone()));
    let tracer = Tracer {
        queue,
        stop,
        exporter: Mutex::new(Some(exporter)),
    };
    if TRACER.set(tracer).is_ok() {
        tracing::info!(service = %config.service, endpoint = %server, "OpenTelemetry tracing enabled");
    }
}

/// Manda lo pendiente. Un colector que no contesta no demora el cierre más que un momento.
pub async fn flush() {
    let Some(tracer) = TRACER.get() else { return };
    tracer.stop.cancel();
    let exporter = tracer
        .exporter
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(exporter) = exporter {
        if timeout(FLUSH_TIMEOUT, exporter).await.is_err() {
            tracing::warn!("some OpenTelemetry spans were not sent before shutting down");
        }
    }
}

/// Anota un trabajo como un tramo, dentro del que esté en curso. Con las trazas apagadas no arma nada.
pub async fn span<T, E>(
    name: impl FnOnce() -> String,
    about: impl FnOnce() -> Vec<(&'static str, Value)>,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    if TRACER.get().is_none() {
        return work.await;
    }
    let mut span = Span::new(name(), INTERNAL, about());
    let done = CURRENT.scope(span.context, work).await;
    span.failed = done.is_err();
    done
}

/// Un tramo por pedido, con la ruta declarada y no la dirección que llegó.
pub async fn requests(req: Request, next: Next) -> Response {
    if TRACER.get().is_none() {
        return next.run(req).await;
    }
    let method = req.method().to_string();
    let handler = req
        .extensions()
        .get::<Handler>()
        .cloned()
        .unwrap_or_default();
    let about = vec![("http.request.method", method.as_str().into())];
    let mut span = Span::new(String::new(), SERVER, about);
    let res = CURRENT.scope(span.context, next.run(req)).await;
    let (route, status) = (handler.route(), res.status());
    span.name = format!("{method} {route}");
    span.about.push(("http.route", route.into()));
    span.about
        .push(("http.response.status_code", status.as_u16().into()));
    span.failed = status.is_server_error();
    res
}

/// Para lo que sigue en otra tarea: conserva el tramo en curso.
pub fn inherit<F: Future>(work: F) -> impl Future<Output = F::Output> {
    let current = CURRENT.try_with(|current| *current).ok();
    async move {
        match current {
            Some(current) => CURRENT.scope(current, work).await,
            None => work.await,
        }
    }
}

// Los tipos de tramo de OTLP.
const INTERNAL: u8 = 1;
const SERVER: u8 = 2;

/// Se manda al soltarlo, así sale también el de un pedido que se cortó.
struct Span {
    name: String,
    kind: u8,
    context: Context,
    parent: Option<u64>,
    began: SystemTime,
    clock: Instant,
    about: Vec<(&'static str, Value)>,
    failed: bool,
}

impl Span {
    fn new(name: String, kind: u8, about: Vec<(&'static str, Value)>) -> Self {
        let parent = CURRENT.try_with(|current| *current).ok();
        // El cero no es un identificador válido.
        let context = Context {
            trace: parent.map_or_else(|| rand::random::<u128>().max(1), |p| p.trace),
            span: rand::random::<u64>().max(1),
        };
        Self {
            name,
            kind,
            context,
            parent: parent.map(|p| p.span),
            began: SystemTime::now(),
            clock: Instant::now(),
            about,
            failed: false,
        }
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(tracer) = TRACER.get() else { return };
        let began = self.began.duration_since(UNIX_EPOCH).unwrap_or_default();
        let ended = began + self.clock.elapsed();
        let about = std::mem::take(&mut self.about);
        let about: Vec<_> = about.into_iter().map(|(k, v)| attribute(k, v)).collect();
        let mut span = json!({
            "traceId": format!("{:032x}", self.context.trace),
            "spanId": format!("{:016x}", self.context.span),
            "name": self.name,
            "kind": self.kind,
            "startTimeUnixNano": began.as_nanos().to_string(),
            "endTimeUnixNano": ended.as_nanos().to_string(),
            "attributes": about,
            "status": if self.failed { json!({ "code": 2 }) } else { json!({}) },
        });
        if let Some(parent) = self.parent {
            span["parentSpanId"] = format!("{parent:016x}").into();
        }
        // Si la cola está llena se pierde el tramo: las trazas no frenan un pedido.
        let _ = tracer.queue.try_send(span);
    }
}

/// OTLP escribe los enteros como texto.
fn attribute(key: &str, value: Value) -> Value {
    let value = match value {
        Value::Number(n) => json!({ "intValue": n.to_string() }),
        Value::String(text) => json!({ "stringValue": text }),
        other => json!({ "stringValue": other.to_string() }),
    };
    json!({ "key": key, "value": value })
}

fn headers(pairs: &[(String, Hidden)]) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, Hidden(value)) in pairs {
        let parsed = (name.parse::<HeaderName>(), value.parse::<HeaderValue>());
        let (Ok(header), Ok(mut value)) = parsed else {
            tracing::warn!(name, "ignoring an invalid header for OpenTelemetry");
            continue;
        };
        value.set_sensitive(true);
        out.insert(header, value);
    }
    out
}

struct Exporter {
    outbound: Arc<Outbound>,
    endpoint: String,
    headers: HeaderMap,
    resource: Value,
    failing: bool,
}

impl Exporter {
    async fn run(mut self, mut spans: mpsc::Receiver<Value>, stop: CancellationToken) {
        loop {
            let mut batch = Vec::new();
            let deadline = tokio::time::Instant::now() + EVERY;
            while batch.len() < MAX_BATCH && !stop.is_cancelled() {
                let room = MAX_BATCH - batch.len();
                tokio::select! {
                    _ = spans.recv_many(&mut batch, room) => {}
                    () = sleep_until(deadline) => break,
                    () = stop.cancelled() => {}
                }
            }
            if stop.is_cancelled() {
                spans.close();
                // Cerrada la cola, esto no espera: junta lo que quedaba y termina en cero.
                while batch.len() < MAX_BATCH {
                    let room = MAX_BATCH - batch.len();
                    if spans.recv_many(&mut batch, room).await == 0 {
                        break;
                    }
                }
                if batch.is_empty() {
                    return;
                }
            }
            if !batch.is_empty() {
                self.export(batch).await;
            }
        }
    }

    async fn export(&mut self, spans: Vec<Value>) {
        let body = json!({ "resourceSpans": [{
            "resource": self.resource,
            "scopeSpans": [{ "scope": { "name": "kravn" }, "spans": spans }],
        }]});
        let sent = timeout(EXPORT_TIMEOUT, self.send(&body)).await;
        let sent = sent.unwrap_or_else(|_| Err("the collector took too long".into()));
        // Una línea al empezar a fallar, no una cada cinco segundos.
        if let (Err(error), false) = (&sent, self.failing) {
            tracing::warn!(error, "OpenTelemetry spans could not be sent");
        }
        self.failing = sent.is_err();
    }

    /// Insiste mientras el colector no esté o pida esperar. Quien llama pone el límite.
    async fn send(&self, body: &Value) -> Result<(), String> {
        let mut wait = Duration::from_secs(1);
        loop {
            let request = self.outbound.post(&self.endpoint, &Route::operator());
            let request = request.map_err(|e| format!("{e:#}"))?;
            let sent = request.headers(self.headers.clone()).json(body).send();
            let error = match sent.await {
                Ok(res) if res.status().is_success() => return Ok(()),
                Ok(res) => {
                    let error = format!("HTTP {}", res.status().as_u16());
                    if !matches!(
                        res.status(),
                        StatusCode::TOO_MANY_REQUESTS
                            | StatusCode::BAD_GATEWAY
                            | StatusCode::SERVICE_UNAVAILABLE
                            | StatusCode::GATEWAY_TIMEOUT
                    ) {
                        return Err(error);
                    }
                    error
                }
                Err(error) => reason(&error),
            };
            if wait > Duration::from_secs(4) {
                return Err(error);
            }
            sleep(wait).await;
            wait *= 2;
        }
    }
}
