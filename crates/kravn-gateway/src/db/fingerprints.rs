//! La definición aprobada de cada herramienta. Espejo de `ToolFingerprintsRepo`.

use super::catalog::stable_id;
use super::{now, Row, Store};
use crate::crypto::short_hash;
use crate::params;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fingerprint {
    pub id: String,
    pub server_id: String,
    /// El del catálogo. Falta solo hasta que `identify` lo completa.
    pub tool_id: Option<String>,
    pub tool_name: String,
    pub approved_hash: String,
    pub approved_desc: String,
    /// En JSON. Falta en lo que se guardó antes de que existiera, hasta la sincronización siguiente.
    pub approved_schema: Option<String>,
    pub approved_at: String,
    pub approved_by: String,
    /// La definición nueva, mientras nadie la revise.
    pub pending_hash: Option<String>,
    pub pending_desc: Option<String>,
    pub pending_schema: Option<String>,
    /// Si el servidor le cambió el nombre. `tool_name` es el que se aprobó.
    pub pending_name: Option<String>,
    /// `approved` o `changed`.
    pub status: String,
    pub first_seen_at: String,
    pub updated_at: String,
}

/// La definición de una herramienta en este momento.
pub struct Definition<'a> {
    pub tool: &'a str,
    pub hash: &'a str,
    pub description: &'a str,
    pub schema: &'a str,
}

/// El nombre de una herramienta, como entra en su columna.
pub fn short_name(name: &str) -> String {
    name.chars().take(191).collect()
}

fn from_row(row: &Row) -> Result<Fingerprint> {
    Ok(Fingerprint {
        id: row.text("id")?,
        server_id: row.text("server_id")?,
        tool_id: row.opt_text("tool_id")?,
        tool_name: row.text("tool_name")?,
        approved_hash: row.text("approved_hash")?,
        approved_desc: row.text("approved_desc")?,
        approved_schema: row.opt_text("approved_schema")?,
        approved_at: row.text("approved_at")?,
        approved_by: row.text("approved_by")?,
        pending_hash: row.opt_text("pending_hash")?,
        pending_desc: row.opt_text("pending_desc")?,
        pending_schema: row.opt_text("pending_schema")?,
        pending_name: row.opt_text("pending_name")?,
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

/// Completa el identificador de las filas que se guardaron por nombre. Si dos nombres dan el mismo, vale la que
/// se vio primero: la otra pudo aprobarse sola justo por el cambio de nombre.
pub async fn identify(db: &Store) -> Result<()> {
    let sql = "SELECT * FROM tool_fingerprints WHERE tool_id IS NULL ORDER BY first_seen_at, id";
    for row in db.all(sql, &[]).await? {
        let old = from_row(&row)?;
        let tool_id = stable_id("tl", &old.server_id, &old.tool_name);
        let taken = "SELECT id FROM tool_fingerprints WHERE tool_id = ? AND id <> ?";
        let taken = db.get(taken, params![&tool_id, &old.id]).await?;
        let change = match taken {
            Some(_) => (
                "DELETE FROM tool_fingerprints WHERE id = ?",
                params![&old.id],
            ),
            None => (
                "UPDATE tool_fingerprints SET tool_id = ? WHERE id = ?",
                params![&tool_id, &old.id],
            ),
        };
        db.run(change.0, change.1).await?;
    }
    Ok(())
}

/// La primera vez que se ve una herramienta, su definición queda aprobada.
pub async fn first_seen(
    db: &Store,
    tool_id: &str,
    server_id: &str,
    now_is: &Definition<'_>,
) -> Result<()> {
    let at = now();
    let id = format!("fp_{}", short_hash(tool_id, 40));
    db.run(
        "INSERT INTO tool_fingerprints (id, server_id, tool_id, tool_name, approved_hash, approved_desc,
           approved_schema, approved_at, approved_by, pending_hash, pending_desc, status, first_seen_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,'auto (first seen)',NULL,NULL,'approved',?,?)
         ON CONFLICT (id) DO NOTHING",
        params![
            id,
            server_id,
            tool_id,
            now_is.tool,
            now_is.hash,
            now_is.description,
            now_is.schema,
            &at,
            &at,
            &at
        ],
    )
    .await?;
    Ok(())
}

/// Lo aprobado ya era esto, pero se había guardado solo una parte.
pub async fn complete(db: &Store, id: &str, now_is: &Definition<'_>) -> Result<()> {
    db.run(
        "UPDATE tool_fingerprints SET approved_desc = ?, approved_schema = ? WHERE id = ? AND approved_hash = ?",
        params![now_is.description, now_is.schema, id, now_is.hash],
    )
    .await?;
    Ok(())
}

pub async fn mark_changed(db: &Store, before: &Fingerprint, now_is: &Definition<'_>) -> Result<()> {
    let renamed = Some(now_is.tool).filter(|name| *name != before.tool_name);
    db.run(
        "UPDATE tool_fingerprints SET pending_hash = ?, pending_desc = ?, pending_schema = ?, pending_name = ?,
           status = 'changed', updated_at = ?
         WHERE id = ?",
        params![
            now_is.hash,
            now_is.description,
            now_is.schema,
            renamed,
            now(),
            &before.id
        ],
    )
    .await?;
    Ok(())
}

/// La herramienta volvió a su definición aprobada antes de que alguien la revisara.
pub async fn reverted(db: &Store, id: &str) -> Result<()> {
    db.run(
        "UPDATE tool_fingerprints SET pending_hash = NULL, pending_desc = NULL, pending_schema = NULL, pending_name = NULL,
           status = 'approved', updated_at = ?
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
               approved_schema = pending_schema, approved_at = ?, approved_by = ?, pending_hash = NULL,
               pending_desc = NULL, pending_schema = NULL, pending_name = NULL, status = 'approved', updated_at = ?
             WHERE id = ? AND status = 'changed' AND pending_hash = ?",
            params![&at, by, &at, id, hash],
        )
        .await?;
    Ok(done > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;

    /// Como la guardaba el TS: el identificador salía del nombre.
    async fn old(db: &Store, name: &str, hash: &str, pending: Option<&str>, seen: &str) {
        db.run(
            "INSERT INTO tool_fingerprints (id, server_id, tool_name, approved_hash, approved_desc, approved_at,
               approved_by, pending_hash, pending_desc, status, first_seen_at, updated_at)
             VALUES (?,'s1',?,?,'Lee',?,'ana@b.co',?,?,?,?,?)",
            params![
                format!("fp_{name}"),
                name,
                hash,
                seen,
                pending,
                pending,
                pending.map_or("approved", |_| "changed"),
                seen,
                seen
            ],
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn what_was_approved_before_stays_approved() {
        for db in stores().await {
            old(&db, "read-file", "envenenada", None, "2026-02").await;
            old(&db, "read_file", "buena", None, "2026-01").await;
            old(&db, "borrar", "vieja", Some("nueva"), "2026-01").await;
            // La segunda vez, y las que hagan falta, no cambia nada.
            for _ in 0..2 {
                identify(&db).await.unwrap();
                let mut all = of_server(&db, "s1").await.unwrap();
                all.sort_by(|a, b| a.tool_name.cmp(&b.tool_name));
                let all: Vec<_> = all
                    .iter()
                    .map(|f| {
                        let tool = f.tool_id.as_deref().unwrap();
                        let pending = f.pending_hash.as_deref();
                        (&*f.id, tool, &*f.approved_hash, pending, &*f.status)
                    })
                    .collect();
                let expected = [
                    (
                        "fp_borrar",
                        "tl_s1_borrar",
                        "vieja",
                        Some("nueva"),
                        "changed",
                    ),
                    ("fp_read_file", "tl_s1_read-file", "buena", None, "approved"),
                ];
                assert_eq!(all, expected);
            }
            let now_is = Definition {
                tool: "read-file",
                hash: "otra",
                description: "Lee",
                schema: "{}",
            };
            first_seen(&db, "tl_s1_read-file-2", "s1", &now_is)
                .await
                .unwrap();
            assert_eq!(of_server(&db, "s1").await.unwrap().len(), 3);
        }
    }
}
