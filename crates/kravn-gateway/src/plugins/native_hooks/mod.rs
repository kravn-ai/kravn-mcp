//! Los ganchos incluidos: miran, cambian o frenan el contenido que pasa. Espejo de `native-hooks.ts`.
//!
//! Las fichas y los momentos de cada uno están en `manifests.json`, que saca del TS
//! `parity/vectors/native-hooks.mjs`.

mod audit_logger;
mod content_safety;
mod deny_list;
mod html;
mod injection;
mod pii;
mod secrets;
#[cfg(test)]
mod tests;
mod toon;

use super::hooks::{Context, Hook, Kind, Point, Verdict};
use super::manager::Code;
use super::patterns::Patterns;
use super::sdk::{Config, Manifest, ToolResult};
use crate::logstore::LogStore;
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

/// Lo que hace un gancho con un contenido. Un error es «no lo pude revisar», y el contenido no pasa.
trait Filter: Send + Sync + 'static {
    fn apply(&self, point: Point, content: Value, config: &Config) -> Result<Verdict>;
}

struct Native {
    manifest: Manifest,
    points: Vec<Point>,
    filter: Arc<dyn Filter>,
}

#[async_trait]
impl Hook for Native {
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
        let (filter, config) = (self.filter.clone(), config.clone());
        // Un contenido grande puede llevar un rato: no frena a los demás pedidos.
        let done = tokio::task::spawn_blocking(move || filter.apply(point, content, &config));
        let done = done.await.context("the hook stopped").flatten();
        Ok(done.unwrap_or_else(|error| {
            let (plugin, method, error) = (&self.manifest.id, point.method(), format!("{error:#}"));
            tracing::warn!(
                plugin,
                method,
                error,
                "content withheld: it was not checked"
            );
            withheld(&self.manifest, point, context.item)
        }))
    }
}

/// Lo que queda de un contenido que no se pudo revisar: el pedido se frena, y de la respuesta sale solo el
/// aviso. Quien administra ve la causa en los registros.
fn withheld(manifest: &Manifest, point: Point, item: &str) -> Verdict {
    let notice = format!(
        "Withheld: the '{}' plugin could not check this content.",
        manifest.id
    );
    Verdict::Go(match (point.kind(), point) {
        (Kind::Pre, _) => return Verdict::Deny(notice),
        (Kind::List, _) => json!([]),
        (_, Point::ResourceResult) => {
            json!({ "contents": [{ "uri": item, "mimeType": "text/plain", "text": notice }] })
        }
        (_, Point::PromptResult) => {
            json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": notice } }] })
        }
        _ => json!(ToolResult::error(notice)),
    })
}

/// Todos los incluidos. `secret` es el de la instalación.
pub fn all(logs: &Arc<LogStore>, secret: &str) -> Vec<Code> {
    let recorded: Vec<(Manifest, Vec<String>)> =
        serde_json::from_str(include_str!("manifests.json"))
            .expect("las fichas propias son válidas");
    let hook = |(manifest, points): (Manifest, Vec<String>)| -> Arc<dyn Hook> {
        let points = points.iter().filter_map(|p| Point::named(p)).collect();
        let filter: Arc<dyn Filter> = match manifest.id.as_str() {
            "secrets-redactor" => Arc::new(secrets::Redactor),
            "content-safety" => Arc::new(content_safety::Safety),
            "deny-list-filter" => Arc::new(deny_list::DenyList),
            "html-to-markdown" => Arc::new(html::Markdown),
            "safe-html" => Arc::new(html::Safe),
            "toon-encoder" => Arc::new(toon::Encoder),
            "prompt-injection-guard" => Arc::new(injection::Guard(logs.clone())),
            "pii-tokenizer" => Arc::new(pii::Tokenizer::new(secret)),
            "audit-logger" => {
                return Arc::new(audit_logger::AuditLogger::new(
                    manifest,
                    points,
                    logs.clone(),
                ))
            }
            id => unreachable!("falta el gancho {id}"),
        };
        Arc::new(Native {
            manifest,
            points,
            filter,
        })
    };
    recorded.into_iter().map(hook).map(Code::Hook).collect()
}

// ─── Lo que comparten ────────────────────────────────────────────────────────────────────────────

/// Pasa por todos los textos de un valor, sin contar los nombres de los campos.
fn each_text(value: &mut Value, change: &mut dyn FnMut(&mut String) -> Result<()>) -> Result<()> {
    match value {
        Value::String(text) => change(text),
        Value::Array(items) => items.iter_mut().try_for_each(|v| each_text(v, change)),
        Value::Object(fields) => fields.values_mut().try_for_each(|v| each_text(v, change)),
        _ => Ok(()),
    }
}

/// Un texto de la configuración, o el de fábrica si está vacío.
fn text<'a>(config: &'a Config, name: &str, default: &'a str) -> &'a str {
    let set = config.get(name).and_then(Value::as_str);
    set.filter(|text| !text.is_empty()).unwrap_or(default)
}

fn on(config: &Config, name: &str) -> bool {
    config.get(name) == Some(&Value::Bool(true))
}

/// Una lista de textos. Los vacíos no cuentan: como expresión, uno vacío coincide con cualquier cosa.
fn list<'a>(config: &'a Config, name: &str) -> impl Iterator<Item = &'a str> {
    let items = config.get(name).and_then(Value::as_array);
    let texts = items.into_iter().flatten().filter_map(Value::as_str);
    texts.filter(|text| !text.is_empty())
}

/// Agrega las expresiones que puso quien administra.
fn extra(patterns: &mut Patterns, config: &Config, flags: &str) -> Result<()> {
    list(config, "extraPatterns").try_for_each(|source| {
        let added = patterns.add(source, flags);
        added.with_context(|| format!("the pattern '{source}' cannot be used"))
    })
}
