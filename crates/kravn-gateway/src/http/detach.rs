//! Un pedido que cambia algo termina aunque el cliente corte.

use super::error::ApiError;
use crate::otel;
use axum::extract::Request;
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Al cortarse la conexión, hyper abandona el pedido en el punto en que esté. Eso dejaría escrituras a
/// medias, y permitiría probar contraseñas sin que el intento se cuente. En una tarea aparte sigue hasta el
/// final, como en Node.
pub async fn run(req: Request, next: Next) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    tokio::spawn(otel::inherit(next.run(req)))
        .await
        .unwrap_or_else(|_| ApiError::internal().into_response())
}
