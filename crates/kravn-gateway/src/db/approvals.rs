//! Llamadas a herramientas que esperan la aprobación de una persona. Espejo de `ToolApprovalsRepo`.

use super::{now, Row, Store};
use crate::params;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    pub tool_name: String,
    pub mcp_endpoint_id: Option<String>,
    pub actor_id: Option<String>,
    pub actor_email: Option<String>,
    /// Los argumentos, sin sus secretos.
    pub args_preview: String,
    /// `pending`, `approved`, `denied` o `expired`.
    pub status: String,
    pub reason: Option<String>,
    pub resolved_by: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

fn from_row(row: &Row) -> Result<Approval> {
    Ok(Approval {
        id: row.text("id")?,
        server_id: row.text("server_id")?,
        server_name: row.text("server_name")?,
        tool_name: row.text("tool_name")?,
        mcp_endpoint_id: row.opt_text("mcp_endpoint_id")?,
        actor_id: row.opt_text("actor_id")?,
        actor_email: row.opt_text("actor_email")?,
        args_preview: row.text("args_preview")?,
        status: row.text("status")?,
        reason: row.opt_text("reason")?,
        resolved_by: row.opt_text("resolved_by")?,
        created_at: row.text("created_at")?,
        resolved_at: row.opt_text("resolved_at")?,
    })
}

pub async fn create(db: &Store, new: &Approval) -> Result<()> {
    db.run(
        "INSERT INTO tool_approvals (id, server_id, server_name, tool_name, mcp_endpoint_id, actor_id, actor_email,
           args_preview, status, reason, resolved_by, created_at, resolved_at)
         VALUES (?,?,?,?,?,?,?,?,'pending',NULL,NULL,?,NULL)",
        params![
            &new.id,
            &new.server_id,
            &new.server_name,
            &new.tool_name,
            new.mcp_endpoint_id.as_ref(),
            new.actor_id.as_ref(),
            new.actor_email.as_ref(),
            &new.args_preview,
            now()
        ],
    )
    .await?;
    Ok(())
}

pub async fn by_id(db: &Store, id: &str) -> Result<Option<Approval>> {
    let row = db
        .get("SELECT * FROM tool_approvals WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn pending(db: &Store) -> Result<Vec<Approval>> {
    let rows = db
        .all(
            "SELECT * FROM tool_approvals WHERE status = 'pending' ORDER BY created_at ASC",
            &[],
        )
        .await?;
    rows.iter().map(from_row).collect()
}

/// Cierra una que sigue pendiente. `false` si otro la cerró antes.
pub async fn resolve(db: &Store, id: &str, status: &str, by: &str, reason: &str) -> Result<bool> {
    let done = db
        .run(
            "UPDATE tool_approvals SET status = ?, resolved_by = ?, reason = ?, resolved_at = ?
             WHERE id = ? AND status = 'pending'",
            params![status, by, reason, now(), id],
        )
        .await?;
    Ok(done > 0)
}
