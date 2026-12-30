//! Alta y edición de cuentas y de equipos. Espejo de esas secciones de `dtos.ts`.

use super::permissions::ROLES;
use super::schema::{array, boolean, object, one_of, string, Refusal, Schema};
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Debug, Deserialize)]
pub struct CreateUser {
    pub email: String,
    pub password: String,
    pub name: String,
    pub role: String,
}

/// Solo cambia lo que viene.
#[derive(Debug, Deserialize)]
pub struct UpdateUser {
    pub name: Option<String>,
    pub email: Option<String>,
    pub role: Option<String>,
    pub password: Option<String>,
    pub disabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTeam {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateTeam {
    pub name: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddMember {
    pub user_id: String,
    pub role: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamAccess {
    pub granted: bool,
    /// Sin lista, o vacía, el equipo usa todas las herramientas del endpoint.
    pub tool_ids: Option<Vec<String>>,
}

pub static CREATE_USER: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("email", string().email()),
        ("password", string().min(8).max(200)),
        ("name", string().max(120).default("")),
        ("role", one_of(ROLES).default("viewer")),
    ])
});

pub static UPDATE_USER: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().max(120).optional()),
        ("email", string().email().optional()),
        ("role", one_of(ROLES).optional()),
        ("password", string().min(8).max(200).optional()),
        ("disabled", boolean().optional()),
    ])
    .refine(has_fields)
});

fn has_fields(value: &Value) -> Option<Refusal> {
    value.as_object()?.is_empty().then_some(Refusal {
        path: &[],
        message: "No fields to update.",
    })
}

pub static CREATE_TEAM: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120)),
        ("description", string().max(2000).default("")),
    ])
});

pub static UPDATE_TEAM: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120).optional()),
        ("description", string().max(2000).optional()),
    ])
});

pub static ADD_MEMBER: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("userId", string().min(1)),
        ("role", one_of(&["owner", "member"]).default("member")),
    ])
});

pub static TEAM_ACCESS: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("granted", boolean()),
        ("toolIds", array(string()).nullable().optional()),
    ])
});
