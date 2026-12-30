//! Endpoints MCP: qué herramientas, recursos y prompts publica cada uno y quién los usa. Espejo de
//! `McpEndpointsRepo`. La tabla se llama `virtual_servers` por historia.

use super::{now, teams::tool_subset_changes, Change, Row, Store};
use crate::params;
use anyhow::{bail, Context, Result};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub tool_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub prompt_ids: Vec<String>,
    /// `public`, `authenticated` o `restricted`.
    pub access: String,
    pub allowed_roles: Vec<String>,
    pub allowed_teams: Vec<String>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn from_row(row: &Row) -> Result<Endpoint> {
    let list = |column: &str| -> Result<Vec<String>> {
        let text = row.text(column)?;
        if text.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str(&text).with_context(|| format!("virtual_servers.{column}"))
    };
    Ok(Endpoint {
        id: row.text("id")?,
        name: row.text("name")?,
        slug: row.text("slug")?,
        description: row.text("description")?,
        tool_ids: list("tool_ids")?,
        resource_ids: list("resource_ids")?,
        prompt_ids: list("prompt_ids")?,
        access: row.text("access")?,
        allowed_roles: list("allowed_roles")?,
        allowed_teams: list("allowed_teams")?,
        enabled: row.flag("enabled")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store) -> Result<Vec<Endpoint>> {
    let rows = db
        .all("SELECT * FROM virtual_servers ORDER BY created_at ASC", &[])
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<Endpoint>> {
    let row = db
        .get("SELECT * FROM virtual_servers WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

/// Le da o le quita el endpoint a un equipo, junto con su límite de herramientas. `None` si no existe.
///
/// Todo va en una transacción que solo vale si nadie cambió la lista de equipos desde que se leyó: un cambio
/// a la vez que otro no puede devolverle el acceso a quien se lo acaban de quitar, y una falla a mitad de
/// camino no puede dejar a un equipo sin su límite.
pub async fn set_team_access(
    db: &Store,
    id: &str,
    team_id: &str,
    grant: Option<&[String]>,
) -> Result<Option<()>> {
    for _ in 0..50 {
        let row = db
            .get("SELECT * FROM virtual_servers WHERE id = ?", params![id])
            .await?;
        let Some(row) = row else { return Ok(None) };
        let before = row.text("allowed_teams")?;
        let endpoint = from_row(&row)?;
        let mut teams = endpoint.allowed_teams;
        teams.retain(|t| t != team_id);
        // Con otro acceso el endpoint está abierto a todos, y dárselo a un equipo no cambiaría nada.
        let access = if grant.is_some() {
            teams.push(team_id.into());
            "restricted"
        } else {
            &endpoint.access
        };
        let mut changes = vec![Change {
            sql: "UPDATE virtual_servers SET allowed_teams = ?, access = ?, updated_at = ?
                  WHERE id = ? AND allowed_teams = ?",
            params: params![serde_json::to_string(&teams)?, access, now(), id, before].to_vec(),
            must_match: true,
        }];
        changes.extend(tool_subset_changes(team_id, id, grant.unwrap_or_default()));
        if db.batch(&changes).await? {
            return Ok(Some(()));
        }
    }
    bail!("the endpoint keeps changing")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{teams::tool_subset, testing::stores};

    async fn endpoint(db: &Store) {
        db.run(
            "INSERT INTO virtual_servers (id, name, slug, description, tool_ids, resource_ids, prompt_ids, access,
               allowed_roles, allowed_teams, enabled, created_at, updated_at)
             VALUES ('e','E','e','','[]','[]','[]','public','[]','[]',1,'','')",
            &[],
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn simultaneous_changes_do_not_undo_each_other() {
        for db in stores().await {
            endpoint(&db).await;
            for _ in 0..10 {
                set_team_access(&db, "e", "a", Some(&[])).await.unwrap();
                let (b, a) = tokio::join!(
                    set_team_access(&db, "e", "b", Some(&[])),
                    set_team_access(&db, "e", "a", None),
                );
                a.unwrap();
                b.unwrap();
                let teams = by_id(&db, "e").await.unwrap().unwrap().allowed_teams;
                assert_eq!(teams, ["b"]);
            }
        }
    }

    #[tokio::test]
    async fn a_failed_change_leaves_everything_as_it_was() {
        for db in stores().await {
            endpoint(&db).await;
            let first = ["t1".to_owned()];
            set_team_access(&db, "e", "a", Some(&first)).await.unwrap();
            // Sin la tabla de límites, el segundo paso falla.
            db.run("DROP TABLE team_server_tools", &[]).await.unwrap();
            assert!(set_team_access(&db, "e", "a", None).await.is_err());
            assert_eq!(by_id(&db, "e").await.unwrap().unwrap().allowed_teams, ["a"]);
            assert!(tool_subset(&db, "a", "e").await.is_err());
            assert!(set_team_access(&db, "nada", "a", None)
                .await
                .unwrap()
                .is_none());
        }
    }
}
