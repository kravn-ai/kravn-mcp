//! El gancho que retiene un pedido hasta que lo aprueba una persona. Espejo de `plugins/approval-hook.ts`.
//!
//! Ante cualquier falla, el pedido no pasa.

use super::hooks::{Context, Hook, Point, Verdict};
use super::js::{number, stringify};
use super::names::is_secret;
use super::native_hooks::secrets::KNOWN;
use super::sdk::{Config, Manifest};
use crate::approvals::{Approvals, Held};
use crate::db::approvals::Approval;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const DOWN: &str =
    "The approval system is unavailable; this call was blocked for safety. Try again shortly.";

pub struct ApprovalGate {
    approvals: Arc<Approvals>,
    manifest: Manifest,
}

impl ApprovalGate {
    pub fn new(approvals: Arc<Approvals>) -> Self {
        let manifest = json!({
            "id": "approval-gate",
            "name": "Human Approval Gate",
            "version": "0.1.0",
            "type": "hook",
            "description": "Maker-checker for agent actions: a matching tool call is HELD until a human approves it. Approved → the call runs; denied → blocked; not decided within the timeout → blocked with a queue id to retry (bounded-wait). Configure which tools require approval (glob on tool name or server/tool) and the wait timeout. Fails closed and is multi-replica safe.",
            "author": "Kravn",
            "priority": 1,
            "configSchema": {
                "type": "object",
                "properties": {
                    "tools": {
                        "type": "array",
                        "items": { "type": "string" },
                        "x-kravn-source": "tools",
                        "title": "Tools requiring approval — pick from your active tools. (Power users: switch to JSON to add a glob like *delete* / *transfer*.)",
                    },
                    "timeoutSeconds": {
                        "type": "number",
                        "title": "Max seconds to hold the call waiting for approval (5–900)",
                        "default": 60,
                    },
                },
            },
        });
        Self {
            approvals,
            manifest: serde_json::from_value(manifest).expect("el manifiesto propio es válido"),
        }
    }

    async fn hold(&self, args: &Value, context: &Context<'_>, limit: Duration) -> Result<Approval> {
        let held = Held {
            server_id: context.server,
            tool: context.item,
            endpoint: context.endpoint,
            actor: context.actor,
            preview: stringify(&hide_secrets(args)),
        };
        let id = self.approvals.hold(held).await?;
        self.approvals.wait(&id, limit).await
    }
}

/// Tapa los campos que llevan una credencial, y las que se reconocen en cualquier texto. Nada más: quien decide
/// tiene que ver qué está aprobando.
fn hide_secrets(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            let fields = fields.iter().map(|(key, value)| {
                let value = if is_secret(key) {
                    "[redacted]".into()
                } else {
                    hide_secrets(value)
                };
                (key.clone(), value)
            });
            Value::Object(fields.collect())
        }
        Value::Array(items) => items.iter().map(hide_secrets).collect(),
        Value::String(text) => {
            let hidden = KNOWN.iter().fold(text.clone(), |text, known| {
                known.replace_all(&text, "[redacted]").into_owned()
            });
            hidden.into()
        }
        other => other.clone(),
    }
}

fn seconds(config: &Config) -> u64 {
    let n = number(config.get("timeoutSeconds"));
    let n = if n.is_nan() || n == 0.0 { 60.0 } else { n };
    n.clamp(5.0, 900.0) as u64
}

#[async_trait]
impl Hook for ApprovalGate {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn points(&self) -> &[Point] {
        &[Point::ToolCall]
    }

    async fn run(
        &self,
        _: Point,
        args: Value,
        config: &Config,
        context: &Context<'_>,
    ) -> Result<Verdict> {
        let patterns: Vec<_> = match config.get("tools") {
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
            Some(Value::String(one)) => vec![one.as_str()],
            _ => Vec::new(),
        };
        let patterns: Vec<_> = patterns
            .into_iter()
            .filter(|p| !p.trim().is_empty())
            .collect();
        let limit = seconds(config);
        let done = async {
            let (server, tool) = (context.server, context.item);
            if !self.approvals.needed(server, tool, &patterns).await? {
                return Ok(None);
            }
            let limit = Duration::from_secs(limit);
            self.hold(&args, context, limit).await.map(Some)
        };
        let row = match done.await {
            Ok(None) => return Ok(Verdict::Go(args)),
            Ok(Some(row)) => row,
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "approval gate error; the call is blocked");
                return Ok(Verdict::Deny(DOWN.into()));
            }
        };
        let some = |text: Option<String>| text.filter(|t| !t.is_empty());
        Ok(match row.status.as_str() {
            "approved" => Verdict::Go(args),
            "denied" => {
                let by = some(row.resolved_by).map_or_else(String::new, |by| format!(" by {by}"));
                let why = some(row.reason).map_or_else(String::new, |why| format!(": {why}"));
                Verdict::Deny(format!("Denied{by}{why}."))
            }
            _ => Verdict::Deny(format!(
                "Human approval required and not granted within {limit}s. Request queued as {}; ask an approver to approve it, then retry this call.",
                row.id
            )),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_approves_does_not_see_secrets() {
        let args = json!({ "to": "ana", "apiKey": "x", "deep": [{ "Password": "y", "n": 1.0 }] });
        assert_eq!(
            stringify(&hide_secrets(&args)),
            r#"{"to":"ana","apiKey":"[redacted]","deep":[{"Password":"[redacted]","n":1}]}"#
        );
        let key = format!("AKIA{}", "ABCD".repeat(4));
        let args =
            json!({ "author": "ana", "issueKey": "PROY-1", "nota": format!("usá {key} ya") });
        assert_eq!(
            stringify(&hide_secrets(&args)),
            r#"{"author":"ana","issueKey":"PROY-1","nota":"usá [redacted] ya"}"#
        );
    }

    #[test]
    fn the_wait_has_limits() {
        for (value, expected) in [
            (json!(null), 60),
            (json!(1), 5),
            (json!("30"), 30),
            (json!(1e9), 900),
            (json!("x"), 60),
        ] {
            let config = json!({ "timeoutSeconds": value });
            assert_eq!(seconds(config.as_object().unwrap()), expected, "{value}");
        }
    }
}
