//! Los errores de la API: siempre `{"error":{"code","message","details"?}}`.

use super::Json;
use crate::contracts::schema::Issues;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    details: Option<Box<Value>>,
    retry_after: Option<u64>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: None,
            retry_after: None,
        }
    }

    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }
    pub fn unauthorized(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, code, message)
    }
    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, message)
    }
    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
    pub fn account_disabled() -> Self {
        Self::forbidden("account_disabled", "This account is disabled.")
    }
    /// Un pedido que no se puede leer. No dice qué falló.
    pub fn malformed(status: StatusCode) -> Self {
        Self::new(status, "bad_request", "Malformed or invalid request.")
    }
    pub fn internal() -> Self {
        let status = StatusCode::INTERNAL_SERVER_ERROR;
        Self::new(status, "internal", "Internal server error.")
    }
    pub fn too_many_attempts(message: impl Into<String>, wait_seconds: u64) -> Self {
        let status = StatusCode::TOO_MANY_REQUESTS;
        Self {
            retry_after: Some(wait_seconds),
            ..Self::new(status, "too_many_attempts", message)
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
    pub fn message(&self) -> &str {
        &self.message
    }
    pub fn status(&self) -> StatusCode {
        self.status
    }
}

impl From<Issues> for ApiError {
    fn from(issues: Issues) -> Self {
        Self {
            details: Some(Box::new(issues.details())),
            ..Self::bad_request("validation", "Request validation failed.")
        }
    }
}

/// Una falla nuestra. El detalle va al log; afuera solo sale que hubo un error.
impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!(error = %format!("{error:#}"), "unhandled error");
        Self::internal()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut error = json!({ "code": self.code, "message": self.message });
        if let Some(details) = self.details {
            error["details"] = *details;
        }
        let mut response = (self.status, Json(json!({ "error": error }))).into_response();
        if let Some(seconds) = self.retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, seconds.into());
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    async fn text(error: ApiError) -> String {
        let body = error.into_response().into_body();
        String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap()
    }

    #[tokio::test]
    async fn an_internal_failure_does_not_leak_its_detail() {
        let error = anyhow::anyhow!("password authentication failed for user postgres");
        assert_eq!(
            text(error.into()).await,
            r#"{"error":{"code":"internal","message":"Internal server error."}}"#
        );
    }

    #[tokio::test]
    async fn details_only_appear_when_there_are_some() {
        assert_eq!(
            text(ApiError::not_found("Not found.")).await,
            r#"{"error":{"code":"not_found","message":"Not found."}}"#
        );
    }

    #[test]
    fn a_block_says_how_long_to_wait() {
        let response = ApiError::too_many_attempts("x", 42).into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "42");
    }
}
