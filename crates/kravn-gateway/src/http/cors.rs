//! Qué otros sitios pueden leer la API desde un navegador: solo los propios. Mismo comportamiento que
//! `@fastify/cors` con la configuración del TS.

use crate::config::Env;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;
use url::Url;

const METHODS: HeaderValue = HeaderValue::from_static("GET,HEAD,PUT,PATCH,POST,DELETE");

pub type Origins = Arc<Vec<String>>;

/// La dirección pública, la del chat y, fuera de producción, las de los servidores de desarrollo.
pub fn origins(env: &Env) -> Origins {
    let configured = [&env.public_url, &env.client_url]
        .into_iter()
        .filter_map(|url| Url::parse(url).ok())
        .map(|url| url.origin().ascii_serialization());
    let dev = ["http://localhost:5173", "http://localhost:5174"];
    let dev = dev.into_iter().filter(|_| !env.production);
    Arc::new(configured.chain(dev.map(str::to_owned)).collect())
}

pub async fn apply(State(origins): State<Origins>, req: Request, next: Next) -> Response {
    let origin = req.headers().get(header::ORIGIN).cloned();
    let allowed = origin
        .as_ref()
        .is_none_or(|o| origins.iter().any(|a| a.as_bytes() == o.as_bytes()));
    // Un origen ajeno sigue de largo, sin permiso: es el navegador el que no lo deja leer la respuesta.
    let mut res = if allowed && req.method() == Method::OPTIONS {
        preflight(origin.is_some(), req.headers())
    } else {
        next.run(req).await
    };
    let headers = res.headers_mut();
    let vary = match headers.remove(header::VARY) {
        Some(more) => [b"Origin, ", more.as_bytes()].concat(),
        None => b"Origin".to_vec(),
    };
    if let Ok(vary) = HeaderValue::from_bytes(&vary) {
        headers.insert(header::VARY, vary);
    }
    if let (true, Some(origin)) = (allowed, origin) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    res
}

/// La consulta previa del navegador.
fn preflight(has_origin: bool, asked: &HeaderMap) -> Response {
    if !has_origin || !asked.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD) {
        let kind = [(header::CONTENT_TYPE, "text/plain")];
        return (StatusCode::BAD_REQUEST, kind, "Invalid Preflight Request").into_response();
    }
    let mut res = StatusCode::NO_CONTENT.into_response();
    let headers = res.headers_mut();
    let vary = HeaderValue::from_static("Access-Control-Request-Headers");
    headers.insert(header::VARY, vary);
    headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, METHODS);
    if let Some(wanted) = asked.get(header::ACCESS_CONTROL_REQUEST_HEADERS) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, wanted.clone());
    }
    res
}
