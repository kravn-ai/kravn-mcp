//! Endpoints MCP: qué herramientas, recursos y prompts publica cada uno y quién los usa. Espejo de
//! `McpEndpointsRepo`. La tabla se llama `virtual_servers` por historia.

use super::{now, teams::tool_subset_changes, Change, Param, Row, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
    Ok(Endpoint {
        id: row.text("id")?,
        name: row.text("name")?,
        slug: row.text("slug")?,
        description: row.text("description")?,
        tool_ids: row.json("tool_ids")?,
        resource_ids: row.json("resource_ids")?,
        prompt_ids: row.json("prompt_ids")?,
        access: row.text("access")?,
        allowed_roles: row.json("allowed_roles")?,
        allowed_teams: row.json("allowed_teams")?,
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

pub async fn by_slug(db: &Store, slug: &str) -> Result<Option<Endpoint>> {
    let row = db
        .get(
            "SELECT * FROM virtual_servers WHERE slug = ?",
            params![slug],
        )
        .await?;
    row.as_ref().map(from_row).transpose()
}

fn insertion(endpoint: &Endpoint) -> Result<Change<'static>> {
    let at = now();
    Ok(Change::new(
        "INSERT INTO virtual_servers (id, name, slug, description, tool_ids, resource_ids, prompt_ids, access,
           allowed_roles, allowed_teams, enabled, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            &endpoint.id,
            &endpoint.name,
            &endpoint.slug,
            &endpoint.description,
            serde_json::to_string(&endpoint.tool_ids)?,
            serde_json::to_string(&endpoint.resource_ids)?,
            serde_json::to_string(&endpoint.prompt_ids)?,
            &endpoint.access,
            serde_json::to_string(&endpoint.allowed_roles)?,
            serde_json::to_string(&endpoint.allowed_teams)?,
            i64::from(endpoint.enabled),
            &at,
            &at,
        ],
    ))
}

async fn stored(db: &Store, id: &str) -> Result<Endpoint> {
    by_id(db, id).await?.context("the endpoint was not stored")
}

/// Guarda uno nuevo. El identificador y las fechas los pone esta función.
pub async fn create(db: &Store, mut endpoint: Endpoint) -> Result<Endpoint> {
    endpoint.id = new_id();
    db.batch(&[insertion(&endpoint)?]).await?;
    stored(db, &endpoint.id).await
}

/// Una copia apagada, con las mismas reglas: su cadena de plugins y el límite de herramientas de cada equipo.
/// Va todo junto: una copia a medias podría quedar sin los controles del original.
pub async fn duplicate(db: &Store, source: &Endpoint, name: &str, slug: &str) -> Result<Endpoint> {
    let copy = Endpoint {
        id: new_id(),
        name: name.into(),
        slug: slug.into(),
        enabled: false,
        ..source.clone()
    };
    let changes = [
        insertion(&copy)?,
        Change::new(
            "INSERT INTO pipeline_steps (scope, hook_point, plugin_id, position, enabled)
             SELECT ?, hook_point, plugin_id, position, enabled FROM pipeline_steps WHERE scope = ?",
            params![&copy.id, &source.id],
        ),
        Change::new(
            "INSERT INTO team_server_tools (team_id, virtual_server_id, tool_id)
             SELECT team_id, ?, tool_id FROM team_server_tools WHERE virtual_server_id = ?",
            params![&copy.id, &source.id],
        ),
    ];
    db.batch(&changes).await?;
    stored(db, &copy.id).await
}

pub async fn update(db: &Store, id: &str, changes: Vec<(&'static str, Param)>) -> Result<()> {
    db.update("virtual_servers", id, changes).await
}

/// Borra el endpoint con sus límites por equipo y su cadena de plugins.
pub async fn delete(db: &Store, id: &str) -> Result<()> {
    let changes = [
        "DELETE FROM team_server_tools WHERE virtual_server_id = ?",
        "DELETE FROM pipeline_steps WHERE scope = ?",
        "DELETE FROM virtual_servers WHERE id = ?",
    ];
    db.batch(&changes.map(|sql| Change::new(sql, params![id])))
        .await?;
    Ok(())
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
    async fn a_copy_is_off_and_keeps_every_control() {
        for db in stores().await {
            endpoint(&db).await;
            let only = ["t1".to_owned()];
            set_team_access(&db, "e", "a", Some(&only)).await.unwrap();
            db.run(
                "INSERT INTO pipeline_steps (scope, hook_point, plugin_id, position, enabled)
                 VALUES ('e','onToolCall','dlp',0,1)",
                &[],
            )
            .await
            .unwrap();
            let source = by_id(&db, "e").await.unwrap().unwrap();
            let copy = duplicate(&db, &source, "E (copy)", "e-copy").await.unwrap();
            assert!(!copy.enabled);
            assert_eq!(copy.access, "restricted");
            assert_eq!(tool_subset(&db, "a", &copy.id).await.unwrap(), only);
            let steps = crate::db::pipeline::list(&db).await.unwrap();
            assert!(steps
                .iter()
                .any(|s| s.scope == copy.id && s.plugin_id == "dlp"));

            delete(&db, &copy.id).await.unwrap();
            assert!(by_id(&db, &copy.id).await.unwrap().is_none());
            assert!(tool_subset(&db, "a", &copy.id).await.unwrap().is_empty());
            assert_eq!(crate::db::pipeline::list(&db).await.unwrap().len(), 1);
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
