//! Equipos, quién está en cada uno y qué herramientas puede usar. Espejo de `TeamsRepo`.

use super::{is_duplicate, now, Change, Param, Row, Store};
use crate::contracts::permissions::{
    PLATFORM_ADMIN_TEAM_ID, PLATFORM_ADMIN_TEAM_NAME, PLATFORM_ADMIN_TEAM_SLUG,
};
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    /// Solo lo calcula `list`.
    pub member_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub team_id: String,
    pub user_id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub joined_at: String,
}

fn from_row(row: &Row) -> Result<Team> {
    Ok(Team {
        id: row.text("id")?,
        name: row.text("name")?,
        slug: row.text("slug")?,
        description: row.text("description")?,
        member_count: 0,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store) -> Result<Vec<Team>> {
    let rows = db
        .all(
            "SELECT t.*, (SELECT COUNT(*) FROM team_members m WHERE m.team_id = t.id) AS member_count
             FROM teams t ORDER BY t.created_at ASC",
            &[],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Team {
                member_count: row.int("member_count")?,
                ..from_row(row)?
            })
        })
        .collect()
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<Team>> {
    let row = db
        .get("SELECT * FROM teams WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn by_slug(db: &Store, slug: &str) -> Result<Option<Team>> {
    let row = db
        .get("SELECT * FROM teams WHERE slug = ?", params![slug])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn create(db: &Store, name: &str, slug: &str, description: &str) -> Result<Team> {
    let (id, at) = (new_id(), now());
    db.run(
        "INSERT INTO teams (id, name, slug, description, created_at, updated_at) VALUES (?,?,?,?,?,?)",
        params![&id, name, slug, description, &at, &at],
    )
    .await?;
    by_id(db, &id)
        .await?
        .context("the team just created is gone")
}

pub async fn update(
    db: &Store,
    id: &str,
    name: Option<String>,
    slug: Option<String>,
    description: Option<String>,
) -> Result<()> {
    let changes = [("name", name), ("slug", slug), ("description", description)];
    let changes = changes
        .into_iter()
        .filter_map(|(c, v)| Some((c, Param::Text(v?))));
    db.update("teams", id, changes.collect()).await
}

pub async fn delete(db: &Store, id: &str) -> Result<()> {
    let changes = [
        "DELETE FROM team_members WHERE team_id = ?",
        "DELETE FROM team_server_tools WHERE team_id = ?",
        "DELETE FROM teams WHERE id = ?",
    ];
    db.batch(&changes.map(|sql| Change::new(sql, params![id])))
        .await?;
    Ok(())
}

pub async fn members(db: &Store, team_id: &str) -> Result<Vec<Member>> {
    let rows = db
        .all(
            "SELECT m.team_id, m.user_id, m.role, m.joined_at, u.email, u.name
             FROM team_members m JOIN users u ON u.id = m.user_id
             WHERE m.team_id = ? ORDER BY m.joined_at ASC",
            params![team_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Member {
                team_id: row.text("team_id")?,
                user_id: row.text("user_id")?,
                email: row.text("email")?,
                name: row.text("name")?,
                role: row.text("role")?,
                joined_at: row.text("joined_at")?,
            })
        })
        .collect()
}

pub async fn remove_member(db: &Store, team_id: &str, user_id: &str) -> Result<()> {
    db.run(
        "DELETE FROM team_members WHERE team_id = ? AND user_id = ?",
        params![team_id, user_id],
    )
    .await?;
    Ok(())
}

/// Las herramientas de un endpoint a las que está limitado un equipo. Vacía: puede usar todas.
pub async fn tool_subset(db: &Store, team_id: &str, endpoint_id: &str) -> Result<Vec<String>> {
    let rows = db
        .all(
            "SELECT tool_id FROM team_server_tools WHERE team_id = ? AND virtual_server_id = ?",
            params![team_id, endpoint_id],
        )
        .await?;
    rows.iter().map(|row| row.text("tool_id")).collect()
}

/// Los cambios que dejan a un equipo limitado a estas herramientas.
pub fn tool_subset_changes(
    team_id: &str,
    endpoint_id: &str,
    tool_ids: &[String],
) -> Vec<Change<'static>> {
    let mut changes = vec![Change::new(
        "DELETE FROM team_server_tools WHERE team_id = ? AND virtual_server_id = ?",
        params![team_id, endpoint_id],
    )];
    for tool_id in tool_ids.iter().collect::<BTreeSet<_>>() {
        changes.push(Change::new(
            "INSERT INTO team_server_tools (team_id, virtual_server_id, tool_id) VALUES (?,?,?)",
            params![team_id, endpoint_id, tool_id],
        ));
    }
    changes
}

pub async fn ids_for_user(db: &Store, user_id: &str) -> Result<Vec<String>> {
    let rows = db
        .all(
            "SELECT team_id FROM team_members WHERE user_id = ?",
            params![user_id],
        )
        .await?;
    rows.iter().map(|row| row.text("team_id")).collect()
}

/// Suma a alguien al equipo, o le cambia el rol si ya estaba.
pub async fn add_member(db: &Store, team_id: &str, user_id: &str, role: &str) -> Result<()> {
    db.run(
        "INSERT INTO team_members (team_id, user_id, role, joined_at) VALUES (?,?,?,?)
         ON CONFLICT (team_id, user_id) DO UPDATE SET role = excluded.role, joined_at = excluded.joined_at",
        params![team_id, user_id, role, now()],
    )
    .await?;
    Ok(())
}

async fn ensure_admin_team(db: &Store) -> Result<()> {
    let at = now();
    let created = db
        .run(
            "INSERT INTO teams (id, name, slug, description, created_at, updated_at)
             SELECT ?, ?, ?, ?, ?, ? WHERE NOT EXISTS (SELECT 1 FROM teams WHERE id = ?)",
            params![
                PLATFORM_ADMIN_TEAM_ID,
                PLATFORM_ADMIN_TEAM_NAME,
                PLATFORM_ADMIN_TEAM_SLUG,
                "Members can access the Kravn administration console. Consumers of MCPs are not in this team.",
                &at,
                &at,
                PLATFORM_ADMIN_TEAM_ID,
            ],
        )
        .await;
    match created {
        // Otra réplica lo creó al mismo tiempo.
        Err(e) if is_duplicate(&e) => Ok(()),
        other => other.map(drop),
    }
}

pub async fn ensure_admin_membership(db: &Store, user_id: &str) -> Result<()> {
    ensure_admin_team(db).await?;
    add_member(db, PLATFORM_ADMIN_TEAM_ID, user_id, "owner").await
}

/// Deja el equipo creado y con todos los administradores adentro. Corre en cada arranque.
pub async fn reconcile_admins(db: &Store) -> Result<()> {
    ensure_admin_team(db).await?;
    let admins = db
        .all("SELECT id FROM users WHERE role = ?", params!["admin"])
        .await?;
    for admin in &admins {
        add_member(db, PLATFORM_ADMIN_TEAM_ID, &admin.text("id")?, "owner").await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{testing::stores, users};

    async fn user(db: &Store, email: &str, role: &str) -> String {
        let new = users::NewUser {
            email,
            name: "",
            role,
            password_hash: "h",
        };
        users::create(db, new).await.unwrap().id
    }

    #[tokio::test]
    async fn every_admin_ends_in_the_team_and_nobody_else() {
        for db in stores().await {
            let admin = user(&db, "a@b.co", "admin").await;
            let viewer = user(&db, "v@b.co", "viewer").await;
            reconcile_admins(&db).await.unwrap();
            reconcile_admins(&db).await.unwrap();
            assert_eq!(
                ids_for_user(&db, &admin).await.unwrap(),
                [PLATFORM_ADMIN_TEAM_ID]
            );
            assert!(ids_for_user(&db, &viewer).await.unwrap().is_empty());
            let teams = db.all("SELECT id FROM teams", &[]).await.unwrap();
            assert_eq!(teams.len(), 1);
        }
    }

    #[tokio::test]
    async fn deleting_a_team_leaves_nothing_behind() {
        for db in stores().await {
            let ana = user(&db, "a@b.co", "viewer").await;
            let team = create(&db, "Datos", "datos", "").await.unwrap();
            add_member(&db, &team.id, &ana, "member").await.unwrap();
            let tools = ["t1".to_owned(), "t1".to_owned(), "t2".to_owned()];
            db.batch(&tool_subset_changes(&team.id, "e", &tools))
                .await
                .unwrap();
            assert_eq!(tool_subset(&db, &team.id, "e").await.unwrap().len(), 2);
            assert_eq!(list(&db).await.unwrap()[0].member_count, 1);
            assert_eq!(members(&db, &team.id).await.unwrap()[0].email, "a@b.co");
            delete(&db, &team.id).await.unwrap();
            assert!(by_slug(&db, "datos").await.unwrap().is_none());
            assert!(ids_for_user(&db, &ana).await.unwrap().is_empty());
            assert!(tool_subset(&db, &team.id, "e").await.unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn adding_someone_twice_updates_the_role() {
        for db in stores().await {
            add_member(&db, "t", "u", "member").await.unwrap();
            add_member(&db, "t", "u", "owner").await.unwrap();
            let rows = db.all("SELECT role FROM team_members", &[]).await.unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].text("role").unwrap(), "owner");
        }
    }
}
