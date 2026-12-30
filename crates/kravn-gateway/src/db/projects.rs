//! Los proyectos del chat, sus documentos y con quién se comparten. Espejo de esa parte de `ChatRepo`.
//!
//! Cada consulta lleva a quien la hace: lo que no es suyo ni se le compartió, no existe.

use super::{now, Change, Param, Row, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub default_model: String,
    pub tool_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    /// Lo que puede quien pregunta: `owner`, `editor` o `viewer`.
    pub access: String,
    /// De quién es. Solo en los que comparte otro.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_email: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub user_id: String,
    pub email: String,
    pub role: String,
}

/// Un documento sin su contenido, que puede ser enorme.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub id: String,
    pub project_id: String,
    pub name: String,
    /// En caracteres.
    pub size: i64,
    pub created_at: String,
}

#[derive(Default)]
pub struct Fields {
    pub name: Option<String>,
    pub instructions: Option<String>,
    pub default_model: Option<String>,
    pub tool_ids: Option<Vec<String>>,
}

/// Los proyectos de alguien, y los que otros le dejan ver o cambiar. Cada uno lleva su `?`.
const OWNED: &str = "SELECT id FROM chat_projects WHERE user_id = ?";
const READABLE: &str = "SELECT id FROM chat_projects WHERE user_id = ?
    UNION SELECT project_id FROM chat_project_members WHERE user_id = ?";
const EDITABLE: &str = "SELECT id FROM chat_projects WHERE user_id = ?
    UNION SELECT project_id FROM chat_project_members WHERE user_id = ? AND role = 'editor'";

const SELECT: &str = "SELECT p.*, m.role AS member_role, u.email AS owner_email
    FROM chat_projects p
    LEFT JOIN chat_project_members m ON m.project_id = p.id AND m.user_id = ?
    LEFT JOIN users u ON u.id = p.user_id
    WHERE (p.user_id = ? OR m.user_id IS NOT NULL)";

fn from_row(row: &Row, user_id: &str) -> Result<Project> {
    let owned = row.text("user_id")? == user_id;
    Ok(Project {
        id: row.text("id")?,
        name: row.text("name")?,
        instructions: row.text("instructions")?,
        default_model: row.text("default_model")?,
        tool_ids: row.json("tool_ids")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
        access: if owned {
            "owner".into()
        } else {
            row.text("member_role")?
        },
        owner_email: if owned {
            None
        } else {
            row.opt_text("owner_email")?
        },
    })
}

/// Primero los propios.
pub async fn list(db: &Store, user_id: &str) -> Result<Vec<Project>> {
    let sql = format!(
        "{SELECT} ORDER BY CASE WHEN p.user_id = ? THEN 0 ELSE 1 END, p.created_at ASC, p.id ASC"
    );
    let rows = db.all(&sql, params![user_id, user_id, user_id]).await?;
    rows.iter().map(|row| from_row(row, user_id)).collect()
}

pub async fn by_id(db: &Store, user_id: &str, id: &str) -> Result<Option<Project>> {
    let sql = format!("{SELECT} AND p.id = ?");
    let row = db.get(&sql, params![user_id, user_id, id]).await?;
    row.as_ref().map(|row| from_row(row, user_id)).transpose()
}

pub async fn create(db: &Store, user_id: &str, fields: Fields) -> Result<Project> {
    let (id, at) = (new_id(), now());
    db.run(
        "INSERT INTO chat_projects (id, user_id, name, instructions, default_model, tool_ids, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?)",
        params![
            &id,
            user_id,
            fields.name.unwrap_or_default(),
            fields.instructions.unwrap_or_default(),
            fields.default_model.unwrap_or_default(),
            json!(fields.tool_ids.unwrap_or_default()).to_string(),
            &at,
            &at,
        ],
    )
    .await?;
    by_id(db, user_id, &id)
        .await?
        .context("the project just created is gone")
}

/// Lo cambian su dueño y quienes lo pueden editar.
pub async fn update(db: &Store, user_id: &str, id: &str, fields: Fields) -> Result<()> {
    let columns = [
        ("name", fields.name),
        ("instructions", fields.instructions),
        ("default_model", fields.default_model),
        ("tool_ids", fields.tool_ids.map(|t| json!(t).to_string())),
    ];
    let mut columns: Vec<_> = columns
        .into_iter()
        .filter_map(|(c, v)| Some((c, Param::Text(v?))))
        .collect();
    if columns.is_empty() {
        return Ok(());
    }
    columns.push(("updated_at", now().into()));
    let condition = format!("id = ? AND id IN ({EDITABLE})");
    let whose = params![id, user_id, user_id];
    db.update_where("chat_projects", columns, &condition, whose)
        .await?;
    Ok(())
}

/// Lo borra solo su dueño. Los chats y las automatizaciones que lo usaban quedan, sin proyecto.
pub async fn delete(db: &Store, user_id: &str, id: &str) -> Result<()> {
    let own = "SELECT id FROM chat_projects WHERE id = ? AND user_id = ?";
    let changes = [
        format!("UPDATE chat_conversations SET project_id = NULL WHERE project_id IN ({own})"),
        format!("UPDATE chat_automations SET project_id = NULL WHERE project_id IN ({own})"),
        format!("DELETE FROM chat_project_documents WHERE project_id IN ({own})"),
        format!("DELETE FROM chat_project_members WHERE project_id IN ({own})"),
        "DELETE FROM chat_projects WHERE id = ? AND user_id = ?".into(),
    ];
    let changes: Vec<_> = changes
        .iter()
        .map(|sql| Change::new(sql, params![id, user_id]))
        .collect();
    db.batch(&changes).await?;
    Ok(())
}

/// Comparte un proyecto propio, o cambia lo que puede quien ya lo tenía. `false` si no es suyo.
pub async fn share(db: &Store, owner: &str, id: &str, user_id: &str, role: &str) -> Result<bool> {
    let sql = format!(
        "INSERT INTO chat_project_members (project_id, user_id, role, created_at)
         SELECT ?, ?, ?, ? WHERE ? IN ({OWNED})
         ON CONFLICT (project_id, user_id) DO UPDATE SET role = excluded.role"
    );
    let done = db
        .run(&sql, params![id, user_id, role, now(), id, owner])
        .await?;
    Ok(done > 0)
}

/// Deja de compartirlo con alguien. Lo que esa persona tenía en el proyecto queda, sin proyecto.
pub async fn unshare(db: &Store, owner: &str, id: &str, user_id: &str) -> Result<()> {
    let where_ = format!("WHERE user_id = ? AND project_id = ? AND project_id IN ({OWNED})");
    let changes = [
        format!("DELETE FROM chat_project_members {where_}"),
        format!("UPDATE chat_conversations SET project_id = NULL {where_}"),
        format!("UPDATE chat_automations SET project_id = NULL {where_}"),
    ];
    let changes: Vec<_> = changes
        .iter()
        .map(|sql| Change::new(sql, params![user_id, id, owner]))
        .collect();
    db.batch(&changes).await?;
    Ok(())
}

/// Con quiénes se comparte. Solo lo ve su dueño.
pub async fn members(db: &Store, owner: &str, id: &str) -> Result<Vec<Member>> {
    let sql = format!(
        "SELECT m.user_id, m.role, u.email FROM chat_project_members m JOIN users u ON u.id = m.user_id
         WHERE m.project_id = ? AND m.project_id IN ({OWNED}) ORDER BY u.email ASC"
    );
    let rows = db.all(&sql, params![id, owner]).await?;
    rows.iter()
        .map(|row| {
            Ok(Member {
                user_id: row.text("user_id")?,
                email: row.text("email")?,
                role: row.text("role")?,
            })
        })
        .collect()
}

pub async fn documents(db: &Store, user_id: &str, id: &str) -> Result<Vec<Document>> {
    let sql = format!(
        "SELECT id, project_id, name, LENGTH(content) AS size, created_at FROM chat_project_documents
         WHERE project_id = ? AND project_id IN ({READABLE}) ORDER BY created_at ASC, id ASC"
    );
    let rows = db.all(&sql, params![id, user_id, user_id]).await?;
    rows.iter()
        .map(|row| {
            Ok(Document {
                id: row.text("id")?,
                project_id: row.text("project_id")?,
                name: row.text("name")?,
                size: row.int("size")?,
                created_at: row.text("created_at")?,
            })
        })
        .collect()
}

/// El nombre y el contenido de cada documento, para darle contexto al modelo.
pub async fn contents(db: &Store, user_id: &str, id: &str) -> Result<Vec<(String, String)>> {
    let sql = format!(
        "SELECT name, content FROM chat_project_documents
         WHERE project_id = ? AND project_id IN ({READABLE}) ORDER BY created_at ASC, id ASC"
    );
    let rows = db.all(&sql, params![id, user_id, user_id]).await?;
    rows.iter()
        .map(|row| Ok((row.text("name")?, row.text("content")?)))
        .collect()
}

/// `None` si quien lo agrega no puede cambiar el proyecto.
pub async fn add_document(
    db: &Store,
    user_id: &str,
    project_id: &str,
    name: &str,
    content: &str,
) -> Result<Option<Document>> {
    let (id, at) = (new_id(), now());
    let sql = format!(
        "INSERT INTO chat_project_documents (id, project_id, user_id, name, content, created_at, updated_at)
         SELECT ?, ?, ?, ?, ?, ?, ? WHERE ? IN ({EDITABLE})"
    );
    let whose = [project_id, user_id, user_id].map(Param::from);
    let mut values = params![&id, project_id, user_id, name, content, &at, &at].to_vec();
    values.extend(whose);
    if db.run(&sql, &values).await? == 0 {
        return Ok(None);
    }
    Ok(Some(Document {
        id,
        project_id: project_id.into(),
        name: name.into(),
        size: content.chars().count() as i64,
        created_at: at,
    }))
}

pub async fn delete_document(db: &Store, user_id: &str, project_id: &str, id: &str) -> Result<()> {
    let sql = format!(
        "DELETE FROM chat_project_documents WHERE id = ? AND project_id = ? AND project_id IN ({EDITABLE})"
    );
    db.run(&sql, params![id, project_id, user_id, user_id])
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::automations;
    use crate::db::conversations::{self, NewConversation};
    use crate::db::{testing::stores, users};

    async fn user(db: &Store, email: &str) -> String {
        let new = users::NewUser {
            email,
            name: "",
            role: "viewer",
            password_hash: "h",
        };
        users::create(db, new).await.unwrap().id
    }

    fn named(name: &str) -> Fields {
        Fields {
            name: Some(name.into()),
            ..Fields::default()
        }
    }

    async fn access(db: &Store, user_id: &str, id: &str) -> Option<String> {
        let project = by_id(db, user_id, id).await.unwrap();
        project.map(|p| p.access)
    }

    #[tokio::test]
    async fn each_role_reaches_what_it_should_and_no_more() {
        for db in stores().await {
            let (ana, beto) = (user(&db, "ana@b.co").await, user(&db, "beto@b.co").await);
            let id = create(&db, &ana, named("P")).await.unwrap().id;
            add_document(&db, &ana, &id, "d", "ñandú")
                .await
                .unwrap()
                .unwrap();
            for role in [None, Some("viewer"), Some("editor")] {
                if let Some(role) = role {
                    assert!(share(&db, &ana, &id, &beto, role).await.unwrap());
                }
                assert_eq!(access(&db, &beto, &id).await.as_deref(), role);
                let reads = usize::from(role.is_some());
                assert_eq!(list(&db, &beto).await.unwrap().len(), reads);
                assert_eq!(documents(&db, &beto, &id).await.unwrap().len(), reads);
                assert_eq!(contents(&db, &beto, &id).await.unwrap().len(), reads);

                let edits = role == Some("editor");
                let added = add_document(&db, &beto, &id, "e", "x").await.unwrap();
                assert_eq!(added.is_some(), edits);
                update(&db, &beto, &id, named("Q")).await.unwrap();
                let name = by_id(&db, &ana, &id).await.unwrap().unwrap().name;
                assert_eq!(name == "Q", edits);

                // Lo que es solo del dueño, no lo puede ni quien edita.
                assert!(!share(&db, &beto, &id, &beto, "editor").await.unwrap());
                assert!(members(&db, &beto, &id).await.unwrap().is_empty());
                delete(&db, &beto, &id).await.unwrap();
                assert_eq!(access(&db, &ana, &id).await.as_deref(), Some("owner"));
            }
            let docs = documents(&db, &ana, &id).await.unwrap();
            assert_eq!((docs.len(), docs[0].size), (2, 5));
            share(&db, &ana, &id, &beto, "viewer").await.unwrap();
            delete_document(&db, &beto, &id, &docs[0].id).await.unwrap();
            assert_eq!(documents(&db, &ana, &id).await.unwrap().len(), 2);
            delete_document(&db, &ana, &id, &docs[0].id).await.unwrap();
            assert_eq!(documents(&db, &ana, &id).await.unwrap().len(), 1);
        }
    }

    /// Un chat y una automatización de alguien en el proyecto.
    async fn work(db: &Store, user_id: &str, project_id: &str) -> (String, String) {
        let chat = NewConversation {
            project_id: Some(project_id.into()),
            ..NewConversation::default()
        };
        let task = automations::Config {
            project_id: Some(project_id.into()),
            ..automations::Config::default()
        };
        let chat = conversations::create(db, user_id, chat).await.unwrap();
        (
            chat.id,
            automations::create(db, user_id, task).await.unwrap().id,
        )
    }

    async fn linked(db: &Store, user_id: &str, (chat, task): &(String, String)) -> (bool, bool) {
        let chat = conversations::by_id(db, user_id, chat)
            .await
            .unwrap()
            .unwrap();
        let task = automations::by_id(db, user_id, task)
            .await
            .unwrap()
            .unwrap();
        (chat.project_id.is_some(), task.config.project_id.is_some())
    }

    #[tokio::test]
    async fn nothing_keeps_pointing_at_a_project_out_of_reach() {
        for db in stores().await {
            let (ana, beto) = (user(&db, "ana@b.co").await, user(&db, "beto@b.co").await);
            let id = create(&db, &ana, named("P")).await.unwrap().id;
            share(&db, &ana, &id, &beto, "viewer").await.unwrap();
            let (of_ana, of_beto) = (work(&db, &ana, &id).await, work(&db, &beto, &id).await);

            unshare(&db, &beto, &id, &beto).await.unwrap();
            assert_eq!(linked(&db, &beto, &of_beto).await, (true, true));
            unshare(&db, &ana, &id, &beto).await.unwrap();
            assert_eq!(linked(&db, &beto, &of_beto).await, (false, false));
            assert_eq!(linked(&db, &ana, &of_ana).await, (true, true));

            delete(&db, &ana, &id).await.unwrap();
            assert_eq!(linked(&db, &ana, &of_ana).await, (false, false));
            assert_eq!(access(&db, &ana, &id).await, None);
        }
    }
}
