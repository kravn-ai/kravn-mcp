//! Sondas de salud. Espejo de `apps/gateway/src/routes/system.routes.ts` (`/healthz` y `/readyz`).
//!
//! Son públicas, sin autenticación, y responden `{"status":"ok"}` con 200. En el TS no escriben log
//! por petición (`logLevel: 'silent'`), porque k8s las llama cada pocos segundos.

use axum::{
    http::header,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};

use crate::http::JSON_UTF8;

pub fn routes() -> Router {
    Router::new()
        .route("/healthz", get(ok))
        .route("/readyz", get(ok))
}

async fn ok() -> Response {
    ([(header::CONTENT_TYPE, JSON_UTF8)], r#"{"status":"ok"}"#).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn get_response(path: &str) -> (StatusCode, String, String) {
        let res = routes()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let content_type = res
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            content_type,
            String::from_utf8(bytes.to_vec()).unwrap(),
        )
    }

    #[tokio::test]
    async fn healthz_answers_ok_without_auth() {
        let (status, content_type, body) = get_response("/healthz").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type, "application/json; charset=utf-8");
        assert_eq!(body, r#"{"status":"ok"}"#);
    }

    #[tokio::test]
    async fn readyz_answers_ok_without_auth() {
        let (status, _, body) = get_response("/readyz").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, r#"{"status":"ok"}"#);
    }
}
