//! El chat, los agentes y las automatizaciones. Espejo de esa sección de `dtos.ts`.

use super::schema::{array, boolean, int, object, one_of, string, unknown, Refusal, Schema};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use std::sync::LazyLock;

/// Distingue un `null`, que borra el valor, de lo que no vino, que lo deja como está.
fn present<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(from).map(Some)
}

/// Un campo que hay que dar al crear y no al cambiar.
fn needed(partial: bool, field: Schema) -> Schema {
    if partial {
        field.optional()
    } else {
        field
    }
}

fn has_fields(value: &Value) -> Option<Refusal> {
    value.as_object()?.is_empty().then_some(Refusal {
        path: &[],
        message: "Nothing to update",
    })
}

/// Sirve para crear, donde `name` viene siempre, y para cambiar.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFields {
    pub name: Option<String>,
    pub instructions: Option<String>,
    pub default_model: Option<String>,
    pub tool_ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
pub struct AddDocument {
    pub name: String,
    pub content: String,
}

#[derive(Deserialize)]
pub struct ShareProject {
    pub email: String,
    pub role: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateConversation {
    pub project_id: Option<String>,
    pub title: String,
    pub provider_id: String,
    pub model: String,
    pub vserver_slug: String,
    pub agent_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateConversation {
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    /// `Some(None)` la saca de su proyecto.
    #[serde(default, deserialize_with = "present")]
    pub project_id: Option<Option<String>>,
    pub pinned: Option<bool>,
    pub archived: Option<bool>,
    pub web_search: Option<bool>,
}

/// Sirve para crear, donde vienen siempre los primeros cuatro y `kind`, y para cambiar.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationFields {
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub vserver_slug: Option<String>,
    pub project_id: Option<String>,
    pub agent_id: Option<String>,
    pub kind: Option<String>,
    pub cron: Option<String>,
    pub run_at: Option<String>,
    pub timezone: Option<String>,
    pub enabled: Option<bool>,
    pub event_auth: Option<String>,
    /// Llega en claro, se guarda cifrado y no se vuelve a mostrar. Vacío lo borra.
    pub event_secret: Option<String>,
    pub payload_template: Option<String>,
    pub event_filter: Option<String>,
    pub max_runs_per_hour: Option<i64>,
    pub history_limit: Option<i64>,
    pub memory_enabled: Option<bool>,
    pub tool_ids: Option<Vec<String>>,
    pub rotate_token: Option<bool>,
}

/// Una plantilla propia. Sirve para crear, donde vienen los dos, y para cambiar.
#[derive(Deserialize)]
pub struct PromptFields {
    pub name: Option<String>,
    pub content: Option<String>,
}

#[derive(Deserialize)]
pub struct Memory {
    pub content: String,
}

/// Sirve para crear, donde `name` viene siempre, y para cambiar.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFields {
    pub name: Option<String>,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub tool_ids: Option<Vec<String>>,
    pub access: Option<String>,
    pub allowed_teams: Option<Vec<String>>,
    pub allowed_users: Option<Vec<String>>,
    pub enabled: Option<bool>,
}

fn project(partial: bool) -> Schema {
    object([
        ("name", needed(partial, string().min(1).max(120))),
        ("instructions", string().max(20_000).optional()),
        ("defaultModel", string().max(200).optional()),
        ("toolIds", array(string()).max(200).optional()),
    ])
}
pub static CREATE_PROJECT: LazyLock<Schema> = LazyLock::new(|| project(false));
pub static UPDATE_PROJECT: LazyLock<Schema> = LazyLock::new(|| project(true));

pub static ADD_DOCUMENT: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(200)),
        ("content", string().min(1).max(500_000)),
    ])
});

pub static SHARE_PROJECT: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("email", string().email()),
        ("role", one_of(&["editor", "viewer"]).default("viewer")),
    ])
});

pub static CREATE_CONVERSATION: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("projectId", string().optional()),
        ("title", string().max(200).default("New chat")),
        ("providerId", string().min(1)),
        ("model", string().min(1)),
        ("vserverSlug", string().default("")),
        ("agentId", string().optional()),
    ])
});

pub static UPDATE_CONVERSATION: LazyLock<Schema> = LazyLock::new(|| {
    let tag = string().trim().min(1).max(40);
    object([
        ("title", string().min(1).max(200).optional()),
        ("tags", array(tag).max(20).optional()),
        ("projectId", string().nullable().optional()),
        ("pinned", boolean().optional()),
        ("archived", boolean().optional()),
        ("webSearch", boolean().optional()),
    ])
    .refine(has_fields)
});

fn automation(partial: bool) -> Schema {
    object([
        ("name", needed(partial, string().min(1).max(120))),
        ("prompt", needed(partial, string().min(1).max(20_000))),
        ("providerId", needed(partial, string().min(1))),
        ("model", needed(partial, string().min(1))),
        ("vserverSlug", string().optional()),
        ("projectId", string().optional()),
        ("agentId", string().optional()),
        ("kind", needed(partial, one_of(&["cron", "once", "event"]))),
        ("cron", string().max(120).optional()),
        ("runAt", string().max(40).optional()),
        ("timezone", string().max(64).optional()),
        ("enabled", boolean().optional()),
        ("eventAuth", one_of(&["none", "secret", "hmac"]).optional()),
        ("eventSecret", string().max(400).optional()),
        ("payloadTemplate", string().max(20_000).optional()),
        ("eventFilter", string().max(4_000).optional()),
        ("maxRunsPerHour", int().min(0).max(10_000).optional()),
        ("historyLimit", int().min(1).max(100).optional()),
        ("memoryEnabled", boolean().optional()),
        ("toolIds", array(string()).max(200).optional()),
        ("rotateToken", boolean().optional()),
    ])
}
pub static CREATE_AUTOMATION: LazyLock<Schema> = LazyLock::new(|| automation(false));
pub static UPDATE_AUTOMATION: LazyLock<Schema> = LazyLock::new(|| automation(true));

fn prompt(partial: bool) -> Schema {
    object([
        ("name", needed(partial, string().min(1).max(120))),
        ("content", needed(partial, string().min(1).max(20_000))),
    ])
}
pub static CREATE_PROMPT: LazyLock<Schema> = LazyLock::new(|| prompt(false));
pub static UPDATE_PROMPT: LazyLock<Schema> = LazyLock::new(|| prompt(true));

pub static MEMORY: LazyLock<Schema> =
    LazyLock::new(|| object([("content", string().min(1).max(2_000))]));

fn agent(partial: bool) -> Schema {
    object([
        ("name", needed(partial, string().min(1).max(120))),
        ("description", string().max(500).optional()),
        ("instructions", string().max(20_000).optional()),
        ("providerId", string().optional()),
        ("model", string().optional()),
        ("toolIds", array(string()).max(200).optional()),
        (
            "access",
            one_of(&["authenticated", "restricted"]).optional(),
        ),
        ("allowedTeams", array(string()).max(200).optional()),
        ("allowedUsers", array(string()).max(1000).optional()),
        ("enabled", boolean().optional()),
    ])
}
pub static CREATE_AGENT: LazyLock<Schema> = LazyLock::new(|| agent(false));
pub static UPDATE_AGENT: LazyLock<Schema> = LazyLock::new(|| agent(true));

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostMessage {
    pub content: String,
    pub attachment_ids: Vec<String>,
}

pub static POST_MESSAGE: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("content", string().min(1).max(100_000)),
        ("attachmentIds", array(string()).default(json!([]))),
    ])
});

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestAutomation {
    #[serde(default)]
    pub payload: Value,
    pub dry_run: bool,
}

pub static TEST_AUTOMATION: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("payload", unknown().optional()),
        ("dryRun", boolean().default(true)),
    ])
});
