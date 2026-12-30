//! Desde dónde viene un pedido.

use super::error::ApiError;
use crate::auth::service::Client;
use crate::services::App;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::{header, request::Parts};
use std::net::SocketAddr;

impl FromRequestParts<App> for Client {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        // Sin la dirección de la conexión no hay límite de intentos posible: mejor fallar.
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .ok_or_else(|| anyhow::anyhow!("the server does not expose the peer address"))?
            .0;
        // Un byte raro no puede descartar el encabezado: escondería la IP real detrás de la del proxy.
        let forwarded: Vec<_> = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .map(|v| String::from_utf8_lossy(v.as_bytes()))
            .collect();
        let forwarded = forwarded.join(",");
        let user_agent = parts.headers.get(header::USER_AGENT);
        Ok(Self {
            ip: app.env.trust_proxy.client_ip(peer.ip(), Some(&forwarded)),
            user_agent: user_agent
                .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
                .unwrap_or_default(),
        })
    }
}
