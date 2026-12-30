//! Cuánto se usa por día: llamadas y tokens. Espejo de `UsageRepo`.

use super::{now, Row, Store};
use crate::params;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub period_key: String,
    /// `global`, `user`, `endpoint` o `model`.
    pub scope_type: String,
    pub scope_id: String,
    pub calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub updated_at: String,
}

fn from_row(row: &Row) -> Result<Usage> {
    Ok(Usage {
        period_key: row.text("period_key")?,
        scope_type: row.text("scope_type")?,
        scope_id: row.text("scope_id")?,
        calls: row.int("calls")?,
        input_tokens: row.int("input_tokens")?,
        output_tokens: row.int("output_tokens")?,
        updated_at: row.text("updated_at")?,
    })
}

/// Suma a la cuenta de un día.
pub async fn add(
    db: &Store,
    day: &str,
    scope: (&str, &str),
    calls: i64,
    tokens: (i64, i64),
) -> Result<()> {
    db.run(
        "INSERT INTO usage_counters (period_key, scope_type, scope_id, calls, input_tokens, output_tokens, updated_at)
         VALUES (?,?,?,?,?,?,?)
         ON CONFLICT (period_key, scope_type, scope_id) DO UPDATE SET
           calls = usage_counters.calls + excluded.calls,
           input_tokens = usage_counters.input_tokens + excluded.input_tokens,
           output_tokens = usage_counters.output_tokens + excluded.output_tokens,
           updated_at = excluded.updated_at",
        params![day, scope.0, scope.1, calls, tokens.0, tokens.1, now()],
    )
    .await?;
    Ok(())
}

pub async fn total(db: &Store, day: &str) -> Result<Usage> {
    let row = db
        .get(
            "SELECT * FROM usage_counters WHERE period_key = ? AND scope_type = 'global' AND scope_id = ''",
            params![day],
        )
        .await?;
    row.as_ref().map_or_else(|| Ok(Usage::default()), from_row)
}

pub async fn list(db: &Store, day: &str) -> Result<Vec<Usage>> {
    let rows = db
        .all(
            "SELECT * FROM usage_counters WHERE period_key = ? ORDER BY scope_type ASC, output_tokens DESC",
            params![day],
        )
        .await?;
    rows.iter().map(from_row).collect()
}
