//! Servidores MCP conectados. Espejo de `ServersRepo`.

use super::{now, Change, Row, Store};
use crate::params;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Map, Value};

/// Un servidor como lo ve el panel: de los secretos solo se sabe si están.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    /// `streamable-http`, `sse`, `stdio`, `plugin` o `a2a`.
    pub transport: String,
    pub url: String,
    /// El programa de un servidor `stdio`, o el tipo de plugin de uno `plugin`.
    pub command: String,
    pub args: Vec<String>,
    pub env: Map<String, Value>,
    pub headers: Map<String, Value>,
    /// `none`, `bearer`, `basic` u `oauth`.
    pub auth_type: String,
    pub auth_value_set: bool,
    pub tls_ca: String,
    pub tls_client_cert: String,
    pub tls_client_key_set: bool,
    pub enabled: bool,
    pub status: String,
    pub last_error: String,
    pub last_seen_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Lo que no sale del gateway. Las credenciales están cifradas.
#[derive(Clone, Default)]
pub struct Secrets {
    pub auth_value: String,
    pub tls_client_key: String,
    /// La configuración de una instancia de plugin, en JSON y con los campos secretos cifrados.
    pub plugin_config: String,
}

fn from_row(row: &Row) -> Result<Server> {
    Ok(Server {
        id: row.text("id")?,
        name: row.text("name")?,
        slug: row.text("slug")?,
        description: row.text("description")?,
        transport: row.text("transport")?,
        url: row.text("url")?,
        command: row.text("command")?,
        args: row.json("args")?,
        env: row.json("env")?,
        headers: row.json("headers")?,
        auth_type: row.text("auth_type")?,
        auth_value_set: !row.text("auth_value")?.is_empty(),
        tls_ca: row.text("tls_ca")?,
        tls_client_cert: row.text("tls_client_cert")?,
        tls_client_key_set: !row.text("tls_client_key")?.is_empty(),
        enabled: row.flag("enabled")?,
        status: row.text("status")?,
        last_error: row.text("last_error")?,
        last_seen_at: row.opt_text("last_seen_at")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store) -> Result<Vec<Server>> {
    let rows = db
        .all("SELECT * FROM servers ORDER BY created_at ASC", &[])
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<Server>> {
    let row = db
        .get("SELECT * FROM servers WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn by_slug(db: &Store, slug: &str) -> Result<Option<Server>> {
    let row = db
        .get("SELECT * FROM servers WHERE slug = ?", params![slug])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn secrets(db: &Store, id: &str) -> Result<Secrets> {
    let row = db
        .get(
            "SELECT auth_value, tls_client_key, plugin_config FROM servers WHERE id = ?",
            params![id],
        )
        .await?;
    let Some(row) = row else {
        return Ok(Secrets::default());
    };
    Ok(Secrets {
        auth_value: row.text("auth_value")?,
        tls_client_key: row.text("tls_client_key")?,
        plugin_config: row.text("plugin_config")?,
    })
}

/// Guarda uno nuevo. El estado y las fechas los pone la base; las credenciales ya vienen cifradas.
pub async fn create(db: &Store, server: &Server, secrets: &Secrets) -> Result<Server> {
    let at = now();
    let plugin_config = match secrets.plugin_config.as_str() {
        "" => "{}",
        config => config,
    };
    db.run(
        "INSERT INTO servers (id, name, slug, description, transport, url, command, args, env, headers, auth_type,
           auth_value, tls_ca, tls_client_cert, tls_client_key, plugin_config, enabled, status, last_error,
           last_seen_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,'unknown','',NULL,?,?)",
        params![
            &server.id,
            &server.name,
            &server.slug,
            &server.description,
            &server.transport,
            &server.url,
            &server.command,
            serde_json::to_string(&server.args)?,
            serde_json::to_string(&server.env)?,
            serde_json::to_string(&server.headers)?,
            &server.auth_type,
            &secrets.auth_value,
            &server.tls_ca,
            &server.tls_client_cert,
            &secrets.tls_client_key,
            plugin_config,
            i64::from(server.enabled),
            &at,
            &at,
        ],
    )
    .await?;
    by_id(db, &server.id)
        .await?
        .context("the server was not stored")
}

pub async fn set_status(db: &Store, id: &str, status: &str, error: &str) -> Result<()> {
    let at = now();
    let seen = (status == "online").then_some(&at);
    db.run(
        "UPDATE servers SET status = ?, last_error = ?, last_seen_at = ?, updated_at = ? WHERE id = ?",
        params![status, error, seen, &at, id],
    )
    .await?;
    Ok(())
}

/// Borra el servidor con todo lo suyo: su catálogo, las definiciones aprobadas y sus credenciales de OAuth.
pub async fn delete(db: &Store, id: &str) -> Result<()> {
    let changes = [
        "DELETE FROM tools WHERE server_id = ?",
        "DELETE FROM resources WHERE server_id = ?",
        "DELETE FROM prompts WHERE server_id = ?",
        "DELETE FROM tool_fingerprints WHERE server_id = ?",
        "DELETE FROM server_oauth WHERE server_id = ?",
        "DELETE FROM server_oauth_pending WHERE server_id = ?",
        "DELETE FROM servers WHERE id = ?",
    ];
    db.batch(&changes.map(|sql| Change::new(sql, params![id])))
        .await?;
    Ok(())
}
