//! Capa HTTP común a todas las rutas: cuerpo, origen, headers de seguridad, errores y panel.

pub mod audit;
pub mod base_url;
pub mod body;
pub mod client;
pub mod cors;
pub mod detach;
pub mod error;
pub mod log;
pub mod query;
pub mod security;
pub mod server;
pub mod sse;
pub mod ui;

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

pub const JSON_UTF8: &str = "application/json; charset=utf-8";

/// Una respuesta JSON, con el mismo `content-type` que manda el TS.
pub struct Json<T>(pub T);

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        match serde_json::to_string(&self.0) {
            Ok(text) => ([(header::CONTENT_TYPE, JSON_UTF8)], text).into_response(),
            Err(error) => {
                tracing::error!(%error, "cannot serialize a response");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}
