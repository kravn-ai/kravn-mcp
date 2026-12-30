//! OAuth con los servidores MCP que lo piden: a qué servidor de autorización, con qué cliente y los tokens.
//! Espejo de `ServerOAuthRepo`. Todo lo que termina en `_enc` está cifrado.

use super::{now, Store};
use crate::params;
use anyhow::Result;

#[derive(Debug, Clone, Default)]
pub struct Link {
    pub server_id: String,
    pub auth_server_url: String,
    pub metadata: String,
    pub client_info_enc: String,
    pub resource: String,
    pub scope: String,
    pub access_token_enc: String,
    pub refresh_token_enc: String,
    /// Vacía: no vence.
    pub expires_at: String,
    /// Lo que cargó el operador a mano.
    pub operator_config_enc: String,
}

#[derive(Debug, Clone)]
pub struct Pending {
    pub state: String,
    pub server_id: String,
    pub code_verifier_enc: String,
    pub redirect_uri: String,
    pub expires_at: String,
}

pub async fn link(db: &Store, server_id: &str) -> Result<Option<Link>> {
    let row = db
        .get(
            "SELECT * FROM server_oauth WHERE server_id = ?",
            params![server_id],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(Link {
        server_id: row.text("server_id")?,
        auth_server_url: row.text("auth_server_url")?,
        metadata: row.text("metadata")?,
        client_info_enc: row.text("client_info_enc")?,
        resource: row.text("resource")?,
        scope: row.text("scope")?,
        access_token_enc: row.text("access_token_enc")?,
        refresh_token_enc: row.text("refresh_token_enc")?,
        expires_at: row.text("expires_at")?,
        operator_config_enc: row.text("operator_config_enc")?,
    }))
}

/// Guarda el servidor de autorización y el cliente, sin tocar los tokens.
pub async fn save_link(db: &Store, link: &Link) -> Result<()> {
    let at = now();
    db.run(
        "INSERT INTO server_oauth (server_id, auth_server_url, metadata, client_info_enc, resource, scope,
           access_token_enc, refresh_token_enc, expires_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,'','','',?,?)
         ON CONFLICT (server_id) DO UPDATE SET auth_server_url = excluded.auth_server_url,
           metadata = excluded.metadata, client_info_enc = excluded.client_info_enc, resource = excluded.resource,
           scope = excluded.scope, updated_at = excluded.updated_at",
        params![
            &link.server_id,
            &link.auth_server_url,
            &link.metadata,
            &link.client_info_enc,
            &link.resource,
            &link.scope,
            &at,
            &at
        ],
    )
    .await?;
    Ok(())
}

pub async fn save_operator_config(db: &Store, server_id: &str, config_enc: &str) -> Result<()> {
    let at = now();
    db.run(
        "INSERT INTO server_oauth (server_id, auth_server_url, metadata, client_info_enc, resource, scope,
           access_token_enc, refresh_token_enc, expires_at, operator_config_enc, created_at, updated_at)
         VALUES (?,'','{}','','','','','','',?,?,?)
         ON CONFLICT (server_id) DO UPDATE SET operator_config_enc = excluded.operator_config_enc,
           updated_at = excluded.updated_at",
        params![server_id, config_enc, &at, &at],
    )
    .await?;
    Ok(())
}

pub async fn save_tokens(
    db: &Store,
    server_id: &str,
    access_enc: &str,
    refresh_enc: &str,
    expires_at: &str,
) -> Result<()> {
    db.run(
        "UPDATE server_oauth SET access_token_enc = ?, refresh_token_enc = ?, expires_at = ?, updated_at = ?
         WHERE server_id = ?",
        params![access_enc, refresh_enc, expires_at, now(), server_id],
    )
    .await?;
    Ok(())
}

/// Anota una autorización que empieza, y borra las vencidas.
pub async fn create_pending(db: &Store, pending: &Pending) -> Result<()> {
    let at = now();
    db.run(
        "DELETE FROM server_oauth_pending WHERE expires_at < ?",
        params![&at],
    )
    .await?;
    db.run(
        "INSERT INTO server_oauth_pending (state, server_id, code_verifier, redirect_uri, expires_at, created_at)
         VALUES (?,?,?,?,?,?)",
        params![
            &pending.state,
            &pending.server_id,
            &pending.code_verifier_enc,
            &pending.redirect_uri,
            &pending.expires_at,
            &at
        ],
    )
    .await?;
    Ok(())
}

/// La entrega y la borra en un solo paso: el `state` sirve una sola vez.
pub async fn take_pending(db: &Store, state: &str) -> Result<Option<Pending>> {
    let row = db
        .get(
            "DELETE FROM server_oauth_pending WHERE state = ? RETURNING *",
            params![state],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(Pending {
        state: row.text("state")?,
        server_id: row.text("server_id")?,
        code_verifier_enc: row.text("code_verifier")?,
        redirect_uri: row.text("redirect_uri")?,
        expires_at: row.text("expires_at")?,
    }))
}
