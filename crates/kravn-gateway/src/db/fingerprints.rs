//! La definición aprobada de cada herramienta. Espejo de `ToolFingerprintsRepo`.

use super::{now, Row, Store};
use crate::params;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fingerprint {
    pub id: String,
    pub server_id: String,
    pub tool_name: String,
    pub approved_hash: String,
    pub approved_desc: String,
    pub approved_at: String,
    pub approved_by: String,
    /// La definición nueva, mientras nadie la revise.
    pub pending_hash: Option<String>,
    pub pending_desc: Option<String>,
    /// `approved` o `changed`.
    pub status: String,
    pub first_seen_at: String,
    pub updated_at: String,
}

fn from_row(row: &Row) -> Result<Fingerprint> {
    Ok(Fingerprint {
        id: row.text("id")?,
        server_id: row.text("server_id")?,
        tool_name: row.text("tool_name")?,
        approved_hash: row.text("approved_hash")?,
        approved_desc: row.text("approved_desc")?,
        approved_at: row.text("approved_at")?,
        approved_by: row.text("approved_by")?,
        pending_hash: row.opt_text("pending_hash")?,
        pending_desc: row.opt_text("pending_desc")?,
        status: row.text("status")?,
        first_seen_at: row.text("first_seen_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn of_server(db: &Store, server_id: &str) -> Result<Vec<Fingerprint>> {
    let rows = db
        .all(
            "SELECT * FROM tool_fingerprints WHERE server_id = ?",
            params![server_id],
        )
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<Fingerprint>> {
    let row = db
        .get("SELECT * FROM tool_fingerprints WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn changed(db: &Store) -> Result<Vec<Fingerprint>> {
    let rows = db
        .all(
            "SELECT * FROM tool_fingerprints WHERE status = 'changed' ORDER BY updated_at DESC",
            &[],
        )
        .await?;
    rows.iter().map(from_row).collect()
}

/// La primera vez que se ve una herramienta, su definición queda aprobada.
pub async fn first_seen(
    db: &Store,
    id: &str,
    server_id: &str,
    tool: &str,
    hash: &str,
    description: &str,
) -> Result<()> {
    let at = now();
    db.run(
        "INSERT INTO tool_fingerprints (id, server_id, tool_name, approved_hash, approved_desc, approved_at,
           approved_by, pending_hash, pending_desc, status, first_seen_at, updated_at)
         VALUES (?,?,?,?,?,?,'auto (first seen)',NULL,NULL,'approved',?,?)
         ON CONFLICT (id) DO NOTHING",
        params![id, server_id, tool, hash, description, &at, &at, &at],
    )
    .await?;
    Ok(())
}

pub async fn mark_changed(db: &Store, id: &str, hash: &str, description: &str) -> Result<()> {
    db.run(
        "UPDATE tool_fingerprints SET pending_hash = ?, pending_desc = ?, status = 'changed', updated_at = ?
         WHERE id = ?",
        params![hash, description, now(), id],
    )
    .await?;
    Ok(())
}

/// La herramienta volvió a su definición aprobada antes de que alguien la revisara.
pub async fn reverted(db: &Store, id: &str) -> Result<()> {
    db.run(
        "UPDATE tool_fingerprints SET pending_hash = NULL, pending_desc = NULL, status = 'approved', updated_at = ?
         WHERE id = ?",
        params![now(), id],
    )
    .await?;
    Ok(())
}

/// Aprueba esa definición, y no otra: si cambió desde que la leyó quien aprueba, devuelve `false`.
pub async fn approve(db: &Store, id: &str, hash: &str, by: &str) -> Result<bool> {
    let at = now();
    let done = db
        .run(
            "UPDATE tool_fingerprints SET approved_hash = pending_hash, approved_desc = COALESCE(pending_desc, ''),
               approved_at = ?, approved_by = ?, pending_hash = NULL, pending_desc = NULL, status = 'approved',
               updated_at = ?
             WHERE id = ? AND status = 'changed' AND pending_hash = ?",
            params![&at, by, &at, id, hash],
        )
        .await?;
    Ok(done > 0)
}
