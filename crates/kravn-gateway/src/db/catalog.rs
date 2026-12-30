//! Herramientas, recursos y prompts de los servidores conectados. Espejo de `RegistryRepo`.

use super::{now, Change, Row, Store};
use crate::crypto::{short_hash, slugify};
use crate::params;
use anyhow::Result;
use serde::Serialize;
use serde_json::{Map, Value};

/// El largo de la columna de identificadores.
const MAX_ID: usize = 64;

/// Un identificador que siempre da lo mismo para el mismo servidor y la misma clave: los endpoints guardan
/// estos identificadores, y tienen que seguir valiendo después de cada sincronización.
pub fn stable_id(prefix: &str, server_id: &str, key: &str) -> String {
    let slug = slugify(key);
    let readable = format!("{prefix}_{server_id}_{slug}");
    if readable.len() <= MAX_ID {
        return readable;
    }
    let hash = short_hash(&format!("{server_id}\0{key}"), 12);
    let used = prefix.len() + server_id.len() + hash.len() + 3;
    let head: String = slug.chars().take(MAX_ID.saturating_sub(used)).collect();
    format!("{prefix}_{server_id}_{head}_{hash}")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub id: String,
    pub server_id: String,
    pub name: String,
    pub description: String,
    pub input_schema: Map<String, Value>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    pub id: String,
    pub server_id: String,
    pub uri: String,
    pub name: String,
    pub description: String,
    pub mime_type: String,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    pub id: String,
    pub server_id: String,
    pub name: String,
    pub description: String,
    pub arguments: Vec<Value>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn tool(row: &Row) -> Result<Tool> {
    Ok(Tool {
        id: row.text("id")?,
        server_id: row.text("server_id")?,
        name: row.text("name")?,
        description: row.text("description")?,
        input_schema: row.json("input_schema")?,
        enabled: row.flag("enabled")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

fn resource(row: &Row) -> Result<Resource> {
    Ok(Resource {
        id: row.text("id")?,
        server_id: row.text("server_id")?,
        uri: row.text("uri")?,
        name: row.text("name")?,
        description: row.text("description")?,
        mime_type: row.text("mime_type")?,
        enabled: row.flag("enabled")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

fn prompt(row: &Row) -> Result<Prompt> {
    Ok(Prompt {
        id: row.text("id")?,
        server_id: row.text("server_id")?,
        name: row.text("name")?,
        description: row.text("description")?,
        arguments: row.json("arguments")?,
        enabled: row.flag("enabled")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn tools(db: &Store) -> Result<Vec<Tool>> {
    let rows = db.all("SELECT * FROM tools ORDER BY name ASC", &[]).await?;
    rows.iter().map(tool).collect()
}

pub async fn resources(db: &Store) -> Result<Vec<Resource>> {
    let rows = db
        .all("SELECT * FROM resources ORDER BY uri ASC", &[])
        .await?;
    rows.iter().map(resource).collect()
}

pub async fn prompts(db: &Store) -> Result<Vec<Prompt>> {
    let rows = db
        .all("SELECT * FROM prompts ORDER BY name ASC", &[])
        .await?;
    rows.iter().map(prompt).collect()
}

pub async fn tool_by_id(db: &Store, id: &str) -> Result<Option<Tool>> {
    let row = db
        .get("SELECT * FROM tools WHERE id = ?", params![id])
        .await?;
    row.as_ref().map(tool).transpose()
}

pub async fn enable_tool(db: &Store, id: &str, enabled: bool) -> Result<()> {
    let changes = vec![("enabled", i64::from(enabled).into())];
    db.update("tools", id, changes).await
}

/// Una herramienta, sin su esquema.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolName {
    pub id: String,
    pub name: String,
    pub server_id: String,
}

pub async fn tool_names(db: &Store) -> Result<Vec<ToolName>> {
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

/// Lo que publica un servidor, listo para guardar: sin repetidos y con cada valor dentro de su límite.
#[derive(Debug, Default)]
pub struct Catalog {
    pub tools: Vec<NewTool>,
    pub resources: Vec<NewResource>,
    pub prompts: Vec<NewPrompt>,
}

#[derive(Debug)]
pub struct NewTool {
    pub id: String,
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug)]
pub struct NewResource {
    pub id: String,
    pub uri: String,
    pub name: String,
    pub description: String,
    pub mime_type: String,
}

#[derive(Debug)]
pub struct NewPrompt {
    pub id: String,
    pub name: String,
    pub description: String,
    pub arguments: Value,
}

/// Cambia el catálogo de un servidor por el nuevo, todo junto: nadie llega a ver uno a medias. Lo que sigue
/// estando conserva si estaba apagado.
pub async fn replace(db: &Store, server_id: &str, catalog: &Catalog) -> Result<()> {
    let at = now();
    let mut changes = Vec::new();
    for tool in &catalog.tools {
        changes.push(Change::new(
            "INSERT INTO tools (id, server_id, name, description, input_schema, enabled, created_at, updated_at)
             VALUES (?,?,?,?,?,1,?,?)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, description = excluded.description,
               input_schema = excluded.input_schema, updated_at = excluded.updated_at",
            params![
                &tool.id,
                server_id,
                &tool.name,
                &tool.description,
                tool.input_schema.to_string(),
                &at,
                &at
            ],
        ));
    }
    for resource in &catalog.resources {
        changes.push(Change::new(
            "INSERT INTO resources (id, server_id, uri, name, description, mime_type, enabled, created_at, updated_at)
             VALUES (?,?,?,?,?,?,1,?,?)
             ON CONFLICT (id) DO UPDATE SET uri = excluded.uri, name = excluded.name,
               description = excluded.description, mime_type = excluded.mime_type, updated_at = excluded.updated_at",
            params![
                &resource.id,
                server_id,
                &resource.uri,
                &resource.name,
                &resource.description,
                &resource.mime_type,
                &at,
                &at
            ],
        ));
    }
    for prompt in &catalog.prompts {
        changes.push(Change::new(
            "INSERT INTO prompts (id, server_id, name, description, arguments, enabled, created_at, updated_at)
             VALUES (?,?,?,?,?,1,?,?)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, description = excluded.description,
               arguments = excluded.arguments, updated_at = excluded.updated_at",
            params![
                &prompt.id,
                server_id,
                &prompt.name,
                &prompt.description,
                prompt.arguments.to_string(),
                &at,
                &at
            ],
        ));
    }
    // Lo que no se acaba de escribir ya no está en el servidor.
    changes.extend(
        [
            "DELETE FROM tools WHERE server_id = ? AND updated_at <> ?",
            "DELETE FROM resources WHERE server_id = ? AND updated_at <> ?",
            "DELETE FROM prompts WHERE server_id = ? AND updated_at <> ?",
        ]
        .map(|sql| Change::new(sql, params![server_id, &at])),
    );
    db.batch(&changes).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use serde_json::json;

    fn with_tools(names: &[&str]) -> Catalog {
        let tools = names.iter().map(|name| NewTool {
            id: format!("tl_{name}"),
            name: name.to_string(),
            description: String::new(),
            input_schema: json!({ "type": "object" }),
        });
        Catalog {
            tools: tools.collect(),
            ..Catalog::default()
        }
    }

    #[tokio::test]
    async fn a_new_catalog_replaces_the_old_one_and_keeps_what_was_turned_off() {
        for db in stores().await {
            replace(&db, "s", &with_tools(&["a", "b"])).await.unwrap();
            replace(&db, "otro", &with_tools(&["z"])).await.unwrap();
            enable_tool(&db, "tl_a", false).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            replace(&db, "s", &with_tools(&["a", "c"])).await.unwrap();
            let found = tools(&db).await.unwrap();
            let found: Vec<_> = found.iter().map(|t| (t.name.as_str(), t.enabled)).collect();
            assert_eq!(found, [("a", false), ("c", true), ("z", true)]);
        }
    }
}
