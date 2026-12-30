//! La prueba de un proveedor y la lista de sus modelos.

use super::{Access, Models};
use crate::contracts::llm::ProviderType;
use crate::db::llm::Provider;
use crate::plugins::js;
use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::Instant;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    pub ok: bool,
    pub model: String,
    pub latency_ms: u64,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct Found {
    pub models: Vec<String>,
    /// `live` si los dijo el proveedor, `catalog` si son los conocidos.
    pub source: &'static str,
    pub message: String,
}

impl Models {
    /// Pide la respuesta más corta posible, para ver si la dirección, la clave y el modelo andan.
    pub async fn test(&self, provider: &Provider, model: &str) -> Result<TestResult> {
        let access = self.access(provider)?;
        let first = provider.models.first().map_or("", String::as_str);
        let options = [model, &provider.default_model, first];
        let model = options.into_iter().find(|m| !m.is_empty()).unwrap_or("");
        let started = Instant::now();
        let outcome = self.ping(&access, model).await;
        Ok(TestResult {
            ok: outcome.is_ok(),
            model: model.to_owned(),
            latency_ms: started.elapsed().as_millis() as u64,
            message: outcome.err().unwrap_or_else(|| "OK".into()),
        })
    }

    async fn ping(&self, access: &Access, model: &str) -> Result<(), String> {
        if access.base.is_empty() {
            return Err("No base URL configured for this provider.".into());
        }
        if model.is_empty() {
            return Err("No model configured to test.".into());
        }
        let messages = json!([{ "role": "user", "content": "ping" }]);
        let body = match access.kind {
            ProviderType::Gemini => json!({
                "contents": [{ "role": "user", "parts": [{ "text": "ping" }] }],
                "generationConfig": { "maxOutputTokens": 1 },
            }),
            ProviderType::AzureOpenAi => json!({ "messages": messages, "max_tokens": 1 }),
            _ => json!({ "model": model, "max_tokens": 1, "messages": messages }),
        };
        let request = access.generate(model, &body).map_err(|e| e.to_string())?;
        let answer = access.send(&*self.host, request).await?;
        if answer.ok() {
            return Ok(());
        }
        let detail = detail(&access.redact(&answer.text()));
        Err(format!("HTTP {}: {detail}", answer.status))
    }

    /// Los modelos de un proveedor guardado, con su propia clave.
    pub async fn discover(&self, provider: &Provider) -> Result<Found> {
        Ok(self.find(&self.access(provider)?).await)
    }

    /// Los de uno que todavía no se guardó. La clave se usa solo para este pedido.
    pub async fn discover_with(&self, kind: ProviderType, base_url: &str, key: &str) -> Found {
        self.find(&Access::new(kind, base_url, key)).await
    }

    /// Si no los puede pedir, da los conocidos y dice por qué: siempre hay algo para elegir.
    async fn find(&self, access: &Access) -> Found {
        match self.list(access).await {
            Ok(models) => Found {
                message: format!("Fetched {} models from the provider.", models.len()),
                models,
                source: "live",
            },
            Err(message) => Found {
                models: access
                    .kind
                    .known_models()
                    .iter()
                    .map(|m| (*m).to_owned())
                    .collect(),
                source: "catalog",
                message,
            },
        }
    }

    async fn list(&self, access: &Access) -> Result<Vec<String>, String> {
        let needs_key = matches!(
            access.kind,
            ProviderType::OpenAi | ProviderType::Anthropic | ProviderType::Gemini
        );
        let path = match access.kind {
            ProviderType::AzureOpenAi => {
                return Err(
                    "Azure deployments cannot be auto-listed — add your deployment names.".into(),
                )
            }
            _ if access.base.is_empty() => {
                return Err("No base URL configured — showing common models.".into())
            }
            _ if needs_key && access.key.is_empty() => {
                return Err("Enter an API key to fetch live models — showing common models.".into())
            }
            ProviderType::Anthropic => "/v1/models".into(),
            ProviderType::Gemini => format!(
                "/v1beta/models?key={}&pageSize=200",
                js::encode(&access.key)
            ),
            _ => "/models".to_owned(),
        };
        let answer = access
            .send(&*self.host, access.request("GET", &path))
            .await
            .map_err(|why| format!("{why}. Showing common models."))?;
        if !answer.ok() {
            let detail = detail(&access.redact(&answer.text()));
            let status = answer.status;
            return Err(format!(
                "Live fetch failed (HTTP {status}: {detail}). Showing common models."
            ));
        }
        let data = serde_json::from_slice(&answer.body).map_err(|_| {
            "The provider sent an unreadable answer. Showing common models.".to_owned()
        })?;
        let models = names(access.kind, &data);
        if models.is_empty() {
            return Err("Provider returned no models — showing common models.".into());
        }
        Ok(models)
    }
}

/// El mensaje de error que mandó un proveedor o, si no se entiende, el principio de lo que mandó.
fn detail(body: &str) -> String {
    let data: Value = serde_json::from_str(body).unwrap_or_default();
    match js::first([&data["error"]["message"], &data["message"]]) {
        message if message.is_empty() => body.chars().take(200).collect(),
        message => message,
    }
}

/// Los nombres, ordenados y sin repetir.
fn names(kind: ProviderType, data: &Value) -> Vec<String> {
    let names: BTreeSet<String> = if kind == ProviderType::Gemini {
        // También lista los que solo calculan embeddings.
        let writes = |model: &&Value| {
            let methods = model["supportedGenerationMethods"].as_array();
            methods.is_none_or(|m| m.iter().any(|m| m == "generateContent"))
        };
        let models = data["models"].as_array().into_iter().flatten();
        models
            .filter(writes)
            .map(|model| {
                let name = js::text(&model["name"]);
                name.strip_prefix("models/").unwrap_or(&name).to_owned()
            })
            .collect()
    } else {
        let models = data["data"].as_array().into_iter().flatten();
        models.map(|model| js::text(&model["id"])).collect()
    };
    names.into_iter().filter(|name| !name.is_empty()).collect()
}
