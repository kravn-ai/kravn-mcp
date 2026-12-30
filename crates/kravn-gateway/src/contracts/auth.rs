//! Pedidos de alta, ingreso y registro. Espejo de la sección de cuentas de `dtos.ts`.

use super::schema::{object, string, Schema};
use serde::Deserialize;
use std::sync::LazyLock;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupRequest {
    pub email: String,
    pub password: String,
    pub name: String,
    pub instance_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub name: String,
}

pub static SETUP: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("email", string().email().max(254)),
        ("password", string().min(8).max(200)),
        ("name", string().max(120).default("")),
        ("instanceName", string().min(1).max(80).optional()),
    ])
});

pub static LOGIN: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("email", string().email().max(254)),
        ("password", string().min(1).max(200)),
    ])
});

pub static REGISTER: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("email", string().email().max(254)),
        ("password", string().min(8).max(200)),
        ("name", string().max(120).default("")),
    ])
});
