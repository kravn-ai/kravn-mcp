//! Port en Rust del gateway MCP de Kravn. El proceso de cada slice está en `.kravn/agents/porter.md`.
//!
//! Slices portados hasta ahora:
//! - `version`: versión que reporta el gateway.
//! - `system`: `/healthz` y `/readyz`.
//! - `http`: headers de seguridad comunes y 404 de `/api`.
//! - `config`: `PORT` y `HOST` de arranque.
//!
//! Pendiente, con divergencia conocida frente al TS: fuera de `/api` el TS sirve la SPA del operador.

use axum::middleware::from_fn;

pub mod config;
pub mod http;
pub mod system;
pub mod version;

/// Router con todas las rutas portadas hasta el momento y la capa HTTP común.
pub fn app() -> axum::Router {
    system::routes()
        .fallback(http::not_found)
        .layer(from_fn(http::security_headers))
}

#[cfg(test)]
mod tests {
    use super::app;
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn send(path: &str) -> axum::response::Response {
        app()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn every_response_carries_the_security_headers() {
        let res = send("/healthz").await;
        assert_eq!(res.headers()["x-frame-options"], "DENY");
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
        assert_eq!(res.headers()["vary"], "Origin");
        assert!(res.headers().contains_key("content-security-policy"));
    }

    #[tokio::test]
    async fn an_unknown_api_route_is_a_json_404() {
        let res = send("/api/no-existe").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            res.headers()[header::CONTENT_TYPE],
            "application/json; charset=utf-8"
        );
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            &body[..],
            br#"{"error":{"code":"not_found","message":"Not found."}}"#
        );
    }

    #[tokio::test]
    async fn security_headers_also_cover_the_404() {
        let res = send("/api/no-existe").await;
        assert_eq!(res.headers()["x-frame-options"], "DENY");
    }
}
