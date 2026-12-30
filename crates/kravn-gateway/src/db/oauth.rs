//! Lo que guarda el servidor de autorización de los endpoints MCP. Espejo de `OAuthRepo`.

use super::{now, Row, Store};
use crate::params;
use anyhow::Result;

#[derive(Debug, Clone)]
pub struct Client {
    pub id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub grant_types: Vec<String>,
    pub scope: String,
}

/// Un pedido de autorización que espera el ingreso y el visto bueno del usuario.
#[derive(Debug, Clone)]
pub struct Pending {
    pub id: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub scope: String,
    pub state: String,
    pub resource: String,
    /// El hash de la cookie del navegador que lo empezó.
    pub binding_hash: String,
    pub expires_at: String,
}

#[derive(Debug, Clone)]
pub struct Code {
    pub code: String,
    pub client_id: String,
    pub user_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub scope: String,
    pub resource: String,
    pub expires_at: String,
}

#[derive(Debug, Clone)]
pub struct Refresh {
    pub id: String,
    pub token_hash: String,
    pub client_id: String,
    pub user_id: String,
    pub scope: String,
    pub expires_at: String,
}

pub async fn create_client(db: &Store, client: &Client) -> Result<()> {
    db.run(
        "INSERT INTO oauth_clients (id, name, redirect_uris, grant_types, scope, token_endpoint_auth_method, created_at)
         VALUES (?,?,?,?,?,'none',?)",
        params![
            &client.id,
            &client.name,
            serde_json::to_string(&client.redirect_uris)?,
            serde_json::to_string(&client.grant_types)?,
            &client.scope,
            now()
        ],
    )
    .await?;
    Ok(())
}

pub async fn client(db: &Store, id: &str) -> Result<Option<Client>> {
    let row = db
        .get("SELECT * FROM oauth_clients WHERE id = ?", params![id])
        .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(Client {
        id: row.text("id")?,
        name: row.text("name")?,
        redirect_uris: row.json("redirect_uris")?,
        grant_types: row.json("grant_types")?,
        scope: row.text("scope")?,
    }))
}

pub async fn count_clients(db: &Store) -> Result<i64> {
    let row = db
        .get("SELECT COUNT(*) AS n FROM oauth_clients", &[])
        .await?;
    row.map_or(Ok(0), |row| row.int("n"))
}

pub async fn create_pending(db: &Store, pending: &Pending) -> Result<()> {
    db.run(
        "INSERT INTO oauth_pending (id, client_id, redirect_uri, code_challenge, code_challenge_method, scope, state,
           resource, binding_hash, expires_at, created_at)
         VALUES (?,?,?,?,'S256',?,?,?,?,?,?)",
        params![
            &pending.id,
            &pending.client_id,
            &pending.redirect_uri,
            &pending.code_challenge,
            &pending.scope,
            &pending.state,
            &pending.resource,
            &pending.binding_hash,
            &pending.expires_at,
            now()
        ],
    )
    .await?;
    Ok(())
}

fn pending_from(row: &Row) -> Result<Pending> {
    Ok(Pending {
        id: row.text("id")?,
        client_id: row.text("client_id")?,
        redirect_uri: row.text("redirect_uri")?,
        code_challenge: row.text("code_challenge")?,
        scope: row.text("scope")?,
        state: row.text("state")?,
        resource: row.text("resource")?,
        binding_hash: row.text("binding_hash")?,
        expires_at: row.text("expires_at")?,
    })
}

pub async fn pending(db: &Store, id: &str) -> Result<Option<Pending>> {
    let row = db
        .get("SELECT * FROM oauth_pending WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(pending_from).transpose()
}

/// Se responde una sola vez: `false` si otro ya lo hizo.
pub async fn close_pending(db: &Store, id: &str) -> Result<bool> {
    let done = db
        .run("DELETE FROM oauth_pending WHERE id = ?", params![id])
        .await?;
    Ok(done > 0)
}

pub async fn create_code(db: &Store, code: &Code) -> Result<()> {
    db.run(
        "INSERT INTO oauth_auth_codes (code, client_id, user_id, redirect_uri, code_challenge, code_challenge_method,
           scope, resource, expires_at, created_at)
         VALUES (?,?,?,?,?,'S256',?,?,?,?)",
        params![
            &code.code,
            &code.client_id,
            &code.user_id,
            &code.redirect_uri,
            &code.code_challenge,
            &code.scope,
            &code.resource,
            &code.expires_at,
            now()
        ],
    )
    .await?;
    Ok(())
}

/// Lo entrega y lo borra en un solo paso: de dos canjes a la vez, solo uno lo recibe.
pub async fn take_code(db: &Store, code: &str) -> Result<Option<Code>> {
    let row = db
        .get(
            "DELETE FROM oauth_auth_codes WHERE code = ? RETURNING *",
            params![code],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(Code {
        code: row.text("code")?,
        client_id: row.text("client_id")?,
        user_id: row.text("user_id")?,
        redirect_uri: row.text("redirect_uri")?,
        code_challenge: row.text("code_challenge")?,
        scope: row.text("scope")?,
        resource: row.text("resource")?,
        expires_at: row.text("expires_at")?,
    }))
}

pub async fn create_refresh(db: &Store, refresh: &Refresh) -> Result<()> {
    db.run(
        "INSERT INTO oauth_refresh_tokens (id, token_hash, client_id, user_id, scope, expires_at, created_at)
         VALUES (?,?,?,?,?,?,?)",
        params![
            &refresh.id,
            &refresh.token_hash,
            &refresh.client_id,
            &refresh.user_id,
            &refresh.scope,
            &refresh.expires_at,
            now()
        ],
    )
    .await?;
    Ok(())
}

/// Cada uno sirve una sola vez, igual que un código.
pub async fn take_refresh(db: &Store, token_hash: &str) -> Result<Option<Refresh>> {
    let row = db
        .get(
            "DELETE FROM oauth_refresh_tokens WHERE token_hash = ? RETURNING *",
            params![token_hash],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(Refresh {
        id: row.text("id")?,
        token_hash: row.text("token_hash")?,
        client_id: row.text("client_id")?,
        user_id: row.text("user_id")?,
        scope: row.text("scope")?,
        expires_at: row.text("expires_at")?,
    }))
}

/// Borra lo vencido.
pub async fn clean(db: &Store) -> Result<()> {
    let at = now();
    for sql in [
        "DELETE FROM oauth_auth_codes WHERE expires_at < ?",
        "DELETE FROM oauth_pending WHERE expires_at < ?",
        "DELETE FROM oauth_refresh_tokens WHERE expires_at < ?",
    ] {
        db.run(sql, params![&at]).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;

    #[tokio::test]
    async fn a_code_is_given_out_only_once() {
        for db in stores().await {
            let code = Code {
                code: "c".into(),
                client_id: "cl".into(),
                user_id: "u".into(),
                redirect_uri: "https://a.co".into(),
                code_challenge: "x".into(),
                scope: "mcp".into(),
                resource: String::new(),
                expires_at: now(),
            };
            create_code(&db, &code).await.unwrap();
            let (a, b) = tokio::join!(take_code(&db, "c"), take_code(&db, "c"));
            let given = [a.unwrap(), b.unwrap()];
            assert_eq!(given.iter().filter(|c| c.is_some()).count(), 1);
        }
    }
}
