//! El transporte viejo, «HTTP + SSE»: las respuestas llegan por una conexión que queda abierta.

use super::pending::Pending;
use super::{request, Channel, Remote, MAX_MESSAGE};
use crate::outbound::{read, reason};
use crate::sse::Reader;
use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Method, Url};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::task::AbortHandle;

pub struct Sse {
    link: Arc<Link>,
    listening: AbortHandle,
}

struct Link {
    remote: Remote,
    /// Adónde se mandan los mensajes. Lo dice el servidor al conectar.
    endpoint: String,
    pending: Pending,
}

impl Link {
    async fn send(&self, message: &Value) -> Result<()> {
        let call = self
            .remote
            .request(Method::POST, &self.endpoint)?
            .header(CONTENT_TYPE, "application/json")
            .body(message.to_string());
        let res = call.send().await.map_err(|e| anyhow!("{}", reason(&e)))?;
        if !res.status().is_success() {
            let status = res.status().as_u16();
            let text = read(res, MAX_MESSAGE).await.unwrap_or_default();
            let text: String = String::from_utf8_lossy(&text).chars().take(2000).collect();
            bail!("Error POSTing to endpoint (HTTP {status}): {text}");
        }
        Ok(())
    }

    async fn listen(self: Arc<Self>, mut reader: Reader) {
        while let Ok(Some(event)) = reader.next().await {
            if !matches!(event.name.as_str(), "" | "message") {
                continue;
            }
            let Ok(message) = serde_json::from_str(&event.data) else {
                continue;
            };
            if let Some(reply) = self.pending.receive(message) {
                if let Err(error) = self.send(&reply).await {
                    tracing::warn!(%error, "cannot answer an MCP server");
                }
            }
        }
        self.pending.close();
    }
}

impl Sse {
    pub async fn start(remote: Remote) -> Result<Self> {
        let base = remote.url.clone();
        let call = remote
            .request(Method::GET, &base)?
            .header(ACCEPT, "text/event-stream");
        let res = call.send().await.map_err(|e| anyhow!("{}", reason(&e)))?;
        if !res.status().is_success() {
            bail!("SSE error: Non-200 status code ({})", res.status().as_u16());
        }
        let mut reader = Reader::new(res, MAX_MESSAGE);
        let endpoint = loop {
            let event = reader.next().await?;
            let event = event.context("the server closed the connection before starting")?;
            if event.name == "endpoint" {
                break event.data;
            }
        };
        let base = Url::parse(&base)?;
        let endpoint = base.join(&endpoint)?;
        // Los mensajes llevan la credencial: no pueden ir a otro sitio que el que cargó el operador.
        if endpoint.origin() != base.origin() {
            bail!(
                "Endpoint origin does not match connection origin: {}",
                endpoint.origin().ascii_serialization()
            );
        }
        let link = Arc::new(Link {
            remote,
            endpoint: endpoint.into(),
            pending: Pending::default(),
        });
        let listening = tokio::spawn(link.clone().listen(reader)).abort_handle();
        Ok(Self { link, listening })
    }
}

impl Drop for Sse {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

#[async_trait]
impl Channel for Sse {
    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let ticket = self.link.pending.open()?;
        self.link.send(&request(ticket.id, method, &params)).await?;
        ticket.wait().await
    }

    async fn notify(&self, method: &str) -> Result<()> {
        let message = json!({ "jsonrpc": "2.0", "method": method });
        self.link.send(&message).await
    }

    fn closed(&self) -> bool {
        self.link.pending.closed()
    }

    async fn close(&self) {
        self.listening.abort();
        self.link.pending.close();
    }
}
