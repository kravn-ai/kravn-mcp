//! Servidores MCP conectados. Espejo de `ServersRepo`.

use super::{now, Change, Row, Store};
use crate::params;
use crate::plugins::names::holds_secret;
use anyhow::{bail, Context, Result};
use serde::{Serialize, Serializer};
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
    #[serde(serialize_with = "without_secrets")]
    pub env: Map<String, Value>,
    #[serde(serialize_with = "without_secrets")]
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

/// Lo que se ve en lugar de un valor que parece un secreto. Quien edita lo puede devolver así: ver `restore`.
pub const HIDDEN: &str = "[hidden]";

fn without_secrets<S: Serializer>(values: &Map<String, Value>, out: S) -> Result<S::Ok, S::Error> {
    out.collect_map(values.iter().map(|(name, value)| {
        let value = match value {
            Value::String(text) if holds_secret(name, text) => HIDDEN.into(),
            value => value.clone(),
        };
        (name, value)
    }))
}

pub fn has_secrets(values: &Map<String, Value>) -> bool {
    values
        .iter()
        .any(|(name, value)| holds_secret(name, value.as_str().unwrap_or_default()))
}

/// Pone los valores guardados donde vino `HIDDEN`. Dice también si hubo alguno.
pub fn restore(new: &mut Map<String, Value>, stored: &Map<String, Value>) -> Result<bool> {
    let mut any = false;
    for (name, value) in new.iter_mut().filter(|(_, value)| *value == HIDDEN) {
        let Some(own) = stored.get(name) else {
            bail!("The value of '{name}' is hidden and was not saved under that name. Enter it again.");
        };
        value.clone_from(own);
        any = true;
    }
    Ok(any)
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

/// Los nombres que tuvo antes.
pub async fn former_names(db: &Store, id: &str) -> Result<Vec<String>> {
    let sql = "SELECT former_names FROM servers WHERE id = ?";
    let row = db.get(sql, params![id]).await?;
    row.map_or_else(|| Ok(Vec::new()), |row| row.json("former_names"))
}

/// Le cambia el nombre, y anota el que tenía: las reglas de aprobación escritas con él siguen valiendo.
pub async fn rename(db: &Store, id: &str, name: &str, slug: &str) -> Result<()> {
    let Some(before) = by_id(db, id).await? else {
        return Ok(());
    };
    let mut former = former_names(db, id).await?;
    for old in [before.name, before.slug] {
        if old != name && old != slug && !former.contains(&old) {
            former.push(old);
        }
    }
    let changes = vec![
        ("name", name.into()),
        ("slug", slug.into()),
        ("former_names", serde_json::to_string(&former)?.into()),
    ];
    db.update("servers", id, changes).await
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
