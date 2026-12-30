//! Lo que mandan otros agentes por A2A. Espejo de `packages/contracts/src/a2a.ts`.

use super::schema::{
    array, boolean, int, literal, object, one_of, record, string, unknown, Schema,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::LazyLock;

#[derive(Deserialize)]
pub struct Send {
    pub message: Message,
    #[serde(default)]
    pub configuration: Configuration,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub parts: Vec<Value>,
    pub context_id: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Configuration {
    pub blocking: Option<bool>,
    pub push_notification_config: Option<Push>,
}

/// A dónde avisar cuando termine.
#[derive(Deserialize)]
pub struct Push {
    pub id: Option<String>,
    pub url: String,
    pub token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskQuery {
    pub id: String,
    pub history_length: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPush {
    pub task_id: String,
    pub push_notification_config: Push,
}

/// Una parte de un tipo desconocido no se rechaza: hay agentes que mandan más de lo que se lee.
fn message() -> Schema {
    let part = object([("kind", string().min(1))]).passthrough();
    object([
        ("role", one_of(&["user", "agent"]).default("user")),
        ("parts", array(part).min(1)),
        ("messageId", string().max(191).optional()),
        ("taskId", string().max(64).optional()),
        ("contextId", string().max(64).optional()),
        ("kind", literal("message").optional()),
        ("metadata", record(unknown()).optional()),
    ])
}

fn push() -> Schema {
    let authentication = object([
        ("schemes", array(string())),
        ("credentials", string().optional()),
    ]);
    object([
        ("id", string().max(64).optional()),
        ("url", string().url()),
        ("token", string().max(4096).optional()),
        ("authentication", authentication.optional()),
    ])
}

pub static SEND: LazyLock<Schema> = LazyLock::new(|| {
    let configuration = object([
        ("blocking", boolean().optional()),
        ("acceptedOutputModes", array(string()).optional()),
        ("historyLength", int().min(0).max(1000).optional()),
        ("pushNotificationConfig", push().optional()),
    ]);
    object([
        ("message", message()),
        ("configuration", configuration.optional()),
        ("metadata", record(unknown()).optional()),
    ])
});
pub static TASK_QUERY: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("id", string().min(1)),
        ("historyLength", int().min(0).max(1000).optional()),
    ])
});
pub static TASK_ID: LazyLock<Schema> = LazyLock::new(|| object([("id", string().min(1))]));
pub static SET_PUSH: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("taskId", string().min(1)),
        ("pushNotificationConfig", push()),
    ])
});
