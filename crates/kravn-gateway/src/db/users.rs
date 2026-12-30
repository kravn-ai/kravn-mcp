//! Cuentas. Espejo de `UsersRepo`.

use super::{now, Change, Param, Row, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};
use serde::Serialize;

/// Se escribe como la ve la API: sin la contraseña.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub disabled: bool,
    #[serde(skip)]
    pub password_hash: String,
    pub created_at: String,
    pub updated_at: String,
}

pub struct NewUser<'a> {
    pub email: &'a str,
    pub name: &'a str,
    pub role: &'a str,
    pub password_hash: &'a str,
}

fn from_row(row: &Row) -> Result<User> {
    Ok(User {
        id: row.text("id")?,
        email: row.text("email")?,
        name: row.text("name")?,
        role: row.text("role")?,
        disabled: row.flag("disabled")?,
        password_hash: row.text("password_hash")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn count(db: &Store) -> Result<i64> {
    let row = db.get("SELECT COUNT(*) AS c FROM users", &[]).await?;
    row.context("COUNT returned no row")?.int("c")
}

pub async fn create(db: &Store, user: NewUser<'_>) -> Result<User> {
    let (id, at) = (new_id(), now());
    db.run(
        "INSERT INTO users (id, email, name, role, password_hash, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            &id,
            user.email.to_lowercase(),
            user.name,
            user.role,
            user.password_hash,
            &at,
            &at
        ],
    )
    .await?;
    by_id(db, &id)
        .await?
        .context("the user just created is gone")
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<User>> {
    let row = db
        .get("SELECT * FROM users WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

/// Sin distinguir mayúsculas: el correo se guarda en minúsculas.
pub async fn by_email(db: &Store, email: &str) -> Result<Option<User>> {
    let row = db
        .get(
            "SELECT * FROM users WHERE email = ?",
            params![email.to_lowercase()],
        )
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn list(db: &Store) -> Result<Vec<User>> {
    let rows = db
        .all("SELECT * FROM users ORDER BY created_at ASC", &[])
        .await?;
    rows.iter().map(from_row).collect()
}

#[derive(Debug, Default)]
pub struct Changes {
    pub name: Option<String>,
    pub email: Option<String>,
    pub role: Option<String>,
    pub disabled: Option<bool>,
    pub password_hash: Option<String>,
}

pub async fn update(db: &Store, id: &str, changes: Changes) -> Result<()> {
    let disabled = changes.disabled.map(|d| Param::Int(d.into()));
    let changes = [
        ("name", changes.name.map(Param::Text)),
        (
            "email",
            changes.email.map(|e| Param::Text(e.to_lowercase())),
        ),
        ("role", changes.role.map(Param::Text)),
        ("disabled", disabled),
        ("password_hash", changes.password_hash.map(Param::Text)),
    ];
    let changes = changes.into_iter().filter_map(|(c, v)| Some((c, v?)));
    db.update("users", id, changes.collect()).await
}

/// ¿Queda algún administrador que pueda entrar, sin contar a este?
pub async fn another_admin_can_enter(db: &Store, id: &str) -> Result<bool> {
    let row = db
        .get(
            "SELECT id FROM users WHERE role = ? AND disabled = 0 AND id <> ? LIMIT 1",
            params!["admin", id],
        )
        .await?;
    Ok(row.is_some())
}

/// Un cliente conectado por OAuth ya no puede pedir más tokens en nombre de esta cuenta.
pub async fn drop_oauth_grants(db: &Store, id: &str) -> Result<()> {
    db.run(
        "DELETE FROM oauth_refresh_tokens WHERE user_id = ?",
        params![id],
    )
    .await?;
    Ok(())
}

/// Borra la cuenta, lo que la une a sus equipos y los permisos que dio por OAuth.
pub async fn delete(db: &Store, id: &str) -> Result<()> {
    let changes = [
        "DELETE FROM oauth_refresh_tokens WHERE user_id = ?",
        "DELETE FROM team_members WHERE user_id = ?",
        "DELETE FROM users WHERE id = ?",
    ];
    db.batch(&changes.map(|sql| Change::new(sql, params![id])))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{is_duplicate, testing::stores};

    fn ana<'a>() -> NewUser<'a> {
        NewUser {
            email: "Ana@B.co",
            name: "Ana",
            role: "viewer",
            password_hash: "h",
        }
    }

    #[tokio::test]
    async fn an_account_is_found_by_email_in_any_case() {
        for db in stores().await {
            assert_eq!(count(&db).await.unwrap(), 0);
            let user = create(&db, ana()).await.unwrap();
            assert_eq!((user.email.as_str(), user.disabled), ("ana@b.co", false));
            let found = by_email(&db, "ANA@b.CO").await.unwrap().unwrap();
            assert_eq!(found.id, user.id);
            assert_eq!(count(&db).await.unwrap(), 1);
            assert!(by_id(&db, "otra").await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn only_what_is_sent_changes() {
        for db in stores().await {
            let user = create(&db, ana()).await.unwrap();
            let changes = Changes {
                email: Some("NUEVO@b.co".into()),
                disabled: Some(true),
                ..Changes::default()
            };
            update(&db, &user.id, changes).await.unwrap();
            let after = by_id(&db, &user.id).await.unwrap().unwrap();
            assert_eq!(
                (after.email.as_str(), after.name.as_str(), after.disabled),
                ("nuevo@b.co", "Ana", true)
            );
            update(&db, &user.id, Changes::default()).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_disabled_admin_does_not_count_as_another_one() {
        for db in stores().await {
            let mut ids = Vec::new();
            for email in ["a@b.co", "b@b.co"] {
                let admin = NewUser {
                    email,
                    role: "admin",
                    ..ana()
                };
                ids.push(create(&db, admin).await.unwrap().id);
            }
            assert!(another_admin_can_enter(&db, &ids[0]).await.unwrap());
            let off = Changes {
                disabled: Some(true),
                ..Changes::default()
            };
            update(&db, &ids[1], off).await.unwrap();
            assert!(!another_admin_can_enter(&db, &ids[0]).await.unwrap());
        }
    }

    #[test]
    fn the_password_is_never_written_out() {
        let user = User {
            id: "u".into(),
            email: String::new(),
            name: String::new(),
            role: String::new(),
            disabled: false,
            password_hash: "scrypt$secreto".into(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert!(!serde_json::to_string(&user).unwrap().contains("secreto"));
    }

    #[tokio::test]
    async fn the_same_email_cannot_have_two_accounts() {
        for db in stores().await {
            create(&db, ana()).await.unwrap();
            assert!(is_duplicate(&create(&db, ana()).await.unwrap_err()));
        }
    }
}
