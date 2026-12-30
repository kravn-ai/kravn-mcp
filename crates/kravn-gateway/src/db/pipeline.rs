//! Qué plugins corren en cada momento, y en qué orden. Espejo de `PipelineRepo`.

use super::{Change, Store};
use crate::params;
use anyhow::Result;

#[derive(Debug, Clone)]
pub struct Step {
    /// `global`, o el endpoint MCP al que se agrega.
    pub scope: String,
    pub hook_point: String,
    pub plugin_id: String,
    pub enabled: bool,
}

/// Todos los pasos, en su orden dentro de cada cadena.
pub async fn list(db: &Store) -> Result<Vec<Step>> {
    let rows = db
        .all(
            "SELECT * FROM pipeline_steps ORDER BY scope ASC, hook_point ASC, position ASC",
            &[],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Step {
                scope: row.text("scope")?,
                hook_point: row.text("hook_point")?,
                plugin_id: row.text("plugin_id")?,
                enabled: row.flag("enabled")?,
            })
        })
        .collect()
}

/// Cambia una cadena entera: nunca se ve a medias, ni se queda sin los pasos que bloquean.
pub async fn replace(
    db: &Store,
    scope: &str,
    hook_point: &str,
    steps: &[(String, bool)],
) -> Result<()> {
    let mut changes = vec![Change::new(
        "DELETE FROM pipeline_steps WHERE scope = ? AND hook_point = ?",
        params![scope, hook_point],
    )];
    for (position, (plugin, enabled)) in (0_i64..).zip(steps) {
        changes.push(Change::new(
            "INSERT INTO pipeline_steps (scope, hook_point, plugin_id, position, enabled) VALUES (?,?,?,?,?)",
            params![scope, hook_point, plugin, position, i64::from(*enabled)],
        ));
    }
    db.batch(&changes).await?;
    Ok(())
}
