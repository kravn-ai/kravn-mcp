//! Cuentas. Espejo de `UsersRepo`.

use super::{now, Row, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub disabled: bool,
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
    async fn the_same_email_cannot_have_two_accounts() {
        for db in stores().await {
            create(&db, ana()).await.unwrap();
            assert!(is_duplicate(&create(&db, ana()).await.unwrap_err()));
        }
    }
}
