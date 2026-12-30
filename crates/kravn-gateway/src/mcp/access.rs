//! Quién usa cada endpoint MCP, y qué herramientas ve. Espejo de `mcp/endpoint-access.ts` y de
//! `allowedToolIdsForUser`.
//!
//! Administrar Kravn no da permiso para usar un endpoint restringido: para eso hay que estar en uno de sus
//! equipos, como cualquiera.

use crate::auth::AuthUser;
use crate::db::endpoints::Endpoint;
use crate::db::{teams, Store};
use anyhow::Result;
use std::collections::HashSet;

pub fn can_use(endpoint: &Endpoint, user: &AuthUser) -> bool {
    match endpoint.access.as_str() {
        "public" | "authenticated" => true,
        _ => endpoint
            .allowed_teams
            .iter()
            .any(|t| user.teams.contains(t)),
    }
}

/// Las herramientas a las que está limitada una persona. `None`: todas las del endpoint.
pub async fn allowed_tools(
    db: &Store,
    endpoint: &Endpoint,
    user: &AuthUser,
) -> Result<Option<HashSet<String>>> {
    if user.role == "admin" || endpoint.allowed_roles.contains(&user.role) {
        return Ok(None);
    }
    let mut own = endpoint.allowed_teams.iter();
    let own: Vec<_> = own.by_ref().filter(|t| user.teams.contains(t)).collect();
    if own.is_empty() {
        return Ok(None);
    }
    let mut allowed = HashSet::new();
    for team in own {
        let subset = teams::tool_subset(db, team, &endpoint.id).await?;
        // Alcanza con un equipo sin límite.
        if subset.is_empty() {
            return Ok(None);
        }
        allowed.extend(subset);
    }
    Ok(Some(allowed))
}
