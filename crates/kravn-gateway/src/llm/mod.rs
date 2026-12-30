//! Los modelos de lenguaje: cómo se le habla a cada proveedor. Espejo de `llm/llm.service.ts` y de la parte de
//! `chat/chat.service.ts` que llama al modelo.
//!
//! Quien conversa arma un `Prompt` y recibe una `Reply`, sin saber qué proveedor hay del otro lado. La respuesta
//! llega entera: lo que el chat transmite en vivo son los pasos del turno, no el texto a medida que se escribe.
//! Para cancelar alcanza con soltar el futuro: la conexión se corta.
//!
//! La clave se descifra acá, y no sale: ni en un error, ni en el log, ni en lo que se guarda.

mod anthropic;
mod errors;
mod gemini;
mod openai;
mod probe;
#[cfg(test)]
mod tests;

use crate::contracts::llm::ProviderType;
use crate::crypto::Encryptor;
use crate::db::llm::Provider;
use crate::plugins::api::{segment, Host, Redirect, Reply as Answer, Request};
use crate::plugins::js;
use anyhow::Result;
use errors::{friendly, overflows};
use serde_json::{json, Value};
use std::sync::Arc;

pub use probe::{Found, TestResult};

/// Una herramienta que se le ofrece al modelo.
#[derive(Debug, Clone)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// El esquema de sus argumentos. `Null` si no tiene.
    pub parameters: Value,
}

impl Tool {
    fn schema(&self) -> Value {
        match &self.parameters {
            Value::Null => json!({ "type": "object", "properties": {} }),
            schema => schema.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Image {
    pub mime: String,
    pub b64: String,
}

/// Lo que dijo el modelo. Se le devuelve tal cual en el pedido siguiente.
#[derive(Debug, Clone, Default)]
pub struct Said {
    pub text: String,
    /// Los pedidos de herramientas, como los escribe OpenAI: `{ id, type, function: { name, arguments } }`. No
    /// se les saca nada: algunos proveedores agregan campos que después exigen.
    pub tool_calls: Vec<Value>,
    /// El razonamiento de Anthropic. Va firmado: si se cambia algo, rechaza el pedido siguiente.
    pub reasoning: Vec<Value>,
}

impl Said {
    /// El razonamiento para mostrar mientras se espera. Vacío si el proveedor no lo manda.
    pub fn thinking(&self) -> String {
        let blocks = self.reasoning.iter();
        let text: String = blocks.filter_map(|b| b["thinking"].as_str()).collect();
        text.trim().to_owned()
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    System(String),
    User {
        text: String,
        images: Vec<Image>,
    },
    Assistant(Said),
    /// Lo que respondió una herramienta.
    Tool {
        call_id: String,
        name: String,
        content: String,
    },
}

pub struct Prompt<'a> {
    pub model: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [Tool],
    pub web_search: bool,
}

impl Prompt<'_> {
    fn system(&self) -> &str {
        let mut messages = self.messages.iter();
        messages
            .find_map(|m| match m {
                Message::System(text) => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: i64,
    pub output: i64,
}

impl Tokens {
    fn read(input: &Value, output: &Value) -> Self {
        // Lo que no es un número queda en cero.
        let count = |value| js::number(Some(value)) as i64;
        Self {
            input: count(input),
            output: count(output),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub said: Said,
    pub tokens: Tokens,
}

/// Por qué no hubo respuesta. El mensaje es para quien conversa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    /// La conversación no entra en el modelo: con menos mensajes puede andar.
    pub context_overflow: bool,
}

impl Failure {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            context_overflow: false,
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

pub struct Models {
    host: Arc<dyn Host>,
    encryptor: Encryptor,
}

impl Models {
    pub fn new(host: Arc<dyn Host>, encryptor: Encryptor) -> Self {
        Self { host, encryptor }
    }

    fn access(&self, provider: &Provider) -> Result<Access> {
        let key = self.encryptor.decrypt(&provider.api_key)?;
        Ok(Access::new(provider.kind, &provider.base_url, &key))
    }

    /// Le pide al modelo el mensaje siguiente.
    pub async fn complete(
        &self,
        provider: &Provider,
        prompt: &Prompt<'_>,
    ) -> Result<Reply, Failure> {
        let access = self
            .access(provider)
            .map_err(|e| Failure::new(e.to_string()))?;
        if access.base.is_empty() {
            return Err(Failure::new("Provider has no base URL."));
        }
        if prompt.model.is_empty() {
            return Err(Failure::new("Conversation has no model."));
        }
        let (body, seconds) = match access.kind {
            ProviderType::Anthropic => (anthropic::body(prompt), anthropic::TIMEOUT),
            ProviderType::Gemini => (gemini::body(prompt), 60),
            kind => (openai::body(kind, prompt), 60),
        };
        let request = access
            .generate(prompt.model, &body)
            .map_err(|e| Failure::new(e.to_string()))?;
        let answer = access
            .send(&*self.host, request.timeout(seconds))
            .await
            .map_err(|why| Failure::new(format!("Could not reach the AI provider: {why}.")))?;
        if !answer.ok() {
            let body = access.redact(&answer.text());
            let shown: String = body.chars().take(800).collect();
            tracing::warn!(status = answer.status, body = %shown, "LLM provider error");
            return Err(Failure {
                message: friendly(answer.status, &body),
                context_overflow: overflows(&body),
            });
        }
        let data = serde_json::from_slice(&answer.body)
            .map_err(|_| Failure::new("The AI provider sent an unreadable answer."))?;
        match access.kind {
            ProviderType::Anthropic => Ok(anthropic::read(&data)),
            ProviderType::Gemini => Ok(gemini::read(&data)),
            _ => openai::read(&data),
        }
    }
}

/// A dónde y con qué clave se le habla a un proveedor.
struct Access {
    kind: ProviderType,
    base: String,
    key: String,
}

impl Access {
    fn new(kind: ProviderType, base: &str, key: &str) -> Self {
        let base = if base.is_empty() {
            kind.default_base()
        } else {
            base
        };
        Self {
            kind,
            base: base.strip_suffix('/').unwrap_or(base).to_owned(),
            // Al pegarla suele venir con un salto de línea, que no entra en un encabezado.
            key: key.trim().to_owned(),
        }
    }

    fn request(&self, method: &'static str, path: &str) -> Request {
        let mut request = Request::new(method, format!("{}{path}", self.base));
        // Una redirección es una falla como cualquier otra: se informa con su estado.
        request.redirect = Redirect::Manual;
        match self.kind {
            ProviderType::Anthropic => request
                .header("x-api-key", &self.key)
                .header("anthropic-version", "2023-06-01"),
            ProviderType::AzureOpenAi => request.header("api-key", &self.key),
            // La clave de Gemini va en la dirección.
            ProviderType::Gemini => request,
            _ if self.key.is_empty() => request,
            _ => request.header("authorization", format!("Bearer {}", self.key)),
        }
    }

    /// El pedido que hace escribir a un modelo.
    fn generate(&self, model: &str, body: &Value) -> Result<Request> {
        let path = match self.kind {
            ProviderType::Anthropic => "/v1/messages".to_owned(),
            ProviderType::Gemini => format!(
                "/v1beta/models/{}:generateContent?key={}",
                segment(model)?,
                js::encode(&self.key)
            ),
            ProviderType::AzureOpenAi => format!(
                "/openai/deployments/{}/chat/completions?api-version=2024-06-01",
                segment(model)?
            ),
            _ => "/chat/completions".to_owned(),
        };
        Ok(self
            .request("POST", &path)
            .header("content-type", "application/json")
            .body(js::stringify(body)))
    }

    /// El error es la causa, para mostrar.
    async fn send(&self, host: &dyn Host, request: Request) -> Result<Answer, String> {
        let answer = host.send(request).await;
        answer.map_err(|error| {
            let why = match error.downcast_ref::<reqwest::Error>() {
                Some(error) => crate::outbound::reason(error),
                None => error.to_string(),
            };
            self.redact(why.trim_end_matches('.'))
        })
    }

    /// Un proveedor puede repetir la clave en sus errores, y esos errores se muestran y se guardan.
    fn redact(&self, text: &str) -> String {
        // Las de mentira, como el "ollama" que piden algunos clientes, son palabras comunes.
        if self.key.len() < 8 {
            return text.to_owned();
        }
        text.replace(&self.key, "[redacted]")
            .replace(&js::encode(&self.key), "[redacted]")
    }
}
