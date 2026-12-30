//! Herramientas de los servidores conectados. Espejo de la parte de tools de `RegistryRepo`; por ahora, lo
//! que muestra el acceso por equipo.

use super::Store;
use anyhow::Result;
use serde::Serialize;

/// Una herramienta, sin su esquema.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolName {
    pub id: String,
    pub name: String,
    pub server_id: String,
}

pub async fn names(db: &Store) -> Result<Vec<ToolName>> {
    let rows = db
        .all(
            "SELECT id, name, server_id FROM tools ORDER BY name ASC",
            &[],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(ToolName {
                id: row.text("id")?,
                name: row.text("name")?,
                server_id: row.text("server_id")?,
            })
        })
        .collect()
}
