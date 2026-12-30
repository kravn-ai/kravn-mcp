//! Equipos. Espejo de `TeamsRepo`; por ahora, la pertenencia y el equipo que abre la consola.

use super::{is_duplicate, now, Store};
use crate::contracts::permissions::{
    PLATFORM_ADMIN_TEAM_ID, PLATFORM_ADMIN_TEAM_NAME, PLATFORM_ADMIN_TEAM_SLUG,
};
use crate::params;
use anyhow::Result;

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
