//! Prompts escritos en Kravn. Espejo de `LocalPromptsRepo`.

use super::{now, Row, Store};
use crate::crypto::{new_id, slugify};
use crate::params;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Argument {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    /// Lo que mande otra versión y no esté acá.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPrompt {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub template: String,
    pub arguments: Vec<Argument>,
    /// `user` o `assistant`.
    pub role: String,
    pub enabled: bool,
    /// Sube uno con cada cambio.
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// Lo que se puede cambiar. En un alta vienen todos.
#[derive(Debug, Default, Deserialize)]
pub struct Fields {
    pub name: Option<String>,
    pub description: Option<String>,
    pub template: Option<String>,
    pub arguments: Option<Vec<Argument>>,
    pub role: Option<String>,
    pub enabled: Option<bool>,
}

fn from_row(row: &Row) -> Result<LocalPrompt> {
    Ok(LocalPrompt {
        id: row.text("id")?,
        name: row.text("name")?,
        slug: row.text("slug")?,
        description: row.text("description")?,
        template: row.text("template")?,
        arguments: row.json("arguments")?,
        role: row.text("role")?,
        enabled: row.flag("enabled")?,
        version: row.int("version")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store) -> Result<Vec<LocalPrompt>> {
    let rows = db
        .all("SELECT * FROM local_prompts ORDER BY name ASC", &[])
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<LocalPrompt>> {
    let row = db
        .get("SELECT * FROM local_prompts WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn by_name(db: &Store, name: &str) -> Result<Option<LocalPrompt>> {
    let row = db
        .get("SELECT * FROM local_prompts WHERE name = ?", params![name])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn create(db: &Store, new: Fields) -> Result<LocalPrompt> {
    let (id, at) = (new_id(), now());
    let name = new.name.unwrap_or_default();
    db.run(
        "INSERT INTO local_prompts (id, name, slug, description, template, arguments, role, enabled, version,
           created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,1,?,?)",
        params![
            &id,
            &name,
            slugify(&name),
            new.description.unwrap_or_default(),
            new.template.unwrap_or_default(),
            serde_json::to_string(&new.arguments.unwrap_or_default())?,
            new.role.unwrap_or_else(|| "user".into()),
            i64::from(new.enabled.unwrap_or(true)),
            &at,
            &at
        ],
    )
    .await?;
    by_id(db, &id).await?.context("the prompt was not stored")
}

pub async fn update(db: &Store, id: &str, new: Fields) -> Result<()> {
    let arguments = new.arguments.map(|a| serde_json::to_string(&a));
    let slug = new.name.as_deref().map(slugify);
    let arguments = arguments.transpose()?;
    let changed = [&new.name, &new.description, &new.template, &new.role];
    if changed.iter().all(|v| v.is_none()) && arguments.is_none() && new.enabled.is_none() {
        return Ok(());
    }
    db.run(
        "UPDATE local_prompts SET name = COALESCE(?, name), slug = COALESCE(?, slug),
           description = COALESCE(?, description), template = COALESCE(?, template),
           arguments = COALESCE(?, arguments), role = COALESCE(?, role), enabled = COALESCE(?, enabled),
           version = version + 1, updated_at = ?
         WHERE id = ?",
        params![
            new.name,
            slug,
            new.description,
            new.template,
            arguments,
            new.role,
            new.enabled.map(i64::from),
            now(),
            id
        ],
    )
    .await?;
    Ok(())
}

pub async fn delete(db: &Store, id: &str) -> Result<()> {
    db.run("DELETE FROM local_prompts WHERE id = ?", params![id])
        .await?;
    Ok(())
}
