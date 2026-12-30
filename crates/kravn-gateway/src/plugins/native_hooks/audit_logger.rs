//! Un registro de cada llamada a una herramienta. Cada línea lleva un resumen de la anterior: si falta o se
//! cambió una, se nota.

use super::secrets::KNOWN;
use crate::logstore::{Level, LogStore};
use crate::plugins::hooks::{Context, Hook, Point, Verdict};
use crate::plugins::js;
use crate::plugins::patterns::Patterns;
use crate::plugins::sdk::{Config, Manifest};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

pub struct AuditLogger {
    manifest: Manifest,
    points: Vec<Point>,
    logs: Arc<LogStore>,
    /// El resumen de la última línea.
    previous: Mutex<String>,
}

impl AuditLogger {
    pub fn new(manifest: Manifest, points: Vec<Point>, logs: Arc<LogStore>) -> Self {
        Self {
            manifest,
            points,
            logs,
            previous: Mutex::new("genesis".into()),
        }
    }

    fn write(&self, record: &Value) {
        let body = record.to_string();
        // Con el candado puesto, el orden de los registros es el de la cadena.
        let mut previous = self.previous.lock().unwrap_or_else(|e| e.into_inner());
        let hash = Sha256::digest(format!("{previous}{body}"));
        let hash: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
        let start = &body[..body.len() - 1];
        let line = format!(
            "[plugin:{}] AUDIT {start},\"prev\":\"{previous}\",\"hash\":\"{hash}\"}}",
            self.manifest.id
        );
        self.logs.add(Level::Info, line, None);
        *previous = hash;
    }
}

/// El comienzo de un contenido, sin los secretos que se reconocen: los registros los lee más gente.
fn preview(content: &Value, max: usize) -> Result<Value> {
    let mut text = if content.is_null() {
        "{}".into()
    } else {
        js::stringify(content)
    };
    Patterns::own(&KNOWN).replace(&mut text, "[REDACTED_SECRET]")?;
    Ok(js::clip(&text, max).into())
}

#[async_trait]
impl Hook for AuditLogger {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn points(&self) -> &[Point] {
        &self.points
    }

    async fn run(
        &self,
        point: Point,
        content: Value,
        config: &Config,
        context: &Context<'_>,
    ) -> Result<Verdict> {
        let (event, field, setting) = match point {
            Point::ToolCall => ("tool.call", "args", "logArguments"),
            _ => ("tool.result", "result", "logResults"),
        };
        let mut record = json!({
            "event": event,
            "tool": context.item,
            "server": context.server,
            "vs": context.endpoint.filter(|id| !id.is_empty()),
            "actor": context.actor,
        });
        if config.get(setting) != Some(&Value::Bool(false)) {
            let max = config.get("previewChars").and_then(Value::as_f64);
            record[field] = preview(&content, max.unwrap_or(200.0) as usize)?;
        }
        self.write(&record);
        Ok(Verdict::Go(content))
    }
}
