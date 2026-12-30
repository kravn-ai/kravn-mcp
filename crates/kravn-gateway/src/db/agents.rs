//! Los agentes de la organización: instrucciones, modelo y herramientas que un administrador arma y comparte. Espejo de
//! esa parte de `ChatRepo`. Quién puede usar cada uno lo decide `chat::access`.

use super::{now, Change, Param, Row, Store};
use crate::contracts::chat::AgentFields;
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub provider_id: String,
    pub model: String,
    /// Un filtro sobre lo que ya puede usar quien lo usa. No da permiso para nada.
    pub tool_ids: Vec<String>,
    /// `authenticated`: cualquiera con sesión. `restricted`: los equipos y las personas de las listas.
    pub access: String,
    pub allowed_teams: Vec<String>,
    pub allowed_users: Vec<String>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn from_row(row: &Row) -> Result<Agent> {
    Ok(Agent {
        id: row.text("id")?,
        name: row.text("name")?,
        description: row.text("description")?,
        instructions: row.text("instructions")?,
        provider_id: row.text("provider_id")?,
        model: row.text("model")?,
        tool_ids: row.json("tool_ids")?,
        access: row.text("access")?,
        allowed_teams: row.json("allowed_teams")?,
        allowed_users: row.json("allowed_users")?,
        enabled: row.flag("enabled")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store) -> Result<Vec<Agent>> {
    let rows = db
        .all("SELECT * FROM chat_agents ORDER BY name ASC, id ASC", &[])
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<Agent>> {
    let row = db
        .get("SELECT * FROM chat_agents WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn create(db: &Store, new: AgentFields) -> Result<Agent> {
    let (id, at) = (new_id(), now());
    let list = |list: Option<Vec<String>>| json!(list.unwrap_or_default()).to_string();
    db.run(
        "INSERT INTO chat_agents (id, name, description, instructions, provider_id, model, tool_ids, access,
           allowed_teams, allowed_users, enabled, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            &id,
            new.name.unwrap_or_default(),
            new.description.unwrap_or_default(),
            new.instructions.unwrap_or_default(),
            new.provider_id.unwrap_or_default(),
            new.model.unwrap_or_default(),
            list(new.tool_ids),
            new.access.as_deref().unwrap_or("restricted"),
            list(new.allowed_teams),
            list(new.allowed_users),
            new.enabled.unwrap_or(true),
            &at,
            &at,
        ],
    )
    .await?;
    by_id(db, &id)
        .await?
        .context("the agent just created is gone")
}

pub async fn update(db: &Store, id: &str, changes: AgentFields) -> Result<()> {
    let list = |list: Option<Vec<String>>| list.map(|l| json!(l).to_string());
    let texts = [
        ("name", changes.name),
        ("description", changes.description),
        ("instructions", changes.instructions),
        ("provider_id", changes.provider_id),
        ("model", changes.model),
        ("tool_ids", list(changes.tool_ids)),
        ("access", changes.access),
        ("allowed_teams", list(changes.allowed_teams)),
        ("allowed_users", list(changes.allowed_users)),
    ];
    let mut columns: Vec<_> = texts
        .into_iter()
        .filter_map(|(c, v)| Some((c, Param::Text(v?))))
        .collect();
    if let Some(enabled) = changes.enabled {
        columns.push(("enabled", enabled.into()));
    }
    db.update("chat_agents", id, columns).await
}

/// Lo que lo usaba queda sin agente.
pub async fn delete(db: &Store, id: &str) -> Result<()> {
    let changes = [
        "UPDATE chat_automations SET agent_id = NULL WHERE agent_id = ?",
        "UPDATE chat_conversations SET agent_id = NULL WHERE agent_id = ?",
        "DELETE FROM chat_agents WHERE id = ?",
    ];
    db.batch(&changes.map(|sql| Change::new(sql, params![id])))
        .await?;
    Ok(())
}
