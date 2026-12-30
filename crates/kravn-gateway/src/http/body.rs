//! El cuerpo de los pedidos. Se lee una sola vez, antes de elegir la ruta, como en Fastify: un JSON roto es
//! un 400 aunque la ruta pida sesión o no exista.

use super::error::ApiError;
use crate::contracts::schema::Schema;
use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{FromRequestParts, Request};
use axum::http::{header, request::Parts, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::convert::Infallible;
use std::time::Duration;

const LIMIT: usize = 5 * 1024 * 1024;
/// Cuánto puede tardar en llegar un cuerpo entero.
const TIMEOUT: Duration = Duration::from_secs(300);

/// El cuerpo ya leído. `value` es `None` si no vino ninguno.
#[derive(Debug, Clone, Default)]
pub struct Payload {
    pub value: Option<Value>,
    /// Los bytes tal como llegaron. Las firmas de los webhooks se calculan sobre ellos.
    pub raw: Bytes,
}

impl Payload {
    pub fn parse<T: DeserializeOwned>(&self, schema: &Schema) -> Result<T, ApiError> {
        Ok(schema.parse_as(self.value.as_ref())?)
    }
}

impl<S: Sync> FromRequestParts<S> for Payload {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        Ok(parts.extensions.get::<Self>().cloned().unwrap_or_default())
    }
}

pub async fn read(req: Request, next: Next) -> Response {
    match with_payload(req).await {
        Ok(req) => next.run(req).await,
        Err(error) => error.into_response(),
    }
}

async fn with_payload(req: Request) -> Result<Request, ApiError> {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return Ok(req);
    }
    // Se separa acá: el cuerpo no se puede compartir entre hilos mientras se espera.
    let (mut parts, body) = req.into_parts();
    let header = |name| {
        parts
            .headers
            .get(name)
            .map(|v| v.to_str().unwrap_or_default())
    };
    let length = header(header::CONTENT_LENGTH);
    let Some(content_type) = header(header::CONTENT_TYPE) else {
        let empty =
            header(header::TRANSFER_ENCODING).is_none() && matches!(length, None | Some("0"));
        return if empty {
            Ok(Request::from_parts(parts, body))
        } else {
            Err(ApiError::malformed(StatusCode::UNSUPPORTED_MEDIA_TYPE))
        };
    };
    let kind = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    // Los archivos los lee la ruta que los espera, de a partes.
    if kind == "multipart/form-data" {
        return Ok(Request::from_parts(parts, body));
    }
    let parse: fn(&[u8]) -> Option<Value> = match kind.as_str() {
        "application/json" | "application/scim+json" => json,
        "application/x-www-form-urlencoded" => |raw| Some(form(raw)),
        "text/plain" => |raw| Some(Value::String(String::from_utf8_lossy(raw).into_owned())),
        _ => return Err(ApiError::malformed(StatusCode::UNSUPPORTED_MEDIA_TYPE)),
    };

    let too_large = || ApiError::malformed(StatusCode::PAYLOAD_TOO_LARGE);
    if length
        .and_then(|l| l.parse::<usize>().ok())
        .is_some_and(|l| l > LIMIT)
    {
        return Err(too_large());
    }
    let raw = tokio::time::timeout(TIMEOUT, to_bytes(body, LIMIT))
        .await
        .map_err(|_| ApiError::malformed(StatusCode::REQUEST_TIMEOUT))?
        .map_err(|_| too_large())?;
    let value = parse(&raw).ok_or_else(|| ApiError::malformed(StatusCode::BAD_REQUEST))?;
    parts.extensions.insert(Payload {
        value: Some(value),
        raw: raw.clone(),
    });
    Ok(Request::from_parts(parts, Body::from(raw)))
}

/// Un cuerpo vacío vale `{}`: hay proxies que marcan como JSON los pedidos sin cuerpo.
fn json(raw: &[u8]) -> Option<Value> {
    if raw.trim_ascii().is_empty() {
        return Some(Value::Object(Map::new()));
    }
    let value = serde_json::from_slice(raw).ok()?;
    (!poisons_prototype(&value)).then_some(value)
}

/// Fastify rechaza las claves que en JavaScript alteran el prototipo de los objetos. Acá no harían nada,
/// pero lo que se guarda lo leen los paneles.
fn poisons_prototype(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            key == "__proto__"
                || (key == "constructor" && value.get("prototype").is_some())
                || poisons_prototype(value)
        }),
        Value::Array(items) => items.iter().any(poisons_prototype),
        _ => false,
    }
}

/// Una clave repetida se junta en una lista.
fn form(raw: &[u8]) -> Value {
    let mut out = Map::new();
    for (key, value) in form_urlencoded::parse(raw) {
        let value = Value::String(value.into_owned());
        match out.get_mut(&*key) {
            None => {
                out.insert(key.into_owned(), value);
            }
            Some(Value::Array(items)) => items.push(value),
            Some(first) => *first = Value::Array(vec![first.take(), value]),
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn read(content_type: Option<&str>, body: &str) -> Result<Option<Value>, StatusCode> {
        let mut req = Request::post("/").header(header::CONTENT_LENGTH, body.len());
        if let Some(content_type) = content_type {
            req = req.header(header::CONTENT_TYPE, content_type);
        }
        let req = req.body(Body::from(body.to_owned())).unwrap();
        let req = with_payload(req).await.map_err(|e| e.status())?;
        Ok(req
            .extensions()
            .get::<Payload>()
            .and_then(|p| p.value.clone()))
    }

    #[tokio::test]
    async fn json_accepts_a_charset_and_an_empty_body() {
        let kind = Some("Application/JSON; charset=utf-8");
        assert_eq!(read(kind, r#"{"a":1}"#).await, Ok(Some(json!({ "a": 1 }))));
        assert_eq!(read(kind, "  ").await, Ok(Some(json!({}))));
        assert_eq!(
            read(Some("application/scim+json"), "").await,
            Ok(Some(json!({})))
        );
    }

    #[tokio::test]
    async fn broken_json_and_prototype_keys_are_a_400() {
        for body in [
            "{roto",
            r#"{"__proto__":{}}"#,
            r#"[{"a":{"__proto__":1}}]"#,
            r#"{"constructor":{"prototype":1}}"#,
        ] {
            let got = read(Some("application/json"), body).await;
            assert_eq!(got, Err(StatusCode::BAD_REQUEST), "{body}");
        }
        let harmless = r#"{"constructor":"x"}"#;
        assert!(read(Some("application/json"), harmless).await.is_ok());
    }

    #[tokio::test]
    async fn an_unknown_type_is_a_415_and_no_body_is_fine() {
        let unsupported = Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(read(Some("application/xml"), "<a/>").await, unsupported);
        assert_eq!(read(None, "algo").await, unsupported);
        assert_eq!(read(None, "").await, Ok(None));
    }

    #[tokio::test]
    async fn a_body_over_the_limit_is_a_413_even_without_a_length() {
        let big = "a".repeat(LIMIT + 1);
        let got = read(Some("application/json"), &big).await;
        assert_eq!(got, Err(StatusCode::PAYLOAD_TOO_LARGE));
        let req = Request::post("/")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(big))
            .unwrap();
        let got = with_payload(req).await.unwrap_err();
        assert_eq!(got.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn forms_become_an_object() {
        let kind = Some("application/x-www-form-urlencoded");
        assert_eq!(
            read(kind, "a=1&b=x+y%2B&a=2&a=3").await,
            Ok(Some(json!({ "a": ["1", "2", "3"], "b": "x y+" })))
        );
    }
}
