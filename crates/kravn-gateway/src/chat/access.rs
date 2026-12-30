//! Qué puede usar cada persona en el chat. Espejo de `chat/agent-access.ts`, `mcp/endpoint-access.ts` y
//! `allowedToolIdsForUser`.
//!
//! Administrar Kravn no da derecho a usar: un administrador llega a un agente o a un endpoint igual que cualquiera,
//! porque está abierto o porque es de un equipo que lo tiene.

use crate::auth::AuthUser;
use crate::db::agents::Agent;
use crate::db::endpoints::{self, Endpoint};
use crate::db::{catalog, teams, Store};
use anyhow::Result;
use std::collections::HashSet;

pub fn can_use_agent(agent: &Agent, user: &AuthUser) -> bool {
    agent.enabled
        && (agent.access == "authenticated"
            || agent.allowed_users.contains(&user.id)
            || agent.allowed_teams.iter().any(|t| user.teams.contains(t)))
}

pub fn can_use_endpoint(endpoint: &Endpoint, user: &AuthUser) -> bool {
    matches!(endpoint.access.as_str(), "public" | "authenticated")
        || endpoint
            .allowed_teams
            .iter()
            .any(|t| user.teams.contains(t))
}

/// Las herramientas de un endpoint a las que está limitado alguien que lo puede usar. `None`: todas.
pub async fn tool_limit(
    db: &Store,
    endpoint: &Endpoint,
    user: &AuthUser,
) -> Result<Option<HashSet<String>>> {
    if user.role == "admin" || endpoint.allowed_roles.contains(&user.role) {
        return Ok(None);
    }
    let mut limit = HashSet::new();
    let granting = endpoint.allowed_teams.iter();
    for team in granting.filter(|t| user.teams.contains(t)) {
        let subset = teams::tool_subset(db, team, &endpoint.id).await?;
        if subset.is_empty() {
            return Ok(None);
        }
        limit.extend(subset);
    }
    // Sin equipos de por medio llegó porque está abierto, y ahí no hay límites.
    Ok((!limit.is_empty()).then_some(limit))
}

/// Las herramientas a las que alguien llega hoy por algún endpoint. Todo lo que se elija para un proyecto, un agente o
/// una automatización se filtra con esto: elegir una herramienta nunca da permiso para usarla.
pub async fn usable_tools(db: &Store, user: &AuthUser) -> Result<HashSet<String>> {
    let tools = catalog::tools(db).await?;
    let enabled: HashSet<String> = tools
        .into_iter()
        .filter(|t| t.enabled)
        .map(|t| t.id)
        .collect();
    let mut out = HashSet::new();
    for endpoint in endpoints::list(db).await? {
        if !endpoint.enabled || !can_use_endpoint(&endpoint, user) {
            continue;
        }
        let limit = tool_limit(db, &endpoint, user).await?;
        out.extend(endpoint.tool_ids.into_iter().filter(|id| {
            enabled.contains(id) && limit.as_ref().is_none_or(|limit| limit.contains(id))
        }));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use crate::params;
    use serde_json::json;

    fn user(id: &str, role: &str, teams: &[&str]) -> AuthUser {
        AuthUser {
            id: id.into(),
            email: String::new(),
            name: String::new(),
            role: role.into(),
            permissions: Vec::new(),
            teams: teams.iter().map(|t| (*t).to_owned()).collect(),
        }
    }

    fn agent(access: &str, enabled: bool) -> Agent {
        Agent {
            id: "a".into(),
            name: String::new(),
            description: String::new(),
            instructions: String::new(),
            provider_id: String::new(),
            model: String::new(),
            tool_ids: Vec::new(),
            access: access.into(),
            allowed_teams: vec!["ventas".into()],
            allowed_users: vec!["ana".into()],
            enabled,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn an_agent_is_for_its_people_and_its_teams() {
        let restricted = agent("restricted", true);
        assert!(can_use_agent(&restricted, &user("ana", "viewer", &[])));
        assert!(can_use_agent(
            &restricted,
            &user("beto", "viewer", &["ventas"])
        ));
        assert!(!can_use_agent(
            &restricted,
            &user("beto", "viewer", &["otro"])
        ));
        assert!(!can_use_agent(&restricted, &user("jefa", "admin", &[])));
        assert!(can_use_agent(
            &agent("authenticated", true),
            &user("beto", "viewer", &[])
        ));
        assert!(!can_use_agent(
            &agent("authenticated", false),
            &user("ana", "admin", &[])
        ));
        assert!(!can_use_agent(
            &agent("cualquiera", true),
            &user("beto", "viewer", &[])
        ));
    }

    async fn endpoint(db: &Store, slug: &str, access: &str, tools: &[&str], teams: &[&str]) {
        let endpoint: Endpoint = serde_json::from_value(json!({
            "id": "", "name": slug, "slug": slug, "description": "", "toolIds": tools, "resourceIds": [],
            "promptIds": [], "access": access, "allowedRoles": [], "allowedTeams": teams, "enabled": true,
            "createdAt": "", "updatedAt": "",
        }))
        .unwrap();
        endpoints::create(db, endpoint).await.unwrap();
    }

    #[tokio::test]
    async fn the_usable_tools_are_the_ones_of_each_team() {
        for db in stores().await {
            for (id, enabled) in [("t1", 1_i64), ("t2", 1), ("t3", 1), ("apagada", 0)] {
                db.run(
                    "INSERT INTO tools (id, server_id, name, description, input_schema, enabled, created_at, updated_at)
                     VALUES (?,'s',?,'','{}',?,'','')",
                    params![id, id, enabled],
                )
                .await
                .unwrap();
            }
            endpoint(
                &db,
                "abierto",
                "authenticated",
                &["t1", "apagada", "borrada"],
                &[],
            )
            .await;
            endpoint(
                &db,
                "cerrado",
                "restricted",
                &["t2", "t3"],
                &["ventas", "todo"],
            )
            .await;
            let closed = endpoints::by_slug(&db, "cerrado").await.unwrap().unwrap();
            db.batch(&teams::tool_subset_changes(
                "ventas",
                &closed.id,
                &["t2".into()],
            ))
            .await
            .unwrap();
            for (role, teams, expected) in [
                ("viewer", &[][..], &["t1"][..]),
                // Un administrador que no es del equipo tampoco llega.
                ("admin", &[], &["t1"]),
                ("viewer", &["ventas"], &["t1", "t2"]),
                ("admin", &["ventas"], &["t1", "t2", "t3"]),
                ("viewer", &["ventas", "todo"], &["t1", "t2", "t3"]),
            ] {
                let tools = usable_tools(&db, &user("u", role, teams)).await.unwrap();
                let mut tools: Vec<_> = tools.iter().map(String::as_str).collect();
                tools.sort_unstable();
                assert_eq!(tools, expected, "{role} {teams:?}");
            }
        }
    }
}
