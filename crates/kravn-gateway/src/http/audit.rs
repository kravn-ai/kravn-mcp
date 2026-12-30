//! Anota en la auditoría todo cambio hecho por la API de control: quién, qué, cuándo, desde dónde y cómo
//! terminó. Espejo del `onResponse` de `app.ts`.

use super::body::Payload;
use super::client::client_ip;
use crate::audit::Event;
use crate::auth::AuthUser;
use crate::services::App;
use axum::extract::{Request, State};
use axum::http::{header, Method};
use axum::middleware::Next;
use axum::response::Response;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::json;
use std::sync::{Arc, LazyLock, OnceLock};

/// Quién hizo el pedido. Lo completa la puerta (`auth::guard`) al reconocerlo.
#[derive(Clone, Default)]
pub struct Actor(Arc<OnceLock<AuthUser>>);

impl Actor {
    pub fn set(&self, user: &AuthUser) {
        let _ = self.0.set(user.clone());
    }
}

/// Lo que no es configuración: ingresos, chat y lecturas.
static SKIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/api/(bootstrap|logs|audit|conversations|projects|chat|auth/(login|register|logout|refresh|exchange|token)|oauth)\b").unwrap()
});

fn is_audited(method: &Method, path: &str) -> bool {
    let changes = matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    changes && path.starts_with("/api/") && !SKIP.is_match(path)
}

pub async fn changes(State(app): State<App>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    if !is_audited(req.method(), &path) {
        return next.run(req).await;
    }
    let actor = Actor::default();
    req.extensions_mut().insert(actor.clone());
    let method = req.method().clone();
    let body = req.extensions().get::<Payload>().cloned();
    let is_json = req.headers().get(header::CONTENT_TYPE).is_some_and(|v| {
        v.as_bytes()
            .to_ascii_lowercase()
            .starts_with(b"application/json")
    });
    let ip = client_ip(&app.env, req.headers(), req.extensions());

    let res = next.run(req).await;
    // Sin autor no hay cambio: son pedidos que la puerta rechazó.
    if let Some(actor) = actor.0.get() {
        let status = res.status().as_u16();
        let mut details = json!({ "status": status });
        // Los secretos se tapan por el nombre del campo: lo que no es un objeto JSON no se puede guardar.
        // Y de un pedido sin permiso alcanza con saber que se hizo.
        if let Some(Payload {
            value: Some(body),
            raw,
        }) = body
        {
            let refused = matches!(status, 401 | 403);
            details["body"] = if is_json && body.is_object() && !refused {
                body
            } else {
                format!("[{} bytes]", raw.len()).into()
            };
        }
        // Decodificada: escrita de otra forma, no se encontraría al buscar por el id.
        let path = percent_decode_str(&path).decode_utf8_lossy();
        let path = path.replace(char::is_control, "?");
        if path.chars().nth(150).is_some() {
            details["path"] = path.clone().into();
        }
        let mut parts = path.split('/').filter(|p| !p.is_empty()).skip(1);
        let event = Event {
            category: "config",
            action: format!("{method} {path}"),
            actor: Some(actor),
            resource_type: parts.next().map(str::to_owned),
            resource_id: parts.next().map(str::to_owned),
            failed: status >= 400,
            details,
            ip,
        };
        app.audit.record(event).await;
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_configuration_changes_are_audited() {
        for path in [
            "/api/users",
            "/api/teams/1/members",
            "/api/auth/sessions/x",
            "/api/chats",
        ] {
            assert!(is_audited(&Method::POST, path), "{path}");
        }
        for path in [
            "/api/auth/login",
            "/api/chat/x",
            "/api/logs/stream-ticket",
            "/mcp/x",
            "/api",
        ] {
            assert!(!is_audited(&Method::POST, path), "{path}");
        }
        assert!(!is_audited(&Method::GET, "/api/users"));
    }
}
