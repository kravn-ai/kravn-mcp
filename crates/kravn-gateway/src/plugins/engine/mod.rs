//! Los plugins que se instalan: módulos de JavaScript con el contrato de `packages/plugin-sdk`, que está
//! explicado en `PLUGINS.md`.
//!
//! En el TS corrían en el mismo proceso y podían todo. Acá cada uno tiene su propio motor, sin archivos,
//! procesos ni variables de entorno, con tope de memoria y de tiempo, y la red pasa por `Host`.

#[cfg(test)]
mod tests;
mod vm;
mod worker;

pub use vm::Limits;

use super::api::Host;
use super::hooks::{Context, Hook, Kind, Point, Unchecked, Verdict};
use super::manager::{Code, Loader};
use super::sdk::{Args, Call, Config, Definition, Manifest, Server, ToolResult};
use crate::contracts::schema::{boolean, int, object, one_of, string, unknown, Schema};
use crate::logstore::LogStore;
use anyhow::{bail, Context as _, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::{Arc, LazyLock};
use tokio::sync::{mpsc, oneshot};
use vm::Outcome;
use worker::{Job, Maker};

/// Los plugins de ejemplo, para una base nueva.
pub const EXAMPLES: &[(&str, &str)] = &[("tool-guard.mjs", include_str!("tool-guard.mjs"))];

/// Carga plugins de JavaScript.
pub struct Engine {
    host: Arc<dyn Host>,
    logs: Arc<LogStore>,
    limits: Limits,
}

impl Engine {
    pub fn new(host: Arc<dyn Host>, logs: Arc<LogStore>, limits: Limits) -> Self {
        Self { host, logs, limits }
    }
}

static MANIFEST: LazyLock<Schema> = LazyLock::new(|| {
    let id = string().min(2).max(64);
    let id_rule = "id must be lowercase letters, numbers and dashes";
    object([
        ("id", id.pattern("^[a-z0-9][a-z0-9-]*$", Some(id_rule))),
        ("name", string().min(1).max(80)),
        ("version", string().default("0.1.0")),
        ("type", one_of(&["hook", "mcp-server"])),
        ("description", string().default("")),
        ("author", string().default("")),
        ("priority", int().default(100)),
        ("configSchema", unknown().optional()),
        ("seedDisabled", boolean().optional()),
        ("setup", string().optional()),
    ])
});

/// Lo que un plugin cuenta de sí mismo.
#[derive(Deserialize)]
struct Facts {
    manifest: Option<Value>,
    hooks: Option<Vec<String>>,
    /// Los métodos que tiene de los que se conocen.
    server: Vec<String>,
}

#[async_trait]
impl Loader for Engine {
    async fn load(&self, source: &str) -> Result<Code> {
        let maker = Maker {
            source: source.into(),
            host: self.host.clone(),
            logs: self.logs.clone(),
            limits: self.limits,
        };
        let (live, facts) = maker.open().await?;
        let facts: Facts = serde_json::from_str(&facts)?;
        let manifest: Manifest = MANIFEST.parse_as(facts.manifest.as_ref())?;
        if manifest.kind == "hook" && facts.hooks.is_none() {
            bail!("hook plugin must export a 'hooks' object");
        }
        let has = |name: &str| facts.server.iter().any(|method| method == name);
        if manifest.kind == "mcp-server" && !(has("listTools") && has("callTool")) {
            bail!("mcp-server plugin must export 'server' with listTools() and callTool()");
        }
        live.name(&manifest.id);
        let (jobs, queue) = mpsc::channel(1024);
        // Termina solo cuando se suelta el plugin, y con él la otra punta.
        tokio::spawn(maker.serve(manifest.id.clone(), live, queue));
        let handle = Handle(jobs);
        Ok(if manifest.kind == "hook" {
            let points = facts.hooks.iter().flatten();
            let points = points.filter_map(|name| Point::named(name)).collect();
            Code::Hook(Arc::new(JsHook {
                manifest,
                points,
                handle,
            }))
        } else {
            Code::Server(Arc::new(JsServer {
                definition: Definition {
                    manifest,
                    tools: Vec::new(),
                    optional: Vec::new(),
                },
                methods: facts.server,
                handle,
            }))
        })
    }
}

/// Por donde se le habla a un plugin.
struct Handle(mpsc::Sender<Job>);

impl Handle {
    /// Falla si el motor no pudo hacer la llamada. Lo que lanza el plugin es un resultado.
    async fn call(&self, kind: &'static str, input: Value, again: bool) -> Result<Outcome> {
        let (reply, answer) = oneshot::channel();
        let input = input.to_string();
        let job = Job {
            kind,
            input,
            again,
            reply,
        };
        let sent = self.0.send(job).await;
        sent.ok().context("the plugin is not running")?;
        answer.await.context("the plugin is not running")?
    }
}

struct JsHook {
    manifest: Manifest,
    points: Vec<Point>,
    handle: Handle,
}

#[async_trait]
impl Hook for JsHook {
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
        let mut extra = Map::new();
        let mut set = |name: &str, value: Value| extra.insert(name.to_owned(), value);
        if point.kind() != Kind::List && !matches!(point, Point::ChatInput | Point::ResolveUser) {
            set("server", context.server.into());
        }
        match point {
            Point::ToolCall | Point::ToolResult => drop(set("tool", context.item.into())),
            Point::ResourceResult => drop(set("uri", context.item.into())),
            Point::PromptGet | Point::PromptResult => drop(set("prompt", context.item.into())),
            _ => {}
        }
        if point == Point::ResolveUser {
            set("actor", content.clone());
        } else if let Some(actor) = context.actor {
            set("actor", json!(actor));
        }
        if let Some(endpoint) = context.endpoint {
            set("mcpEndpointId", endpoint.into());
        }
        let input = json!({
            "method": point.method(),
            "field": point.field(),
            "content": content,
            "config": config,
            "canDeny": point.kind() == Kind::Pre,
            "context": extra,
        });
        let unchecked = |error: anyhow::Error| Unchecked(format!("{error:#}"));
        let outcome = self.handle.call("hook", input, true).await;
        match outcome.map_err(unchecked)? {
            Outcome::Done(content) => {
                let content = serde_json::from_str(&content);
                Ok(Verdict::Go(content.map_err(|e| unchecked(e.into()))?))
            }
            Outcome::Denied(reason) => Ok(Verdict::Deny(reason)),
            Outcome::Limit(error) => bail!(Unchecked(error)),
            Outcome::Failed(error) => bail!(error),
        }
    }
}

struct JsServer {
    definition: Definition,
    methods: Vec<String>,
    handle: Handle,
}

impl JsServer {
    fn has(&self, method: &str) -> bool {
        self.methods.iter().any(|m| m == method)
    }

    async fn ask(&self, method: &str, args: Value) -> Result<Value> {
        let input = json!({ "method": method, "args": args });
        match self.handle.call("server", input, false).await? {
            Outcome::Done(value) => Ok(serde_json::from_str(&value)?),
            Outcome::Failed(e) | Outcome::Limit(e) | Outcome::Denied(e) => bail!(e),
        }
    }

    async fn list(&self, method: &str, config: &Config) -> Result<Vec<Value>> {
        match self.ask(method, json!([config])).await? {
            Value::Array(items) => Ok(items),
            _ => bail!("{method}() did not return a list"),
        }
    }
}

#[async_trait]
impl Server for JsServer {
    fn definition(&self) -> &Definition {
        &self.definition
    }

    async fn tools(&self, config: &Config) -> Result<Vec<Value>> {
        self.list("listTools", config).await
    }

    async fn call(
        &self,
        tool: &str,
        args: &Args,
        config: &Config,
        call: &Call,
    ) -> Result<ToolResult> {
        let mut context = json!({ "files": call.files });
        for (name, value) in [
            ("actor", call.actor.as_ref().map(|actor| json!(actor))),
            (
                "mcpEndpointId",
                call.mcp_endpoint_id.as_deref().map(Value::from),
            ),
            ("model", call.model.as_deref().map(Value::from)),
            ("clientLabel", call.client_label.as_deref().map(Value::from)),
        ] {
            if let Some(value) = value {
                context[name] = value;
            }
        }
        let result = self
            .ask("callTool", json!([tool, args, config, context]))
            .await?;
        serde_json::from_value(result).context("callTool() did not return a tool result")
    }

    async fn resources(&self, config: &Config) -> Result<Vec<Value>> {
        if !self.has("listResources") {
            return Ok(Vec::new());
        }
        self.list("listResources", config).await
    }

    async fn read(&self, uri: &str, config: &Config) -> Result<Value> {
        if !self.has("readResource") {
            bail!("plugin does not support resources");
        }
        self.ask("readResource", json!([uri, config])).await
    }

    async fn prompts(&self, config: &Config) -> Result<Vec<Value>> {
        if !self.has("listPrompts") {
            return Ok(Vec::new());
        }
        self.list("listPrompts", config).await
    }

    async fn prompt(&self, name: &str, args: &Args, config: &Config) -> Result<Value> {
        if !self.has("getPrompt") {
            bail!("plugin does not support prompts");
        }
        self.ask("getPrompt", json!([name, args, config])).await
    }
}
