//! Lo que es un plugin. Espejo de `packages/plugin-sdk`.

use crate::auth::AuthUser;
use anyhow::{bail, Result};
use async_trait::async_trait;
use base64::prelude::{Engine, BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// La configuración de un plugin, con los secretos ya descifrados.
pub type Config = Map<String, Value>;
pub type Args = Map<String, Value>;

/// Qué es un plugin y qué herramientas ofrece. Viene de un `.json` al lado del código, sacado del TS con
/// `parity/vectors/plugins.mjs`.
#[derive(Debug, Clone, Deserialize)]
pub struct Definition {
    pub manifest: Manifest,
    #[serde(default)]
    pub tools: Vec<Value>,
    /// Las que solo aparecen con cierta configuración. Cuándo, lo decide `Server::tools`.
    #[serde(default)]
    pub optional: Vec<Value>,
}

impl Definition {
    pub fn parse(text: &str) -> Self {
        serde_json::from_str(text).expect("la definición de un plugin incluido es válida")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    /// `hook` o `mcp-server`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_disabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
}

fn default_priority() -> i64 {
    100
}

/// Un archivo que entra o sale de una herramienta, en base64.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    pub b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
}

impl File {
    pub fn new(name: impl Into<String>, bytes: &[u8], mime: Option<String>) -> Self {
        Self {
            name: name.into(),
            b64: BASE64_STANDARD.encode(bytes),
            mime,
        }
    }
}

/// La respuesta de una herramienta. Lo que mande un servidor y no esté acá se conserva en `extra`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    #[serde(default)]
    pub content: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<File>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self::with(text.into(), false)
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self::with(text.into(), true)
    }

    fn with(text: String, is_error: bool) -> Self {
        Self {
            content: vec![json!({ "type": "text", "text": text })],
            is_error: Some(is_error),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Actor {
    pub id: String,
    pub email: String,
    pub role: String,
}

impl From<&AuthUser> for Actor {
    fn from(user: &AuthUser) -> Self {
        Self {
            id: user.id.clone(),
            email: user.email.clone(),
            role: user.role.clone(),
        }
    }
}

/// Desde dónde se llama a una herramienta.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Call {
    pub files: Vec<File>,
    pub actor: Option<Actor>,
    /// El endpoint MCP por el que llegó. Sin él, el catálogo general o el chat.
    pub mcp_endpoint_id: Option<String>,
    /// El modelo que la llama, si se sabe.
    pub model: Option<String>,
    pub client_label: Option<String>,
}

/// Un servidor MCP incluido en Kravn. Puede haber varias instancias, cada una con su configuración: lo que
/// guarde entre llamadas tiene que ir separado por configuración.
#[async_trait]
pub trait Server: Send + Sync {
    fn definition(&self) -> &Definition;

    async fn tools(&self, _config: &Config) -> Result<Vec<Value>> {
        Ok(self.definition().tools.clone())
    }

    async fn call(
        &self,
        tool: &str,
        args: &Args,
        config: &Config,
        call: &Call,
    ) -> Result<ToolResult>;

    async fn resources(&self, _config: &Config) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }

    async fn read(&self, _uri: &str, _config: &Config) -> Result<Value> {
        bail!("plugin does not support resources")
    }

    async fn prompts(&self, _config: &Config) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }

    async fn prompt(&self, _name: &str, _args: &Args, _config: &Config) -> Result<Value> {
        bail!("plugin does not support prompts")
    }
}
