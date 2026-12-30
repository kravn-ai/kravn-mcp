//! Los proveedores de modelos. Espejo de `LlmProvidersRepo`.

use super::{now, Param, Row, Store};
use crate::contracts::llm::ProviderType;
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::json;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ProviderType,
    pub base_url: String,
    pub api_key_set: bool,
    /// Cifrada. No sale de acá.
    #[serde(skip)]
    pub api_key: String,
    pub default_model: String,
    pub models: Vec<String>,
    pub enabled: bool,
    pub status: String,
    pub last_error: String,
    pub last_tested_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

pub struct NewProvider {
    pub name: String,
    pub kind: ProviderType,
    pub base_url: String,
    /// Ya cifrada.
    pub api_key: String,
    pub default_model: String,
    pub models: Vec<String>,
    pub enabled: bool,
}

#[derive(Default)]
pub struct Changes {
    pub name: Option<String>,
    pub base_url: Option<String>,
    /// Ya cifrada.
    pub api_key: Option<String>,
    pub default_model: Option<String>,
    pub models: Option<Vec<String>>,
    pub enabled: Option<bool>,
}

fn from_row(row: &Row) -> Result<Provider> {
    let api_key = row.text("api_key")?;
    Ok(Provider {
        id: row.text("id")?,
        name: row.text("name")?,
        kind: serde_json::from_value(row.text("type")?.into())
            .context("unknown LLM provider type")?,
        base_url: row.text("base_url")?,
        api_key_set: !api_key.is_empty(),
        api_key,
        default_model: row.text("default_model")?,
        models: row.json("models")?,
        enabled: row.flag("enabled")?,
        status: row.text("status")?,
        last_error: row.text("last_error")?,
        last_tested_at: row.opt_text("last_tested_at")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store) -> Result<Vec<Provider>> {
    let rows = db
        .all("SELECT * FROM llm_providers ORDER BY created_at ASC", &[])
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<Provider>> {
    let row = db
        .get("SELECT * FROM llm_providers WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn create(db: &Store, new: NewProvider) -> Result<Provider> {
    let (id, at) = (new_id(), now());
    let kind = json!(new.kind);
    db.run(
        "INSERT INTO llm_providers (id, name, type, base_url, api_key, default_model, models, enabled, status, last_error, last_tested_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,'unknown','',NULL,?,?)",
        params![
            &id,
            new.name,
            kind.as_str(),
            new.base_url,
            new.api_key,
            new.default_model,
            json!(new.models).to_string(),
            i64::from(new.enabled),
            &at,
            &at,
        ],
    )
    .await?;
    by_id(db, &id)
        .await?
        .context("the provider just created is gone")
}

pub async fn update(db: &Store, id: &str, changes: Changes) -> Result<()> {
    let texts = [
        ("name", changes.name),
        ("base_url", changes.base_url),
        ("api_key", changes.api_key),
        ("default_model", changes.default_model),
        ("models", changes.models.map(|m| json!(m).to_string())),
    ];
    let mut columns: Vec<_> = texts
        .into_iter()
        .filter_map(|(c, v)| Some((c, Param::Text(v?))))
        .collect();
    if let Some(enabled) = changes.enabled {
        columns.push(("enabled", i64::from(enabled).into()));
    }
    db.update("llm_providers", id, columns).await
}

/// Anota cómo salió la última prueba. `Err` es lo que falló.
pub async fn record_test(db: &Store, id: &str, outcome: Result<(), &str>) -> Result<()> {
    let status = if outcome.is_ok() { "ok" } else { "error" };
    let columns = vec![
        ("status", status.into()),
        ("last_error", outcome.err().unwrap_or_default().into()),
        ("last_tested_at", now().into()),
    ];
    db.update("llm_providers", id, columns).await
}

pub async fn delete(db: &Store, id: &str) -> Result<()> {
    db.run("DELETE FROM llm_providers WHERE id = ?", params![id])
        .await?;
    Ok(())
}
