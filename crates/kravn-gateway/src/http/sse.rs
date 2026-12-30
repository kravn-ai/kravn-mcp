//! Respuestas que van llegando de a poco. Espejo de `routes/_sse.ts`.

use axum::http::{header, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use std::convert::Infallible;
use std::time::Duration;

/// Un proxy corta lo que pasa mucho tiempo callado: Cloudflare a los 100 segundos.
const HEARTBEAT: Duration = Duration::from_secs(25);

/// Los encabezados le piden a los proxies que no junten la respuesta para mandarla entera.
pub fn stream(
    events: impl Stream<Item = Event> + Send + 'static,
    heartbeat: Option<KeepAlive>,
) -> Response {
    let events = futures_util::StreamExt::map(events, Ok::<_, Infallible>);
    let heartbeat = heartbeat.unwrap_or(KeepAlive::new().interval(HEARTBEAT).text("hb"));
    let mut res = Sse::new(events).keep_alive(heartbeat).into_response();
    let headers = res.headers_mut();
    let no_cache = HeaderValue::from_static("no-cache, no-transform");
    headers.insert(header::CACHE_CONTROL, no_cache);
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    res
}
