//! Desde dónde viene un pedido.

use super::error::ApiError;
use crate::auth::service::Client;
use crate::config::Env;
use crate::services::App;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::{header, request::Parts, Extensions, HeaderMap};
use std::net::SocketAddr;

/// La IP del cliente, salteando los proxies de confianza. `None` si no se conoce la conexión.
pub fn client_ip(env: &Env, headers: &HeaderMap, extensions: &Extensions) -> Option<String> {
    let ConnectInfo(peer) = extensions.get::<ConnectInfo<SocketAddr>>()?;
    // Un byte raro no puede descartar el encabezado: escondería la IP real detrás de la del proxy.
    let forwarded: Vec<_> = headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()))
        .collect();
    let forwarded = forwarded.join(",");
    Some(env.trust_proxy.client_ip(peer.ip(), Some(&forwarded)))
}

impl FromRequestParts<App> for Client {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        // Sin la dirección de la conexión no hay límite de intentos posible: mejor fallar.
        let ip = client_ip(&app.env, &parts.headers, &parts.extensions)
            .ok_or_else(|| anyhow::anyhow!("the server does not expose the peer address"))?;
        let user_agent = parts.headers.get(header::USER_AGENT);
        Ok(Self {
            ip,
            user_agent: user_agent
                .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
                .unwrap_or_default(),
        })
    }
}
