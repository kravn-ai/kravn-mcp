//! Cuentas, sesiones y quién puede hacer qué. Espejo de la carpeta `auth/` del TS.

pub mod guard;
pub mod jwt;
pub mod oauth;
pub mod rate_limit;
pub mod service;
pub mod sso;
pub mod upstream_oauth;

use crate::contracts::permissions::permissions_for_role;
use crate::db::users::User;
use crate::plugins::sdk::Actor;
use serde::Serialize;

/// La persona detrás de un pedido, como la ven los paneles.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AuthUser {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub permissions: Vec<String>,
    pub teams: Vec<String>,
}

impl From<&AuthUser> for Actor {
    fn from(user: &AuthUser) -> Self {
        Self {
            id: user.id.clone(),
            email: user.email.clone(),
            role: user.role.clone(),
        }
    }
}

impl AuthUser {
    pub fn new(user: &User, teams: Vec<String>) -> Self {
        Self {
            id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            role: user.role.clone(),
            permissions: permissions_for_role(&user.role)
                .iter()
                .map(|p| p.to_string())
                .collect(),
            teams,
        }
    }
}
