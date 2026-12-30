//! Las plantillas que cada persona se guarda. Espejo de esa parte de `ChatRepo`.

use super::{now, Param, Row, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPrompt {
    pub id: String,
    pub name: String,
    pub content: String,
    pub created_at: String,
    pub updated_at: String,
}

fn from_row(row: &Row) -> Result<UserPrompt> {
    Ok(UserPrompt {
        id: row.text("id")?,
        name: row.text("name")?,
        content: row.text("content")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store, user_id: &str) -> Result<Vec<UserPrompt>> {
    let rows = db
        .all(
            "SELECT * FROM chat_user_prompts WHERE user_id = ? ORDER BY name ASC, id ASC",
            params![user_id],
        )
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, user_id: &str, id: &str) -> Result<Option<UserPrompt>> {
    let row = db
        .get(
            "SELECT * FROM chat_user_prompts WHERE id = ? AND user_id = ?",
            params![id, user_id],
        )
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn create(db: &Store, user_id: &str, name: &str, content: &str) -> Result<UserPrompt> {
    let (id, at) = (new_id(), now());
    db.run(
        "INSERT INTO chat_user_prompts (id, user_id, name, content, created_at, updated_at) VALUES (?,?,?,?,?,?)",
        params![&id, user_id, name, content, &at, &at],
    )
    .await?;
    Ok(UserPrompt {
        id,
        name: name.into(),
        content: content.into(),
        created_at: at.clone(),
        updated_at: at,
    })
}

pub async fn update(
    db: &Store,
    user_id: &str,
    id: &str,
    name: Option<String>,
    content: Option<String>,
) -> Result<()> {
    let mut columns: Vec<_> = [("name", name), ("content", content)]
        .into_iter()
        .filter_map(|(c, v)| Some((c, Param::Text(v?))))
        .collect();
    if columns.is_empty() {
        return Ok(());
    }
    columns.push(("updated_at", now().into()));
    let whose = params![id, user_id];
    db.update_where(
        "chat_user_prompts",
        columns,
        "id = ? AND user_id = ?",
        whose,
    )
    .await?;
    Ok(())
}

pub async fn delete(db: &Store, user_id: &str, id: &str) -> Result<()> {
    db.run(
        "DELETE FROM chat_user_prompts WHERE id = ? AND user_id = ?",
        params![id, user_id],
    )
    .await?;
    Ok(())
}
