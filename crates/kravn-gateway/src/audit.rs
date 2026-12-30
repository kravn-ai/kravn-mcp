//! Auditoría a prueba de cambios. Espejo de `audit/audit.service.ts`, con el mismo formato de cadena: la que
//! empezó un gateway la sigue y la verifica el otro.
//!
//! Cada evento lleva el hash del anterior, así que alterar uno rompe la cadena. Además sale por el log con
//! `audit: true`, para que quede una copia fuera de Kravn. La cadena es de cada réplica.

use crate::auth::AuthUser;
use crate::crypto::new_id;
use crate::db::audit::{append, count, last_hash, search, Filter, Record};
use crate::db::{now, Store};
use crate::outbound::{reason, Outbound, Route};
use crate::plugins::names::holds_secret;
use crate::settings::Settings;
use anyhow::Result;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};

const GENESIS: &str = "genesis";
const SEPARATOR: &str = "\u{1f}";

/// Nombres de campo cuyo valor no se guarda nunca.
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)pass(word|phrase)?|pwd|secret|token|bearer|authorization|cookie|authvalue|api[_-]?key|client_?secret|private|credential|session[_-]?id").unwrap()
});

#[derive(Debug, Default)]
pub struct Event<'a> {
    pub category: &'static str,
    pub action: String,
    /// Sin autor, es un evento del sistema.
    pub actor: Option<&'a AuthUser>,
    pub resource_type: Option<String>,
    pub resource_id: Option<String>,
    pub failed: bool,
    pub details: Value,
    pub ip: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Verification {
    pub ok: bool,
    pub checked: usize,
    pub total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broken_at: Option<String>,
}

pub struct Audit {
    db: Store,
    settings: Arc<Settings>,
    outbound: Arc<Outbound>,
    /// Cuántos envíos al webhook puede haber a la vez.
    sending: Arc<Semaphore>,
    /// El hash del último evento guardado. Se escribe de a uno: dos a la vez partirían la cadena.
    last: Mutex<String>,
}

impl Audit {
    pub async fn load(db: Store, settings: Arc<Settings>, outbound: Arc<Outbound>) -> Result<Self> {
        let last = last_hash(&db).await?.unwrap_or_else(|| GENESIS.into());
        Ok(Self {
            db,
            settings,
            outbound,
            sending: Arc::new(Semaphore::new(64)),
            last: Mutex::new(last),
        })
    }

    /// Guarda un evento y lo escribe en el log. Si la base falla, el evento queda igual en el log.
    pub async fn record(&self, event: Event<'_>) {
        let actor = event.actor;
        let mut last = self.last.lock().await;
        let mut record = Record {
            seq: 0,
            id: new_id(),
            ts: now(),
            category: event.category.into(),
            action: cut(&event.action, 191),
            actor_id: actor.map(|a| a.id.clone()),
            actor_email: actor.map(|a| cut(&a.email, 255)),
            actor_role: actor.map(|a| a.role.clone()),
            resource_type: event.resource_type.map(|t| cut(&t, 64)),
            resource_id: event.resource_id.map(|id| cut(&id, 191)),
            outcome: if event.failed { "failure" } else { "success" }.into(),
            // Puede venir de un encabezado: sin este corte, una larga haría fallar el guardado.
            ip: event.ip.map(|ip| cut(&ip, 64)),
            details: fit(redact(&event.details, 0)).to_string(),
            prev_hash: last.clone(),
            hash: String::new(),
        };
        record.hash = hash(&record);
        match append(&self.db, &record).await {
            Ok(()) => last.clone_from(&record.hash),
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "audit: cannot store the event");
            }
        }
        drop(last);
        tracing::info!(
            audit = true,
            schema = "kravn.audit.v1",
            id = record.id,
            ts = record.ts,
            category = record.category,
            action = record.action,
            actor_id = record.actor_id,
            actor_email = record.actor_email,
            actor_role = record.actor_role,
            resource_type = record.resource_type,
            resource_id = record.resource_id,
            outcome = record.outcome,
            ip = record.ip,
            details = record.details,
            prev_hash = record.prev_hash,
            hash = record.hash,
            "audit"
        );
        self.send_to_webhook(&record);
    }

    /// Una copia fuera de Kravn, para un SIEM. No demora ni hace fallar el cambio.
    fn send_to_webhook(&self, record: &Record) {
        let settings = self.settings.get();
        let url = settings.observability.audit_webhook_url.trim();
        if url.is_empty() {
            return;
        }
        let Ok(turn) = self.sending.clone().try_acquire_owned() else {
            tracing::warn!(
                id = record.id,
                "audit: the SIEM webhook is too slow, event not sent"
            );
            return;
        };
        let request = self.outbound.post(url, &Route::default());
        let request = request.map(|r| r.json(record).timeout(Duration::from_secs(10)));
        tokio::spawn(async move {
            let _turn = turn;
            let failure = match request {
                Err(error) => error.to_string(),
                Ok(request) => match request.send().await {
                    Err(error) => reason(&error),
                    Ok(res) if res.status().is_success() => return,
                    Ok(res) => format!("HTTP {}", res.status()),
                },
            };
            tracing::warn!(failure, "audit: SIEM webhook delivery failed");
        });
    }

    /// Recalcula la cadena de los últimos eventos y dice dónde se rompe.
    pub async fn verify(&self, limit: u32) -> Result<Verification> {
        let everything = Filter::default();
        let total = count(&self.db, &everything).await?;
        let mut records = search(&self.db, &everything, limit, 0).await?;
        records.reverse();
        let broken = records.iter().enumerate().find(|(i, record)| {
            let follows = *i == 0 || record.prev_hash == records[i - 1].hash;
            !follows || hash(record) != record.hash
        });
        Ok(Verification {
            ok: broken.is_none(),
            checked: broken.map_or(records.len(), |(i, _)| i + 1),
            total,
            broken_at: broken.map(|(_, record)| record.id.clone()),
        })
    }
}

/// Los campos en un orden fijo, separados por un carácter que no aparece en ellos.
fn hash(r: &Record) -> String {
    let empty = String::new();
    let optional = |v: &Option<String>| v.as_ref().unwrap_or(&empty).clone();
    let parts = [
        r.prev_hash.clone(),
        r.id.clone(),
        r.ts.clone(),
        r.category.clone(),
        r.action.clone(),
        optional(&r.actor_id),
        optional(&r.actor_email),
        optional(&r.actor_role),
        optional(&r.resource_type),
        optional(&r.resource_id),
        r.outcome.clone(),
        optional(&r.ip),
        r.details.clone(),
    ];
    let digest = Sha256::digest(parts.join(SEPARATOR));
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Cuánto ocupa como mucho el detalle de un evento.
const MAX_DETAILS: usize = 50_000;

/// Si el detalle no entra, saca los campos más grandes y lo dice. Cortar el texto escondería los últimos, y
/// quien hace el cambio elige el orden.
fn fit(mut details: Value) -> Value {
    if details.to_string().len() <= MAX_DETAILS {
        return details;
    }
    details["truncated"] = true.into();
    if let Some(body) = details["body"].as_object_mut() {
        let mut sizes: Vec<_> = body
            .iter()
            .map(|(k, v)| (v.to_string().len(), k.clone()))
            .collect();
        sizes.sort_unstable();
        let mut size: usize = sizes.iter().map(|(n, key)| n + key.len() + 4).sum();
        while size > MAX_DETAILS - 5000 {
            let Some((n, key)) = sizes.pop().filter(|(n, _)| *n > 40) else {
                break;
            };
            body[&key] = format!("[{n} bytes]").into();
            size -= n - 20;
        }
    }
    if details.to_string().len() > MAX_DETAILS {
        // Miles de campos chicos: ningún pedido legítimo es así.
        details["body"] = "[too many fields]".into();
    }
    details
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Tapa los secretos, por el nombre del campo o por lo que dice, y acorta lo enorme.
fn redact(value: &Value, depth: usize) -> Value {
    if depth > 6 {
        return "[deep]".into();
    }
    match value {
        Value::Array(items) => {
            let items = items.iter().take(200);
            items.map(|v| redact(v, depth + 1)).collect()
        }
        Value::Object(map) => {
            let fields = map.iter().map(|(key, value)| {
                let text = value.as_str().unwrap_or_default();
                let value = if SECRET.is_match(key) || holds_secret(key, text) {
                    "[redacted]".into()
                } else {
                    redact(value, depth + 1)
                };
                (key.clone(), value)
            });
            Value::Object(fields.collect::<Map<_, _>>())
        }
        Value::String(text) if holds_secret("", text) => "[redacted]".into(),
        Value::String(text) if text.chars().nth(2000).is_some() => {
            Value::String(cut(text, 2000) + "…")
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use crate::params;
    use serde_json::json;

    async fn load(db: &Store) -> Audit {
        let settings = Arc::new(Settings::load(db.clone()).await.unwrap());
        let outbound = Arc::new(Outbound::new(settings.clone()));
        Audit::load(db.clone(), settings, outbound).await.unwrap()
    }

    fn event(action: &str) -> Event<'static> {
        Event {
            category: "config",
            action: action.into(),
            details: json!({ "status": 200 }),
            ..Event::default()
        }
    }

    #[tokio::test]
    async fn the_chain_continues_after_a_restart() {
        for db in stores().await {
            let audit = load(&db).await;
            audit.record(event("uno")).await;
            audit.record(event("dos")).await;
            let audit = load(&db).await;
            audit.record(event("tres")).await;
            let all = audit.verify(1000).await.unwrap();
            assert_eq!((all.ok, all.checked, all.total), (true, 3, 3));
            let some = audit.verify(2).await.unwrap();
            assert_eq!((some.ok, some.checked, some.total), (true, 2, 3));
        }
    }

    #[tokio::test]
    async fn events_at_the_same_time_keep_one_chain() {
        for db in stores().await {
            let audit = load(&db).await;
            let all = ["a", "b", "c", "d"].map(|a| audit.record(event(a)));
            let [a, b, c, d] = all;
            tokio::join!(a, b, c, d);
            assert_eq!(audit.verify(1000).await.unwrap().checked, 4);
            assert!(audit.verify(1000).await.unwrap().ok);
        }
    }

    #[tokio::test]
    async fn changing_or_removing_an_event_is_detected() {
        for db in stores().await {
            let audit = load(&db).await;
            for action in ["uno", "dos", "tres"] {
                audit.record(event(action)).await;
            }
            let edit = "UPDATE audit_log SET action = ? WHERE action = ?";
            db.run(edit, params!["otra", "dos"]).await.unwrap();
            let found = audit.verify(1000).await.unwrap();
            assert_eq!((found.ok, found.checked), (false, 2));
            db.run("DELETE FROM audit_log WHERE action = ?", params!["otra"])
                .await
                .unwrap();
            let found = audit.verify(1000).await.unwrap();
            assert_eq!((found.ok, found.checked), (false, 2));
            assert!(found.broken_at.is_some());
        }
    }

    #[tokio::test]
    async fn a_very_long_ip_does_not_avoid_the_record() {
        for db in stores().await {
            let audit = load(&db).await;
            let long = Event {
                ip: Some("9".repeat(500)),
                resource_type: Some("x".repeat(500)),
                resource_id: Some("ñ".repeat(500)),
                ..event(&"a".repeat(500))
            };
            audit.record(long).await;
            assert_eq!(audit.verify(1).await.unwrap().total, 1);
        }
    }

    #[tokio::test]
    async fn the_webhook_gets_a_copy() {
        let (sent, mut got) = tokio::sync::mpsc::channel(1);
        let routes = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
                sent.send(body).await.unwrap();
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async { axum::serve(listener, routes).await });
        let db = stores().await.remove(0);
        let audit = load(&db).await;
        let patch = json!({ "observability": { "auditWebhookUrl": url } });
        audit.settings.update(&patch).await.unwrap().unwrap();
        audit.record(event("uno")).await;
        let body = got.recv().await.unwrap();
        assert_eq!(
            (&body["action"], &body["prevHash"]),
            (&json!("uno"), &json!("genesis"))
        );
    }

    // Los encabezados y el entorno de un servidor tienen el nombre que les puso alguien.
    #[test]
    fn a_secret_with_any_name_is_covered() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let details = json!({ "body": {
            "name": "Remoto",
            "headers": { "X-Key": "uno", "X-Raw": "Basic dos", "X-Team": "ventas" },
            "env": { "OPENAI_KEY": "tres", "DATABASE_URL": "postgres://a:cuatro@db/x" },
            "args": ["--with", token],
        } });
        let text = redact(&details, 0).to_string();
        for secret in ["uno", "dos", "tres", "cuatro", &token] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(text.contains("Remoto") && text.contains("ventas"));
    }

    #[test]
    fn secrets_are_covered_at_any_depth() {
        let details = json!({
            "body": { "email": "a@b.co", "password": "1", "list": [{ "client_secret": "2", "apiKey": "3" }] },
            "Authorization": "4", "long": "ñ".repeat(2001),
        });
        let text = redact(&details, 0).to_string();
        for secret in ["\"1\"", "\"2\"", "\"3\"", "\"4\""] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(text.contains("a@b.co") && text.contains('…'));
        let mut deep = json!("fondo");
        for _ in 0..10 {
            deep = json!({ "x": deep });
        }
        assert!(!redact(&deep, 0).to_string().contains("fondo"));
    }

    #[test]
    fn padding_a_request_does_not_hide_the_change() {
        let padding: Vec<_> = (0..200).map(|_| "x".repeat(2000)).collect();
        let body = json!({ "relleno": padding, "role": "admin", "n": 1 });
        let kept = fit(json!({ "status": 200, "body": body }));
        assert_eq!(
            (&kept["body"]["role"], &kept["truncated"]),
            (&json!("admin"), &json!(true))
        );
        assert!(kept.to_string().len() < 1000);
        let many: Map<_, _> = (0..9000).map(|i| (format!("campo{i}"), json!(i))).collect();
        let kept = fit(json!({ "status": 200, "body": many }));
        assert_eq!(kept["body"], "[too many fields]");
        let small = json!({ "status": 200, "body": { "a": 1 } });
        assert_eq!(fit(small.clone()), small);
    }

    #[test]
    fn the_hash_is_the_one_the_typescript_computes() {
        let record: Value =
            serde_json::from_str(include_str!("../tests/fixtures/audit.json")).unwrap();
        let text = |key: &str| record[key].as_str().map(str::to_owned);
        let stored = Record {
            seq: 0,
            id: text("id").unwrap(),
            ts: text("ts").unwrap(),
            category: text("category").unwrap(),
            action: text("action").unwrap(),
            actor_id: text("actorId"),
            actor_email: text("actorEmail"),
            actor_role: text("actorRole"),
            resource_type: text("resourceType"),
            resource_id: text("resourceId"),
            outcome: text("outcome").unwrap(),
            ip: text("ip"),
            details: text("details").unwrap(),
            prev_hash: text("prevHash").unwrap(),
            hash: String::new(),
        };
        assert_eq!(hash(&stored), text("hash").unwrap());
    }
}
