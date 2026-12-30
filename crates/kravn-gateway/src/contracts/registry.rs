//! Servidores, endpoints MCP, prompts, plugins y cadenas. Espejo de esas secciones de `dtos.ts`.

use super::permissions::ROLES;
use super::schema::{array, boolean, object, one_of, record, string, unknown, Refusal, Schema};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

const TRANSPORTS: &[&str] = &["streamable-http", "sse", "stdio", "plugin", "a2a"];
const AUTH_TYPES: &[&str] = &["none", "bearer", "basic", "oauth"];
const ACCESS: &[&str] = &["public", "authenticated", "restricted"];
const PROMPT_ROLES: &[&str] = &["user", "assistant", "system"];

/// En un alta vienen todos los campos; en un cambio, solo los que cambian.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerFields {
    pub name: Option<String>,
    pub description: Option<String>,
    pub transport: Option<String>,
    pub url: Option<String>,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub env: Option<Map<String, Value>>,
    pub headers: Option<Map<String, Value>>,
    pub auth_type: Option<String>,
    pub auth_value: Option<String>,
    pub tls_ca: Option<String>,
    pub tls_client_cert: Option<String>,
    pub tls_client_key: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EndpointFields {
    pub name: Option<String>,
    pub description: Option<String>,
    pub tool_ids: Option<Vec<String>>,
    pub resource_ids: Option<Vec<String>>,
    pub prompt_ids: Option<Vec<String>>,
    pub access: Option<String>,
    pub allowed_roles: Option<Vec<String>>,
    pub allowed_teams: Option<Vec<String>>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct Preview {
    pub template: String,
    pub values: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
pub struct Invoke {
    pub arguments: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
pub struct UpdatePlugin {
    pub enabled: Option<bool>,
    pub config: Option<Map<String, Value>>,
}

#[derive(Debug, Deserialize)]
pub struct ImportPlugin {
    pub source: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub plugin_id: String,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct Steps {
    pub steps: Vec<Step>,
}

#[derive(Debug, Deserialize)]
pub struct Trace {
    #[serde(default)]
    pub payload: Value,
    pub server: Option<String>,
    pub tool: Option<String>,
}

fn texts() -> Schema {
    array(string())
}

fn certificate() -> Schema {
    string().max(65536)
}

fn values() -> Schema {
    record(string().max(8192))
}

fn arguments() -> Schema {
    array(string().max(2000)).max(100)
}

pub static CREATE_SERVER: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120)),
        ("description", string().max(2000).default("")),
        ("transport", one_of(TRANSPORTS)),
        ("url", string().max(2048).default("")),
        ("command", string().max(2000).default("")),
        ("args", arguments().default(json!([]))),
        ("env", values().default(json!({}))),
        ("headers", values().default(json!({}))),
        ("authType", one_of(AUTH_TYPES).default("none")),
        ("authValue", string().max(8192).default("")),
        ("tlsCa", certificate().default("")),
        ("tlsClientCert", certificate().default("")),
        ("tlsClientKey", certificate().default("")),
        ("enabled", boolean().default(true)),
    ])
    .refine(|server| {
        let missing = |field: &str| server[field].as_str().is_none_or(str::is_empty);
        if server["transport"] == "stdio" {
            missing("command").then_some(Refusal {
                path: &["command"],
                message: "command is required for stdio transport.",
            })
        } else {
            missing("url").then_some(Refusal {
                path: &["url"],
                message: "url is required for http/sse transport.",
            })
        }
    })
});

pub static UPDATE_SERVER: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120).optional()),
        ("description", string().max(2000).optional()),
        ("transport", one_of(TRANSPORTS).optional()),
        ("url", string().max(2048).optional()),
        ("command", string().max(2000).optional()),
        ("args", arguments().optional()),
        ("env", values().optional()),
        ("headers", values().optional()),
        ("authType", one_of(AUTH_TYPES).optional()),
        ("authValue", string().max(8192).optional()),
        ("tlsCa", certificate().optional()),
        ("tlsClientCert", certificate().optional()),
        ("tlsClientKey", certificate().optional()),
        ("enabled", boolean().optional()),
    ])
});

pub static CREATE_ENDPOINT: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120)),
        ("description", string().max(2000).default("")),
        ("toolIds", texts().default(json!([]))),
        ("resourceIds", texts().default(json!([]))),
        ("promptIds", texts().default(json!([]))),
        ("access", one_of(ACCESS).default("authenticated")),
        ("allowedRoles", array(one_of(ROLES)).default(json!([]))),
        ("allowedTeams", texts().default(json!([]))),
        ("enabled", boolean().default(true)),
    ])
});

pub static UPDATE_ENDPOINT: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120).optional()),
        ("description", string().max(2000).optional()),
        ("toolIds", texts().optional()),
        ("resourceIds", texts().optional()),
        ("promptIds", texts().optional()),
        ("access", one_of(ACCESS).optional()),
        ("allowedRoles", array(one_of(ROLES)).optional()),
        ("allowedTeams", texts().optional()),
        ("enabled", boolean().optional()),
    ])
});

fn prompt_arguments() -> Schema {
    array(object([
        ("name", string().min(1).max(60)),
        ("description", string().default("")),
        ("required", boolean().default(false)),
    ]))
}

pub static CREATE_PROMPT: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120)),
        ("description", string().max(2000).default("")),
        ("template", string().min(1)),
        ("arguments", prompt_arguments().default(json!([]))),
        ("role", one_of(PROMPT_ROLES).default("user")),
        ("enabled", boolean().default(true)),
    ])
});

pub static UPDATE_PROMPT: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120).optional()),
        ("description", string().max(2000).optional()),
        ("template", string().min(1).optional()),
        ("arguments", prompt_arguments().optional()),
        ("role", one_of(PROMPT_ROLES).optional()),
        ("enabled", boolean().optional()),
    ])
});

pub static PREVIEW: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("template", string().default("")),
        ("values", record(unknown()).default(json!({}))),
    ])
});

pub static INVOKE: LazyLock<Schema> =
    LazyLock::new(|| object([("arguments", record(unknown()).default(json!({})))]));

pub static UPDATE_PLUGIN: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("enabled", boolean().optional()),
        ("config", record(unknown()).optional()),
    ])
});

pub static IMPORT_PLUGIN: LazyLock<Schema> = LazyLock::new(|| {
    let id = string().min(2).max(64).pattern(
        "^[a-z0-9][a-z0-9-]*$",
        Some("lowercase letters, numbers and dashes only"),
    );
    object([("id", id), ("source", string().min(1).max(2_000_000))])
});

pub static UPDATE_CHAIN: LazyLock<Schema> = LazyLock::new(|| {
    let step = object([
        ("pluginId", string().min(1).max(64)),
        ("enabled", boolean()),
    ]);
    object([("steps", array(step).max(200))])
});

pub static TRACE: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("payload", unknown().optional()),
        ("server", string().max(128).optional()),
        ("tool", string().max(128).optional()),
    ])
});
