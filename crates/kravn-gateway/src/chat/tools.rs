//! Las herramientas que se le ofrecen al modelo en un turno.

use super::access::{can_use_agent, usable_tools};
use crate::auth::AuthUser;
use crate::db::catalog::{self, Tool};
use crate::db::conversations::Conversation;
use crate::db::{agents, endpoints, projects, Store};
use crate::llm;
use crate::mcp::access;
use crate::plugins::manager::default_id;
use crate::services::App;
use anyhow::{bail, Result};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub const INTERPRETER: &str = "kravn-code-interpreter";

pub struct Entry {
    pub tool_id: String,
    /// El endpoint cuyos controles valen para esta llamada. Sin uno, solo los de todo Kravn.
    pub endpoint: Option<String>,
    /// Es de un plugin de Kravn, no de un servidor de afuera: recibe los archivos del chat y puede devolver otros.
    pub plugin: bool,
}

#[derive(Default)]
pub struct Toolbox {
    pub offered: Vec<llm::Tool>,
    by_name: HashMap<String, Entry>,
    /// El endpoint que eligió la conversación.
    pub endpoint: Option<String>,
    pub interpreter: bool,
}

impl Toolbox {
    /// El modelo las llama por su nombre: si dos se llaman igual, queda la primera.
    fn add(&mut self, tool: Tool, endpoint: Option<&str>) {
        if self.by_name.contains_key(&tool.name) {
            return;
        }
        self.offered.push(llm::Tool {
            name: tool.name.clone(),
            description: tool.description,
            parameters: schema(tool.input_schema),
        });
        let entry = Entry {
            tool_id: tool.id,
            endpoint: endpoint.map(str::to_owned),
            plugin: tool.server_id.starts_with(&default_id("")),
        };
        self.by_name.insert(tool.name, entry);
    }

    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.by_name.get(name)
    }
}

fn schema(schema: Map<String, Value>) -> Value {
    if schema.is_empty() {
        Value::Null
    } else {
        schema.into()
    }
}

/// Arma las de un turno. Todo se vuelve a mirar acá, con el acceso que tiene la persona hoy.
pub async fn gather(app: &App, user: &AuthUser, chat: &Conversation) -> Result<Toolbox> {
    let mut all = catalog::tools(&app.db).await?;
    all.retain(|t| t.enabled);
    let mut tools = match chosen(&app.db, user, chat).await? {
        Some(ids) => pinned(&app.db, user, &ids, &all).await?,
        None => of_endpoint(&app.db, user, &chat.vserver_slug, &all).await?,
    };
    if app.plugins.is_enabled(INTERPRETER) {
        tools.interpreter = true;
        let endpoint = tools.endpoint.clone();
        let server = default_id(INTERPRETER);
        for tool in all.into_iter().filter(|t| t.server_id == server) {
            tools.add(tool, endpoint.as_deref());
        }
    }
    Ok(tools)
}

/// Las elegidas a mano: en la conversación, en su proyecto o en su agente, en ese orden.
async fn chosen(db: &Store, user: &AuthUser, chat: &Conversation) -> Result<Option<Vec<String>>> {
    if !chat.tool_ids.is_empty() {
        return Ok(Some(chat.tool_ids.clone()));
    }
    if let Some(id) = &chat.project_id {
        let project = projects::by_id(db, &user.id, id).await?;
        if let Some(project) = project.filter(|p| !p.tool_ids.is_empty()) {
            return Ok(Some(project.tool_ids));
        }
    }
    if let Some(id) = &chat.agent_id {
        let agent = agents::by_id(db, id).await?;
        let agent = agent.filter(|a| can_use_agent(a, user) && !a.tool_ids.is_empty());
        return Ok(agent.map(|a| a.tool_ids));
    }
    Ok(None)
}

/// No van por un endpoint: quien las eligió eligió herramientas. Corren con los controles de todo Kravn.
async fn pinned(db: &Store, user: &AuthUser, ids: &[String], all: &[Tool]) -> Result<Toolbox> {
    let usable = usable_tools(db, user).await?;
    let mut tools = Toolbox::default();
    for id in ids.iter().filter(|id| usable.contains(*id)) {
        if let Some(tool) = all.iter().find(|t| t.id == *id) {
            tools.add(tool.clone(), None);
        }
    }
    Ok(tools)
}

async fn of_endpoint(db: &Store, user: &AuthUser, slug: &str, all: &[Tool]) -> Result<Toolbox> {
    let mut tools = Toolbox::default();
    if slug.is_empty() {
        return Ok(tools);
    }
    let endpoint = endpoints::by_slug(db, slug).await?;
    let Some(endpoint) = endpoint.filter(|e| e.enabled) else {
        return Ok(tools);
    };
    if !access::can_use(&endpoint, user) {
        bail!("You do not have access to this MCP endpoint.");
    }
    let limit = access::allowed_tools(db, &endpoint, user).await?;
    for tool in all {
        let allowed = limit.as_ref().is_none_or(|limit| limit.contains(&tool.id));
        if allowed && endpoint.tool_ids.contains(&tool.id) {
            tools.add(tool.clone(), Some(&endpoint.id));
        }
    }
    tools.endpoint = Some(endpoint.id);
    Ok(tools)
}
