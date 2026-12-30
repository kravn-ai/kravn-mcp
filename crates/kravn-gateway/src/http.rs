//! Capa HTTP común: headers de seguridad y 404. Espejo de lo que el TS aplica a todas las respuestas
//! (Fastify + helmet + cors) y de su handler de rutas no encontradas.
//!
//! Los valores de los headers son los del TS, copiados tal cual. Cambiarlos es una decisión de
//! seguridad: ver `.kravn/agents/security.md`.

use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderName, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

pub const JSON_UTF8: &str = "application/json; charset=utf-8";

/// Headers que el TS manda en cada respuesta, con sus valores exactos.
const SECURITY_HEADERS: &[(&str, &str)] = &[
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "no-referrer"),
    (
        "permissions-policy",
        "geolocation=(), microphone=(), camera=(), payment=()",
    ),
    (
        "strict-transport-security",
        "max-age=31536000; includeSubDomains",
    ),
    (
        "content-security-policy",
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'; form-action 'self'",
    ),
];

/// Agrega los headers de seguridad a toda respuesta, y `Vary: Origin` como lo hace el plugin de CORS.
pub async fn security_headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
    for (name, value) in SECURITY_HEADERS {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    res
}

/// Rutas del servidor: dentro de ellas lo desconocido es un 404 en JSON. `/oauth` no está a propósito,
/// porque `/oauth/consent` es una pantalla de la SPA.
const API_PREFIXES: &[&str] = &[
    "/api",
    "/mcp",
    "/scim",
    "/metrics",
    "/healthz",
    "/readyz",
    "/.well-known",
];

/// Compara por segmento: `/mcp/x` es de la API, `/mcp-endpoints` es una pantalla de la SPA.
fn is_api_path(path: &str) -> bool {
    API_PREFIXES.iter().any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// Respuesta de ruta no encontrada. En las rutas de la API es JSON, como en el TS. En el resto el TS
/// sirve la SPA del operador: eso todavía no está portado, así que por ahora responde 404 vacío.
pub async fn not_found(req: Request) -> Response {
    if is_api_path(req.uri().path()) {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, JSON_UTF8)],
            r#"{"error":{"code":"not_found","message":"Not found."}}"#,
        )
            .into_response();
    }
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::empty())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_security_headers_match_the_ts_values() {
        let map: std::collections::HashMap<_, _> = SECURITY_HEADERS.iter().copied().collect();
        assert_eq!(map["x-frame-options"], "DENY");
        assert_eq!(map["x-content-type-options"], "nosniff");
        assert_eq!(map["referrer-policy"], "no-referrer");
        assert!(map["content-security-policy"].contains("frame-ancestors 'none'"));
        assert!(map["strict-transport-security"].starts_with("max-age=31536000"));
        assert_eq!(SECURITY_HEADERS.len(), 6);
    }

    #[test]
    fn api_prefixes_match_whole_path_segments() {
        for path in [
            "/api",
            "/api/x",
            "/mcp/abc",
            "/.well-known/x",
            "/scim/v2/Users",
        ] {
            assert!(is_api_path(path), "{path}");
        }
        for path in ["/", "/mcp-endpoints", "/apis", "/oauth/consent", "/x/api"] {
            assert!(!is_api_path(path), "{path}");
        }
    }

    #[test]
    fn json_content_type_keeps_the_charset_like_the_ts() {
        assert_eq!(JSON_UTF8, "application/json; charset=utf-8");
    }
}
