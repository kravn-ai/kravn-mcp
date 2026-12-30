//! El transporte «Streamable HTTP»: cada mensaje es un POST, y la respuesta viene en él.

use super::{answer, outcome, request, Channel, Remote, MAX_MESSAGE};
use crate::outbound::{read, reason};
use crate::sse::Reader;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Method, Response};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::Duration;

const SESSION: &str = "mcp-session-id";
const VERSION: &str = "mcp-protocol-version";
/// Cuántas veces se retoma una respuesta que se cortó.
const RESUMES: usize = 2;

/// El servidor rechazó el pedido.
#[derive(Debug)]
pub struct HttpError {
    pub status: u16,
    pub text: String,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Streamable HTTP error: Error POSTing to endpoint (HTTP {}): {}",
            self.status, self.text
        )
    }
}

impl std::error::Error for HttpError {}

impl HttpError {
    /// El servidor ya no conoce nuestra sesión. El protocolo pide un 404; algunos mandan otro 4xx que lo dice
    /// en el texto.
    pub fn session_expired(&self) -> bool {
        let client = (400..500).contains(&self.status);
        self.status == 404 || (client && self.text.to_lowercase().contains("session"))
    }
}

pub struct Http {
    remote: Remote,
    next: AtomicU64,
    session: RwLock<Option<String>>,
    version: RwLock<Option<String>>,
}

impl Http {
    pub fn new(remote: Remote) -> Self {
        Self {
            remote,
            next: AtomicU64::new(0),
            session: RwLock::default(),
            version: RwLock::default(),
        }
    }

    fn call(&self, method: Method) -> Result<reqwest::RequestBuilder> {
        let mut call = self.remote.request(method, &self.remote.url)?;
        for (name, value) in [(SESSION, &self.session), (VERSION, &self.version)] {
            let value = value.read().unwrap_or_else(|e| e.into_inner());
            if let Some(value) = value.as_ref() {
                call = call.header(name, value);
            }
        }
        Ok(call)
    }

    async fn post(&self, message: &Value) -> Result<Response> {
        let call = self
            .call(Method::POST)?
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .body(message.to_string());
        let res = call.send().await.map_err(|e| anyhow!("{}", reason(&e)))?;
        if let Some(session) = res.headers().get(SESSION).and_then(|v| v.to_str().ok()) {
            let mut current = self.session.write().unwrap_or_else(|e| e.into_inner());
            *current = Some(session.to_owned());
        }
        if !res.status().is_success() {
            let status = res.status().as_u16();
            let text = read(res, MAX_MESSAGE).await.unwrap_or_default();
            let text = String::from_utf8_lossy(&text).chars().take(2000).collect();
            return Err(HttpError { status, text }.into());
        }
        Ok(res)
    }

    /// Lee los sucesos hasta el que responde al pedido.
    async fn stream(&self, res: Response, id: u64) -> Result<Value> {
        let mut last_id = None;
        let mut reader = Reader::new(res, MAX_MESSAGE);
        for attempt in 0.. {
            let cut = loop {
                let event = match reader.next().await {
                    Ok(Some(event)) => event,
                    Ok(None) => {
                        break anyhow!("the server closed the connection without answering")
                    }
                    Err(error) => break error,
                };
                last_id = event.id.or(last_id);
                if !matches!(event.name.as_str(), "" | "message") {
                    continue;
                }
                let Ok(mut message) = serde_json::from_str::<Value>(&event.data) else {
                    continue;
                };
                if let Some(result) = outcome(&mut message, id) {
                    return result;
                }
                if let Some(reply) = answer(&message) {
                    self.post(&reply).await?;
                }
            };
            // Con el número del último suceso, el servidor puede seguir desde ahí.
            let Some(last_id) = last_id.as_ref().filter(|_| attempt < RESUMES) else {
                return Err(cut);
            };
            tokio::time::sleep(Duration::from_secs(1)).await;
            let call = self
                .call(Method::GET)?
                .header(ACCEPT, "text/event-stream")
                .header("last-event-id", last_id);
            let res = call.send().await.map_err(|e| anyhow!("{}", reason(&e)))?;
            if !res.status().is_success() {
                return Err(cut);
            }
            reader = Reader::new(res, MAX_MESSAGE);
        }
        unreachable!("el bucle solo termina devolviendo")
    }
}

#[async_trait]
impl Channel for Http {
    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let res = self.post(&request(id, method, &params)).await?;
        let kind = res.headers().get(CONTENT_TYPE);
        let kind = kind.and_then(|v| v.to_str().ok()).unwrap_or_default();
        if kind.contains("text/event-stream") {
            return self.stream(res, id).await;
        }
        if !kind.contains("application/json") {
            bail!("Unexpected content type: {kind}");
        }
        let body: Value = serde_json::from_slice(&read(res, MAX_MESSAGE).await?)
            .map_err(|_| anyhow!("the server did not answer with valid JSON"))?;
        let messages = match body {
            Value::Array(messages) => messages,
            message => vec![message],
        };
        let found = messages.into_iter().find_map(|mut m| outcome(&mut m, id));
        found.unwrap_or_else(|| Err(anyhow!("the server did not answer the request")))
    }

    async fn notify(&self, method: &str) -> Result<()> {
        self.post(&json!({ "jsonrpc": "2.0", "method": method }))
            .await?;
        Ok(())
    }

    fn agreed(&self, version: &str) {
        let mut current = self.version.write().unwrap_or_else(|e| e.into_inner());
        *current = Some(version.into());
    }
}
