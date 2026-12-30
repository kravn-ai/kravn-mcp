//! Sesiones abiertas: una fila por token de sesión emitido. Espejo de `SessionsRepo`.
//!
//! Sirven para el cierre por inactividad y para que cada uno vea y cierre las suyas. Cerrar una también
//! anula su token (`tokens::revoke`), que es lo que lo rechaza al instante.

use super::{now, Row, Store};
use crate::params;
use anyhow::Result;

#[derive(Debug, Clone)]
pub struct Session {
    pub jti: String,
    pub user_id: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub expires_at: String,
    pub revoked: bool,
    pub ip: String,
    pub user_agent: String,
}

pub struct NewSession<'a> {
    pub jti: &'a str,
    pub user_id: &'a str,
    pub expires_at: &'a str,
    pub ip: &'a str,
    pub user_agent: &'a str,
}

fn from_row(row: &Row) -> Result<Session> {
    Ok(Session {
        jti: row.text("jti")?,
        user_id: row.text("user_id")?,
        created_at: row.text("created_at")?,
        last_seen_at: row.text("last_seen_at")?,
        expires_at: row.text("expires_at")?,
        revoked: row.flag("revoked")?,
        ip: row.text("ip")?,
        user_agent: row.text("user_agent")?,
    })
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

pub async fn create(db: &Store, session: NewSession<'_>) -> Result<()> {
    let at = now();
    db.run(
        "INSERT INTO sessions (jti, user_id, created_at, last_seen_at, expires_at, revoked, ip, user_agent)
         VALUES (?,?,?,?,?,0,?,?)",
        params![
            session.jti,
            session.user_id,
            &at,
            &at,
            session.expires_at,
            cut(session.ip, 64),
            cut(session.user_agent, 512)
        ],
    )
    .await?;
    Ok(())
}

pub async fn get(db: &Store, jti: &str) -> Result<Option<Session>> {
    let row = db
        .get("SELECT * FROM sessions WHERE jti = ?", params![jti])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn touch(db: &Store, jti: &str) -> Result<()> {
    db.run(
        "UPDATE sessions SET last_seen_at = ? WHERE jti = ?",
        params![now(), jti],
    )
    .await?;
    Ok(())
}

/// Las que siguen abiertas, primero la que se usó hace menos.
pub async fn active_for_user(db: &Store, user_id: &str) -> Result<Vec<Session>> {
    let rows = db
        .all(
            "SELECT * FROM sessions WHERE user_id = ? AND revoked = 0 AND expires_at > ? ORDER BY last_seen_at DESC",
            params![user_id, now()],
        )
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn revoke(db: &Store, jti: &str) -> Result<()> {
    db.run(
        "UPDATE sessions SET revoked = 1 WHERE jti = ?",
        params![jti],
    )
    .await?;
    Ok(())
}

/// Cierra las de un usuario, menos una si se indica. Devuelve cuáles cerró.
pub async fn revoke_all(db: &Store, user_id: &str, except: Option<&str>) -> Result<Vec<String>> {
    let rows = db
        .all(
            "SELECT jti FROM sessions WHERE user_id = ? AND revoked = 0",
            params![user_id],
        )
        .await?;
    let mut closed = Vec::new();
    for row in &rows {
        let jti = row.text("jti")?;
        if Some(jti.as_str()) != except {
            revoke(db, &jti).await?;
            closed.push(jti);
        }
    }
    Ok(closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;

    async fn open(db: &Store, jti: &str, user_id: &str, expires_at: &str) {
        let session = NewSession {
            jti,
            user_id,
            expires_at,
            ip: "1.2.3.4",
            user_agent: &"x".repeat(600),
        };
        create(db, session).await.unwrap();
    }

    #[tokio::test]
    async fn only_open_sessions_of_that_user_are_listed() {
        for db in stores().await {
            open(&db, "a", "ana", "2999-01-01").await;
            open(&db, "vencida", "ana", "2000-01-01").await;
            open(&db, "cerrada", "ana", "2999-01-01").await;
            open(&db, "ajena", "beto", "2999-01-01").await;
            revoke(&db, "cerrada").await.unwrap();
            let list = active_for_user(&db, "ana").await.unwrap();
            assert_eq!(list.len(), 1);
            assert_eq!((list[0].jti.as_str(), list[0].revoked), ("a", false));
            assert_eq!(list[0].user_agent.len(), 512);
        }
    }

    #[tokio::test]
    async fn closing_the_others_keeps_the_current_one() {
        for db in stores().await {
            for jti in ["a", "b", "c"] {
                open(&db, jti, "ana", "2999-01-01").await;
            }
            open(&db, "ajena", "beto", "2999-01-01").await;
            let mut closed = revoke_all(&db, "ana", Some("b")).await.unwrap();
            closed.sort();
            assert_eq!(closed, ["a", "c"]);
            assert!(!get(&db, "b").await.unwrap().unwrap().revoked);
            assert!(!get(&db, "ajena").await.unwrap().unwrap().revoked);
        }
    }
}
