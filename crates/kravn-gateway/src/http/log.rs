//! Una línea de log por pedido.

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use std::time::Instant;

/// Anota método, ruta, estado y demora. La consulta (`?…`) no se escribe: puede llevar un token. Las sondas
/// y las métricas no se anotan, porque se piden cada pocos segundos.
pub async fn requests(req: Request, next: Next) -> Response {
    let path = shown(req.uri().path()).to_owned();
    if matches!(path.as_str(), "/healthz" | "/readyz" | "/metrics") {
        return next.run(req).await;
    }
    let (method, start) = (req.method().clone(), Instant::now());
    let res = next.run(req).await;
    let (status, ms) = (res.status().as_u16(), start.elapsed().as_millis() as u64);
    tracing::info!(%method, url = path, status, ms, "request completed");
    res
}

/// La dirección de un webhook trae adentro lo que lo protege.
fn shown(path: &str) -> &str {
    match path.strip_prefix("/api/hooks/") {
        Some(_) => "/api/hooks/[redacted]",
        None => path,
    }
}
