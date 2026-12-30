//! Con qué dirección se ve Kravn desde afuera. Espejo de `http/baseurl.ts`.

use crate::services::App;
use axum::extract::FromRequestParts;
use axum::http::{header, request::Parts};
use std::convert::Infallible;

/// Sin barra al final. Manda la configurada; si no hay, la que usó quien pide. Esa la elige el cliente:
/// sirve para responderle a él, no para mandar un secreto.
pub struct BaseUrl(pub String);

impl FromRequestParts<App> for BaseUrl {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Infallible> {
        let settings = app.settings.get();
        let configured = [&settings.general.public_url, &app.env.public_url];
        if let Some(url) = configured.into_iter().find(|url| !url.is_empty()) {
            return Ok(Self(url.strip_suffix('/').unwrap_or(url).to_owned()));
        }
        // Varios proxies se anotan en fila: el primero es el que vio al cliente.
        let first = |name: &str| {
            let value = parts.headers.get(name)?.to_str().ok()?;
            Some(value.split(',').next()?.trim()).filter(|v| !v.is_empty())
        };
        let scheme = first("x-forwarded-proto").unwrap_or("http");
        let host = first("x-forwarded-host")
            .or_else(|| first(header::HOST.as_str()))
            .unwrap_or("localhost");
        Ok(Self(format!("{scheme}://{host}")))
    }
}
