//! Kravn como servidor MCP: contesta los pedidos de los clientes con lo que ofrecen los servidores
//! conectados. Espejo de `mcp/downstream.ts`.
//!
//! Cada pedido se contesta entero, sin sesión ni transmisión.

use super::access::allowed_tools;
use super::registry::{describe, object, Listing, Registry};
use crate::auth::AuthUser;
use crate::db::catalog::{Prompt, Resource, Tool};
use crate::db::endpoints::Endpoint;
use crate::db::prompts::LocalPrompt;
use crate::plugins::hooks::{Context, Point};
use crate::plugins::sdk::{Actor, Args, Call};
use crate::template;
use crate::version::app_version;
use anyhow::Result;
use serde_json::{json, Value};
use std::sync::Arc;

const DEFAULT_VERSION: &str = "2025-06-18";
/// Cuántos mensajes puede traer un pedido.
const MAX_BATCH: usize = 100;

/// La parte del catálogo que ve quien pide.
pub struct Scope {
    label: String,
    /// Vacío en el catálogo general. De acá salen los controles propios del endpoint.
    endpoint_id: Option<String>,
    tools: Vec<Arc<Tool>>,
    resources: Vec<Arc<Resource>>,
    prompts: Vec<Arc<Prompt>>,
    local_prompts: Vec<Arc<LocalPrompt>>,
}

struct Failure(i64, String);

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self(-32000, describe(&error))
    }
}

fn pick<T>(all: &[Arc<T>], keep: impl Fn(&T) -> bool) -> Vec<Arc<T>> {
    all.iter().filter(|item| keep(item)).cloned().collect()
}

impl Scope {
    /// Todo lo que hay. No tiene controles de acceso: solo para administradores.
    pub fn everything(all: &Listing) -> Self {
        Self {
            label: "global".into(),
            endpoint_id: None,
            tools: pick(&all.tools, |t| t.enabled),
            resources: pick(&all.resources, |r| r.enabled),
            prompts: pick(&all.prompts, |p| p.enabled),
            local_prompts: all.local_prompts.clone(),
        }
    }

    pub async fn of(
        registry: &Registry,
        endpoint: &Endpoint,
        user: Option<&AuthUser>,
    ) -> Result<Self> {
        let allowed = match user {
            Some(user) => allowed_tools(&registry.db, endpoint, user).await?,
            None => None,
        };
        let all = registry.listing().await?;
        let may = |id: &String| allowed.as_ref().is_none_or(|ids| ids.contains(id));
        Ok(Self {
            label: endpoint.name.clone(),
            endpoint_id: Some(endpoint.id.clone()),
            tools: pick(&all.tools, |t| {
                t.enabled && endpoint.tool_ids.contains(&t.id) && may(&t.id)
            }),
            resources: pick(&all.resources, |r| {
                r.enabled && endpoint.resource_ids.contains(&r.id)
            }),
            prompts: pick(&all.prompts, |p| {
                p.enabled && endpoint.prompt_ids.contains(&p.id)
            }),
            local_prompts: pick(&all.local_prompts, |p| endpoint.prompt_ids.contains(&p.id)),
        })
    }
}

/// Contesta un pedido, que puede traer varios mensajes. `None` si no hay nada que contestar.
pub async fn answer(
    registry: &Registry,
    scope: &Scope,
    body: &Value,
    user: Option<&AuthUser>,
) -> Option<Value> {
    let Value::Array(messages) = body else {
        return answer_one(registry, scope, body, user).await;
    };
    if messages.len() > MAX_BATCH {
        let text = format!("A batch can have up to {MAX_BATCH} messages");
        return Some(failure(&Value::Null, &Failure(-32600, text)));
    }
    let mut answers = Vec::new();
    for message in messages {
        answers.extend(answer_one(registry, scope, message, user).await);
    }
    (!answers.is_empty()).then(|| answers.into())
}

fn failure(id: &Value, Failure(code, message): &Failure) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

async fn answer_one(
    registry: &Registry,
    scope: &Scope,
    message: &Value,
    user: Option<&AuthUser>,
) -> Option<Value> {
    let id = &message["id"];
    let Some(method) = message["method"].as_str() else {
        // Una respuesta a algo que Kravn no preguntó.
        let is_answer = message.get("result").or(message.get("error")).is_some();
        let invalid = Failure(-32600, "Invalid Request".into());
        return (!is_answer).then(|| failure(id, &invalid));
    };
    if method.starts_with("notifications/") {
        return None;
    }
    let actor = user.map(Actor::from);
    let request = Request {
        registry,
        scope,
        params: &message["params"],
        user,
        actor: actor.as_ref(),
    };
    Some(match request.run(method).await {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => failure(id, &error),
    })
}

struct Request<'a> {
    registry: &'a Registry,
    scope: &'a Scope,
    params: &'a Value,
    user: Option<&'a AuthUser>,
    actor: Option<&'a Actor>,
}

impl Request<'_> {
    async fn run(&self, method: &str) -> Result<Value, Failure> {
        match method {
            "initialize" => {
                let asked = self.params["protocolVersion"].as_str();
                Ok(json!({
                    "protocolVersion": asked.unwrap_or(DEFAULT_VERSION),
                    "capabilities": { "tools": {}, "resources": {}, "prompts": {} },
                    "serverInfo": { "name": format!("kravn:{}", self.scope.label), "version": app_version() },
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => self.list_tools().await,
            "tools/call" => self.call().await,
            "resources/list" => self.list_resources().await,
            "resources/read" => self.read().await,
            "prompts/list" => self.list_prompts().await,
            "prompts/get" => self.prompt().await,
            other => Err(Failure(-32601, format!("Method not found: {other}"))),
        }
    }

    fn context<'c>(&'c self, server: &'c str, item: &'c str) -> Context<'c> {
        Context {
            server,
            item,
            actor: self.actor,
            endpoint: self.scope.endpoint_id.as_deref(),
        }
    }

    fn endpoint(&self) -> Option<&str> {
        self.scope.endpoint_id.as_deref()
    }

    /// Pasa una lista por los ganchos. De lo que devuelven salen solo los campos del protocolo.
    async fn list(
        &self,
        point: Point,
        key: &str,
        items: Vec<Value>,
        fields: &[(&str, Value)],
    ) -> Result<Value, Failure> {
        let context = self.context("", "");
        let plugins = &self.registry.plugins;
        let mut items = plugins.run(point, items.into(), &context).await?;
        let items = items.as_array_mut().map(std::mem::take).unwrap_or_default();
        let items = items.into_iter().map(|mut item| {
            let fields = fields.iter().filter_map(|(field, default)| {
                let value = item.get_mut(*field).map(Value::take);
                let value = value.filter(|v| !v.is_null());
                Some((field.to_string(), value.or_else(|| Some(default.clone()))?))
            });
            Value::Object(fields.collect())
        });
        Ok(json!({ key: items.collect::<Vec<_>>() }))
    }

    async fn list_tools(&self) -> Result<Value, Failure> {
        let tools = self.scope.tools.iter().map(|t| {
            json!({ "name": t.name, "description": t.description, "inputSchema": t.input_schema, "server": t.server_id })
        });
        let fields = [
            ("name", json!("")),
            ("description", json!("")),
            ("inputSchema", json!({})),
        ];
        self.list(Point::ListTools, "tools", tools.collect(), &fields)
            .await
    }

    async fn list_resources(&self) -> Result<Value, Failure> {
        let resources = self.scope.resources.iter().map(|r| {
            json!({ "uri": r.uri, "name": r.name, "description": r.description, "mimeType": r.mime_type, "server": r.server_id })
        });
        let fields = [
            ("uri", json!("")),
            ("name", json!("")),
            ("description", json!("")),
            ("mimeType", json!("")),
        ];
        self.list(
            Point::ListResources,
            "resources",
            resources.collect(),
            &fields,
        )
        .await
    }

    async fn list_prompts(&self) -> Result<Value, Failure> {
        let entry = |name: &str, description: &str, arguments: Value, server: &str| json!({ "name": name, "description": description, "arguments": arguments, "server": server });
        let local = self.scope.local_prompts.iter();
        let local = local.map(|p| entry(&p.name, &p.description, json!(p.arguments), "local"));
        let remote = self.scope.prompts.iter();
        let remote =
            remote.map(|p| entry(&p.name, &p.description, json!(p.arguments), &p.server_id));
        let fields = [
            ("name", json!("")),
            ("description", json!("")),
            ("arguments", json!([])),
        ];
        self.list(
            Point::ListPrompts,
            "prompts",
            local.chain(remote).collect(),
            &fields,
        )
        .await
    }

    /// Qué se pide, como lo escribió el cliente.
    fn wanted(&self, field: &str) -> String {
        match &self.params[field] {
            Value::String(text) => text.clone(),
            Value::Null => "undefined".into(),
            other => other.to_string(),
        }
    }

    fn args(&self) -> Result<Args, Failure> {
        match &self.params["arguments"] {
            Value::Object(args) => Ok(args.clone()),
            Value::Null => Ok(Args::new()),
            _ => Err(Failure(-32602, "arguments must be an object".into())),
        }
    }

    async fn call(&self) -> Result<Value, Failure> {
        let name = self.wanted("name");
        let tool = self.scope.tools.iter().find(|t| t.name == name);
        let tool = tool.ok_or_else(|| Failure(-32602, format!("Unknown tool: {name}")))?;
        let call = Call {
            mcp_endpoint_id: self.scope.endpoint_id.clone(),
            ..Call::default()
        };
        let args = self.args()?;
        Ok(self
            .registry
            .invoke(&tool.id, args, self.user, call)
            .await?)
    }

    async fn read(&self) -> Result<Value, Failure> {
        let uri = self.wanted("uri");
        let resource = self.scope.resources.iter().find(|r| r.uri == uri);
        let resource =
            resource.ok_or_else(|| Failure(-32602, format!("Unknown resource: {uri}")))?;
        let server = &resource.server_id;
        let result = self.registry.read(server, &uri, self.user, self.endpoint());
        Ok(result.await?)
    }

    async fn prompt(&self) -> Result<Value, Failure> {
        let (name, args) = (self.wanted("name"), self.args()?);
        let local = self.scope.local_prompts.iter().find(|p| p.name == name);
        if let Some(prompt) = local {
            return self.local_prompt(prompt, args).await;
        }
        let prompt = self.scope.prompts.iter().find(|p| p.name == name);
        let prompt = prompt.ok_or_else(|| Failure(-32602, format!("Unknown prompt: {name}")))?;
        let server = &prompt.server_id;
        let result = self
            .registry
            .prompt(server, &name, args, self.user, self.endpoint());
        Ok(result.await?)
    }

    async fn local_prompt(&self, prompt: &LocalPrompt, args: Args) -> Result<Value, Failure> {
        let plugins = &self.registry.plugins;
        let context = self.context("local", &prompt.name);
        let args = object(plugins.run(Point::PromptGet, args.into(), &context).await?)?;
        let missing = template::missing(&prompt.arguments, &args);
        if !missing.is_empty() {
            let message = format!("Missing required argument(s): {}", missing.join(", "));
            return Err(Failure(-32602, message));
        }
        let text = template::render(&prompt.template, &args).await?;
        let result = json!({
            "description": prompt.description,
            "messages": [{ "role": prompt.role, "content": { "type": "text", "text": text } }],
        });
        Ok(plugins.run(Point::PromptResult, result, &context).await?)
    }
}
