//! Los plugins instalados y su configuración. Espejo de `PluginsRepo`.

use super::{now, Change, Row, Store};
use crate::params;
use crate::plugins::sdk::{Config, Manifest};
use anyhow::Result;

#[derive(Debug, Clone)]
pub struct Plugin {
    pub manifest: Manifest,
    /// `native`, `example:…`, `import` o el archivo del que salió.
    pub source: String,
    /// El módulo, si no es uno incluido.
    pub code: String,
    /// Con los campos secretos cifrados.
    pub config: Config,
    pub enabled: bool,
    pub error: String,
    pub installed_at: String,
    pub updated_at: String,
}

fn from_row(row: &Row) -> Result<Plugin> {
    let mut manifest: Manifest = serde_json::from_str(&row.text("manifest")?)?;
    // La fila manda sobre el manifiesto: es con lo que se la encuentra.
    manifest.id = row.text("id")?;
    manifest.kind = row.text("type")?;
    Ok(Plugin {
        manifest,
        source: row.text("source")?,
        code: row.text("code")?,
        config: row.json("config")?,
        enabled: row.flag("enabled")?,
        error: row.text("error")?,
        installed_at: row.text("installed_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn list(db: &Store) -> Result<Vec<Plugin>> {
    let rows = db
        .all("SELECT * FROM plugins ORDER BY name ASC", &[])
        .await?;
    // Una fila que no se entiende no puede dejar al gateway sin los demás plugins.
    let read = |row: &Row| {
        from_row(row)
            .inspect_err(|error| {
                tracing::error!(plugin = row.text("id").unwrap_or_default(), error = %format!("{error:#}"), "unreadable plugin row");
            })
            .ok()
    };
    Ok(rows.iter().filter_map(read).collect())
}

/// Instala un plugin, o actualiza su código y su manifiesto sin tocar si está prendido ni su configuración.
/// Con `enabled`, así queda al instalarlo.
pub async fn install(
    db: &Store,
    manifest: &Manifest,
    source: &str,
    code: &str,
    enabled: bool,
) -> Result<()> {
    let at = now();
    db.run(
        "INSERT INTO plugins (id, type, name, version, description, author, priority, source, code, manifest, config,
           enabled, error, installed_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,'{}',?,'',?,?)
         ON CONFLICT (id) DO UPDATE SET type = excluded.type, name = excluded.name, version = excluded.version,
           description = excluded.description, author = excluded.author, priority = excluded.priority,
           source = excluded.source, code = excluded.code, manifest = excluded.manifest, error = '',
           updated_at = excluded.updated_at",
        params![
            &manifest.id,
            &manifest.kind,
            &manifest.name,
            &manifest.version,
            &manifest.description,
            &manifest.author,
            manifest.priority,
            source,
            code,
            serde_json::to_string(manifest)?,
            i64::from(enabled),
            &at,
            &at
        ],
    )
    .await?;
    Ok(())
}

pub async fn enable(db: &Store, id: &str, enabled: bool) -> Result<()> {
    let changes = vec![("enabled", i64::from(enabled).into())];
    db.update("plugins", id, changes).await
}

pub async fn configure(db: &Store, id: &str, config: &Config) -> Result<()> {
    let changes = vec![("config", serde_json::to_string(config)?.into())];
    db.update("plugins", id, changes).await
}

pub async fn set_error(db: &Store, id: &str, error: &str) -> Result<()> {
    db.update("plugins", id, vec![("error", error.into())])
        .await
}

/// Borra el plugin y lo saca de todas las cadenas.
pub async fn delete(db: &Store, id: &str) -> Result<()> {
    let changes = [
        "DELETE FROM pipeline_steps WHERE plugin_id = ?",
        "DELETE FROM plugins WHERE id = ?",
    ];
    db.batch(&changes.map(|sql| Change::new(sql, params![id])))
        .await?;
    Ok(())
}
