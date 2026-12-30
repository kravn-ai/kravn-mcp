//! Lo que cada persona quiere que el asistente recuerde en todos sus chats. Espejo de esa parte de `ChatRepo`.

use super::{now, Row, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    pub id: String,
    pub content: String,
    pub created_at: String,
    pub updated_at: String,
}

fn from_row(row: &Row) -> Result<Memory> {
    Ok(Memory {
        id: row.text("id")?,
        content: row.text("content")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store, user_id: &str) -> Result<Vec<Memory>> {
    let rows = db
        .all(
            "SELECT * FROM chat_memory WHERE user_id = ? ORDER BY created_at ASC, id ASC",
            params![user_id],
        )
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, user_id: &str, id: &str) -> Result<Option<Memory>> {
    let row = db
        .get(
            "SELECT * FROM chat_memory WHERE id = ? AND user_id = ?",
            params![id, user_id],
        )
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn create(db: &Store, user_id: &str, content: &str) -> Result<Memory> {
    let (id, at) = (new_id(), now());
    db.run(
        "INSERT INTO chat_memory (id, user_id, content, created_at, updated_at) VALUES (?,?,?,?,?)",
        params![&id, user_id, content, &at, &at],
    )
    .await?;
    Ok(Memory {
        id,
        content: content.into(),
        created_at: at.clone(),
        updated_at: at,
    })
}

pub async fn update(db: &Store, user_id: &str, id: &str, content: &str) -> Result<()> {
    db.run(
        "UPDATE chat_memory SET content = ?, updated_at = ? WHERE id = ? AND user_id = ?",
        params![content, now(), id, user_id],
    )
    .await?;
    Ok(())
}

pub async fn delete(db: &Store, user_id: &str, id: &str) -> Result<()> {
    db.run(
        "DELETE FROM chat_memory WHERE id = ? AND user_id = ?",
        params![id, user_id],
    )
    .await?;
    Ok(())
}
