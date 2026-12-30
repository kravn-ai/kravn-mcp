//! Los ganchos: plugins que miran, cambian o frenan lo que pasa por el gateway.

use super::sdk::{Actor, Config, Manifest, ToolResult};
use anyhow::Result;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};

/// Los momentos en los que puede entrar un gancho.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Point {
    ListTools,
    ToolCall,
    ToolResult,
    ListResources,
    ResourceRead,
    ResourceResult,
    ListPrompts,
    PromptGet,
    PromptResult,
    ChatInput,
    ResolveUser,
}

/// Qué se puede hacer en cada momento.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Cambiar una lista.
    List,
    /// Cambiar lo que se pide, o frenarlo.
    Pre,
    /// Cambiar lo que se devuelve.
    Post,
}

impl Point {
    pub const ALL: [Self; 11] = [
        Self::ListTools,
        Self::ToolCall,
        Self::ToolResult,
        Self::ListResources,
        Self::ResourceRead,
        Self::ResourceResult,
        Self::ListPrompts,
        Self::PromptGet,
        Self::PromptResult,
        Self::ChatInput,
        Self::ResolveUser,
    ];

    fn facts(self) -> (&'static str, &'static str, Kind, &'static str) {
        use Kind::{List, Post, Pre};
        match self {
            Self::ListTools => ("onListTools", "Tools List", List, "tools"),
            Self::ToolCall => ("onToolCall", "Tool Pre-Invoke", Pre, "arguments"),
            Self::ToolResult => ("onToolResult", "Tool Post-Invoke", Post, "result"),
            Self::ListResources => ("onListResources", "Resources List", List, "resources"),
            Self::ResourceRead => ("onResourceRead", "Resource Pre-Fetch", Pre, "uri"),
            Self::ResourceResult => ("onResourceResult", "Resource Post-Fetch", Post, "result"),
            Self::ListPrompts => ("onListPrompts", "Prompts List", List, "prompts"),
            Self::PromptGet => ("onPromptGet", "Prompt Pre-Fetch", Pre, "arguments"),
            Self::PromptResult => ("onPromptResult", "Prompt Post-Fetch", Post, "result"),
            Self::ChatInput => ("onChatInput", "Chat Input", Pre, "content"),
            Self::ResolveUser => ("onResolveUser", "Auth Resolve User", Pre, "user"),
        }
    }

    /// El nombre del método en un plugin, y en la base.
    pub fn method(self) -> &'static str {
        self.facts().0
    }
    pub fn label(self) -> &'static str {
        self.facts().1
    }
    pub fn kind(self) -> Kind {
        self.facts().2
    }
    /// El campo que el gancho puede cambiar.
    pub fn field(self) -> &'static str {
        self.facts().3
    }
    pub fn named(method: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.method() == method)
    }
    /// Corre al ingresar, antes de que haya un endpoint: no se puede agregar a uno.
    pub fn global_only(self) -> bool {
        self == Self::ResolveUser
    }
}

/// Sobre qué corre un gancho.
#[derive(Debug, Clone, Copy, Default)]
pub struct Context<'a> {
    /// El servidor: su identificador, o `local` si es un prompt de Kravn.
    pub server: &'a str,
    /// La herramienta, el prompt o la dirección del recurso.
    pub item: &'a str,
    pub actor: Option<&'a Actor>,
    /// El endpoint MCP por el que llegó.
    pub endpoint: Option<&'a str>,
}

pub enum Verdict {
    /// Sigue, con este contenido.
    Go(Value),
    /// Frena. Solo vale antes de hacer el pedido.
    Deny(String),
}

/// El gancho no llegó a mirar el contenido: se quedó sin memoria o sin tiempo, o el contenido no le entra. Lo
/// puede provocar quien manda el contenido, así que no se saltea como un error del plugin.
#[derive(Debug)]
pub struct Unchecked(pub String);

impl std::fmt::Display for Unchecked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unchecked {}

/// Lo que queda de un contenido que no se pudo revisar: el pedido se frena, y de la respuesta sale solo el
/// aviso. Quien administra ve la causa en los registros.
pub fn withheld(plugin: &str, point: Point, item: &str) -> Verdict {
    let notice = format!("Withheld: the '{plugin}' plugin could not check this content.");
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

#[async_trait]
pub trait Hook: Send + Sync {
    fn manifest(&self) -> &Manifest;

    fn points(&self) -> &[Point];

    /// Recibe el contenido y lo devuelve, cambiado o no. Un error se saltea el gancho, salvo `Unchecked`: uno
    /// del que dependa la seguridad tiene que contestar `Deny` cuando no puede decidir.
    async fn run(
        &self,
        point: Point,
        content: Value,
        config: &Config,
        context: &Context<'_>,
    ) -> Result<Verdict>;
}
