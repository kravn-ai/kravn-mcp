//! Kravn como cliente: la conexión con cada servidor MCP. Espejo de `mcp/upstream.ts`.

pub mod a2a;
mod http;
mod pending;
mod sse;
mod stdio;

pub use http::HttpError;
pub use pending::Closed;

use crate::db::servers::Server;
use crate::outbound::{Outbound, Tls};
use crate::plugins::sdk::{Args, Call};
use crate::version::app_version;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use base64::prelude::{Engine, BASE64_STANDARD};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// La respuesta más grande que se acepta de un servidor.
const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const LATEST_VERSION: &str = "2025-11-25";
const KNOWN_VERSIONS: &[&str] = &[
    LATEST_VERSION,
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];
/// Un catálogo puede venir en varias páginas. Con más que estas, el servidor está dando vueltas.
const MAX_PAGES: usize = 200;

/// Lo que se le pide a un servidor conectado, sea MCP, un plugin o un agente A2A.
#[async_trait]
pub trait Upstream: Send + Sync {
    async fn tools(&self) -> Result<Vec<Value>>;
    async fn resources(&self) -> Result<Vec<Value>>;
    async fn prompts(&self) -> Result<Vec<Value>>;
    /// `call` dice quién llama y con qué archivos. Solo la usan los plugins: no sale del gateway.
    async fn call(&self, tool: &str, args: &Args, call: &Call) -> Result<Value>;
    async fn read(&self, uri: &str) -> Result<Value>;
    async fn prompt(&self, name: &str, args: &Args) -> Result<Value>;
    /// La conexión se cortó: hay que hacer otra.
    fn closed(&self) -> bool {
        false
    }
    async fn close(&self) {}
}

/// Un error que contestó el servidor.
#[derive(Debug)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MCP error {}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// Por dónde viajan los mensajes.
#[async_trait]
trait Channel: Send + Sync {
    async fn request(&self, method: &str, params: Value) -> Result<Value>;
    async fn notify(&self, method: &str) -> Result<()>;
    /// La versión del protocolo que se acordó.
    fn agreed(&self, _version: &str) {}
    fn closed(&self) -> bool {
        false
    }
    async fn close(&self) {}
}

fn request(id: u64, method: &str, params: &Value) -> Value {
    let mut message = json!({ "jsonrpc": "2.0", "id": id, "method": method });
    if !params.is_null() {
        message["params"] = params.clone();
    }
    message
}

/// Lo que hay que contestarle al servidor cuando es él quien pide algo.
fn answer(message: &Value) -> Option<Value> {
    let (id, method) = (message.get("id")?, message.get("method")?);
    Some(if method == "ping" {
        json!({ "jsonrpc": "2.0", "id": id, "result": {} })
    } else {
        let error = json!({ "code": -32601, "message": "Method not found" });
        json!({ "jsonrpc": "2.0", "id": id, "error": error })
    })
}

/// La respuesta al pedido `id`, si el mensaje lo es.
fn outcome(message: &mut Value, id: u64) -> Option<Result<Value>> {
    if message.get("method").is_some() || message.get("id")?.as_u64()? != id {
        return None;
    }
    if let Some(error) = message.get("error") {
        return Some(Err(RpcError {
            code: error["code"].as_i64().unwrap_or(-32603),
            message: error["message"].as_str().unwrap_or("unknown error").into(),
        }
        .into()));
    }
    Some(Ok(message["result"].take()))
}

struct McpClient {
    channel: Box<dyn Channel>,
    capabilities: Value,
}

impl McpClient {
    async fn start(channel: Box<dyn Channel>) -> Result<Self> {
        let hello = json!({
            "protocolVersion": LATEST_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "kravn-gateway", "version": app_version() },
        });
        let mut welcome = channel.request("initialize", hello).await?;
        let version = welcome["protocolVersion"].as_str().unwrap_or_default();
        if !KNOWN_VERSIONS.contains(&version) {
            channel.close().await;
            bail!("Server's protocol version is not supported: {version}");
        }
        channel.agreed(version);
        channel.notify("notifications/initialized").await?;
        Ok(Self {
            channel,
            capabilities: welcome["capabilities"].take(),
        })
    }

    async fn list(&self, kind: &'static str) -> Result<Vec<Value>> {
        // A quien no lo ofrece no se le pregunta.
        if self.capabilities.get(kind).is_none() {
            return Ok(Vec::new());
        }
        let (mut items, mut params) = (Vec::new(), Value::Null);
        for _ in 0..MAX_PAGES {
            let mut page = self
                .channel
                .request(&format!("{kind}/list"), params)
                .await?;
            let Value::Array(found) = page[kind].take() else {
                bail!("the server sent an invalid {kind} list");
            };
            items.extend(found);
            match page["nextCursor"].as_str() {
                Some(cursor) if !cursor.is_empty() => params = json!({ "cursor": cursor }),
                _ => return Ok(items),
            }
        }
        bail!("the server's {kind} list never ends")
    }
}

#[async_trait]
impl Upstream for McpClient {
    async fn tools(&self) -> Result<Vec<Value>> {
        self.list("tools").await
    }
    async fn resources(&self) -> Result<Vec<Value>> {
        self.list("resources").await
    }
    async fn prompts(&self) -> Result<Vec<Value>> {
        self.list("prompts").await
    }

    async fn call(&self, tool: &str, args: &Args, _: &Call) -> Result<Value> {
        let params = json!({ "name": tool, "arguments": args });
        let result = self.channel.request("tools/call", params).await?;
        if !result.is_object() {
            bail!("the server sent an invalid tool result");
        }
        Ok(result)
    }

    async fn read(&self, uri: &str) -> Result<Value> {
        let params = json!({ "uri": uri });
        self.channel.request("resources/read", params).await
    }

    async fn prompt(&self, name: &str, args: &Args) -> Result<Value> {
        let params = json!({ "name": name, "arguments": args });
        self.channel.request("prompts/get", params).await
    }

    fn closed(&self) -> bool {
        self.channel.closed()
    }
    async fn close(&self) {
        self.channel.close().await;
    }
}

/// Los encabezados del servidor y su credencial. `auth` es la credencial descifrada, o el token de OAuth.
fn headers(server: &Server, auth: &str) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in &server.headers {
        let key = HeaderName::try_from(name.trim())
            .with_context(|| format!("invalid header name '{name}'"))?;
        let value = value.as_str().unwrap_or_default().trim();
        let value = HeaderValue::from_str(value)
            .with_context(|| format!("invalid value for header '{name}'"))?;
        headers.insert(key, value);
    }
    let auth = match (server.auth_type.as_str(), auth) {
        (_, "") => return Ok(headers),
        ("bearer" | "oauth", token) => format!("Bearer {token}"),
        ("basic", pair) => format!("Basic {}", BASE64_STANDARD.encode(pair)),
        _ => return Ok(headers),
    };
    let mut auth = HeaderValue::from_str(&auth)
        .context("the credential has characters that are not allowed in a header")?;
    auth.set_sensitive(true);
    headers.insert(AUTHORIZATION, auth);
    Ok(headers)
}

/// Se conecta a un servidor que no es un plugin.
pub async fn connect(
    outbound: &Arc<Outbound>,
    server: &Server,
    auth: &str,
    tls: Tls,
    timeout: Duration,
) -> Result<Arc<dyn Upstream>> {
    let remote = |tls| -> Result<Remote> {
        Ok(Remote {
            outbound: outbound.clone(),
            url: server.url.clone(),
            headers: headers(server, auth)?,
            tls,
        })
    };
    let channel: Box<dyn Channel> = match server.transport.as_str() {
        "a2a" => {
            let agent = a2a::connect(remote(tls)?, timeout);
            let label = format!("connect to A2A agent {}", server.name);
            return Ok(Arc::new(within(timeout, &label, agent).await?));
        }
        "stdio" => Box::new(stdio::Stdio::start(server)?),
        "sse" => {
            let label = format!("connect to {}", server.name);
            Box::new(within(timeout, &label, sse::Sse::start(remote(tls)?)).await?)
        }
        _ => Box::new(http::Http::new(remote(tls)?)),
    };
    let label = format!("connect to {}", server.name);
    Ok(Arc::new(
        within(timeout, &label, McpClient::start(channel)).await?,
    ))
}

/// Un servidor al que se llega por la red.
struct Remote {
    outbound: Arc<Outbound>,
    url: String,
    headers: HeaderMap,
    tls: Tls,
}

impl Remote {
    fn request(&self, method: reqwest::Method, url: &str) -> Result<reqwest::RequestBuilder> {
        let route = crate::outbound::Route {
            follow: true,
            same_origin: true,
            tls: self.tls.clone(),
            ..Default::default()
        };
        let request = self.outbound.request(method, url, &route)?;
        Ok(request.headers(self.headers.clone()))
    }
}

pub async fn within<T>(
    limit: Duration,
    label: &str,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(limit, work).await {
        Ok(done) => done,
        Err(_) => bail!("{label} timed out after {}ms", limit.as_millis()),
    }
}

#[cfg(test)]
mod tests;
