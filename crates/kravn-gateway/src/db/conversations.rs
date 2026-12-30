//! Las conversaciones del chat y sus mensajes. Espejo de esa parte de `ChatRepo`.
//!
//! Cada consulta lleva al dueño: una conversación nunca se comparte.

use super::{now, Change, Param, Row, Store};
use crate::contracts::chat::UpdateConversation;
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::json;
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub provider_id: String,
    pub model: String,
    pub vserver_slug: String,
    pub tags: Vec<String>,
    pub agent_id: Option<String>,
    /// La automatización que la abrió. Mientras lo tenga, no aparece entre los chats de la persona.
    pub automation_id: Option<String>,
    pub tool_ids: Vec<String>,
    pub pinned: bool,
    pub archived: bool,
    pub web_search: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    /// `user`, `assistant`, `system` o `tool`.
    pub role: String,
    pub content: String,
    /// Lo que recibió el modelo, si los controles de entrada cambiaron el texto.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_content: Option<String>,
    pub created_at: String,
}

#[derive(Default)]
pub struct NewConversation {
    pub project_id: Option<String>,
    pub title: String,
    pub provider_id: String,
    pub model: String,
    pub vserver_slug: String,
    pub agent_id: Option<String>,
    pub automation_id: Option<String>,
    /// Las herramientas a las que se limita. Se copian de la automatización que la abre.
    pub tool_ids: Vec<String>,
}

fn from_row(row: &Row) -> Result<Conversation> {
    // Las de antes guardaban las etiquetas separadas por comas.
    let old_tags = |text: String| {
        let tags = text.split(',').map(str::trim).filter(|t| !t.is_empty());
        tags.map(str::to_owned).collect()
    };
    Ok(Conversation {
        id: row.text("id")?,
        project_id: row.opt_text("project_id")?,
        title: row.text("title")?,
        provider_id: row.text("provider_id")?,
        model: row.text("model")?,
        vserver_slug: row.text("vserver_slug")?,
        tags: match row.json("tags") {
            Ok(tags) => tags,
            Err(_) => old_tags(row.text("tags")?),
        },
        agent_id: row.opt_text("agent_id")?,
        automation_id: row.opt_text("automation_id")?,
        tool_ids: row.json("tool_ids")?,
        pinned: row.flag("pinned")?,
        archived: row.flag("archived")?,
        web_search: row.flag("web_search")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

async fn select(db: &Store, rest: &str, params: &[Param]) -> Result<Vec<Conversation>> {
    let sql = format!("SELECT * FROM chat_conversations WHERE user_id = ? AND {rest}");
    let rows = db.all(&sql, params).await?;
    rows.iter().map(from_row).collect()
}

/// Los chats de una persona, los fijados primero; o los archivados.
pub async fn list(db: &Store, user_id: &str, archived: bool) -> Result<Vec<Conversation>> {
    let rest = if archived {
        "archived = 1 AND automation_id IS NULL ORDER BY updated_at DESC, id DESC"
    } else {
        "archived = 0 AND automation_id IS NULL ORDER BY pinned DESC, updated_at DESC, id DESC"
    };
    select(db, rest, params![user_id]).await
}

/// Los suyos en un proyecto.
pub async fn in_project(db: &Store, user_id: &str, project_id: &str) -> Result<Vec<Conversation>> {
    let rest = "project_id = ? AND archived = 0 AND automation_id IS NULL
        ORDER BY pinned DESC, updated_at DESC, id DESC";
    select(db, rest, params![user_id, project_id]).await
}

/// Las últimas que abrió una automatización.
pub async fn of_automation(
    db: &Store,
    user_id: &str,
    automation_id: &str,
) -> Result<Vec<Conversation>> {
    let rest = "automation_id = ? ORDER BY created_at DESC, id DESC LIMIT 50";
    select(db, rest, params![user_id, automation_id]).await
}

pub async fn by_id(db: &Store, user_id: &str, id: &str) -> Result<Option<Conversation>> {
    Ok(select(db, "id = ?", params![user_id, id]).await?.pop())
}

pub async fn create(db: &Store, user_id: &str, new: NewConversation) -> Result<Conversation> {
    let (id, at) = (new_id(), now());
    db.run(
        "INSERT INTO chat_conversations (id, user_id, project_id, title, provider_id, model, vserver_slug, agent_id,
           automation_id, tool_ids, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            &id,
            user_id,
            new.project_id,
            new.title,
            new.provider_id,
            new.model,
            new.vserver_slug,
            new.agent_id,
            new.automation_id,
            json!(new.tool_ids).to_string(),
            &at,
            &at,
        ],
    )
    .await?;
    by_id(db, user_id, &id)
        .await?
        .context("the conversation just created is gone")
}

/// Quien contesta en la conversación de una automatización se la queda: pasa a ser un chat suyo.
pub async fn adopt(db: &Store, user_id: &str, id: &str) -> Result<()> {
    db.run(
        "UPDATE chat_conversations SET automation_id = NULL, updated_at = ?
         WHERE id = ? AND user_id = ? AND automation_id IS NOT NULL",
        params![now(), id, user_id],
    )
    .await?;
    Ok(())
}

pub async fn update(
    db: &Store,
    user_id: &str,
    id: &str,
    changes: UpdateConversation,
) -> Result<()> {
    let mut columns: Vec<(&'static str, Param)> = Vec::new();
    if let Some(title) = changes.title {
        columns.push(("title", title.into()));
    }
    if let Some(mut tags) = changes.tags {
        // `Ventas` y `ventas` son la misma etiqueta: queda la primera.
        let mut seen = HashSet::new();
        tags.retain(|tag| seen.insert(tag.to_lowercase()));
        columns.push(("tags", json!(tags).to_string().into()));
    }
    if let Some(project_id) = changes.project_id {
        columns.push(("project_id", project_id.into()));
    }
    // Fijarla o archivarla no la mueve de lugar en la lista.
    if !columns.is_empty() {
        columns.push(("updated_at", now().into()));
    }
    let flags = [
        ("pinned", changes.pinned),
        ("archived", changes.archived),
        ("web_search", changes.web_search),
    ];
    let flags = flags.into_iter();
    columns.extend(flags.filter_map(|(c, v)| Some((c, i64::from(v?).into()))));
    let whose = params![id, user_id];
    db.update_where(
        "chat_conversations",
        columns,
        "id = ? AND user_id = ?",
        whose,
    )
    .await?;
    Ok(())
}

/// Anota que hubo actividad.
pub async fn touch(db: &Store, user_id: &str, id: &str) -> Result<()> {
    let columns = vec![("updated_at", now().into())];
    let whose = params![id, user_id];
    db.update_where(
        "chat_conversations",
        columns,
        "id = ? AND user_id = ?",
        whose,
    )
    .await?;
    Ok(())
}

pub async fn delete(db: &Store, user_id: &str, id: &str) -> Result<()> {
    let own = "SELECT id FROM chat_conversations WHERE id = ? AND user_id = ?";
    let changes = [
        format!("DELETE FROM chat_messages WHERE conversation_id IN ({own})"),
        format!("DELETE FROM chat_attachments WHERE conversation_id IN ({own})"),
        "DELETE FROM chat_conversations WHERE id = ? AND user_id = ?".into(),
    ];
    let changes: Vec<_> = changes
        .iter()
        .map(|sql| Change::new(sql, params![id, user_id]))
        .collect();
    db.batch(&changes).await?;
    Ok(())
}

pub async fn messages(db: &Store, user_id: &str, id: &str) -> Result<Vec<Message>> {
    let rows = db
        .all(
            "SELECT m.* FROM chat_messages m JOIN chat_conversations c ON c.id = m.conversation_id
             WHERE c.id = ? AND c.user_id = ? ORDER BY m.created_at ASC, m.id ASC",
            params![id, user_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Message {
                id: row.text("id")?,
                conversation_id: row.text("conversation_id")?,
                role: row.text("role")?,
                content: row.text("content")?,
                model_content: row.opt_text("model_content")?,
                created_at: row.text("created_at")?,
            })
        })
        .collect()
}

/// `model_content` es lo que recibió el modelo; se guarda solo si difiere. `None` si la conversación no es suya o ya
/// no está.
pub async fn add_message(
    db: &Store,
    user_id: &str,
    conversation_id: &str,
    role: &str,
    content: &str,
    model_content: Option<&str>,
) -> Result<Option<Message>> {
    let (id, at) = (new_id(), now());
    let model_content = model_content.filter(|sent| *sent != content);
    let done = db
        .run(
            "INSERT INTO chat_messages (id, conversation_id, role, content, model_content, created_at)
             SELECT ?, id, ?, ?, ?, ? FROM chat_conversations WHERE id = ? AND user_id = ?",
            params![&id, role, content, model_content, &at, conversation_id, user_id],
        )
        .await?;
    Ok((done > 0).then(|| Message {
        id,
        conversation_id: conversation_id.into(),
        role: role.into(),
        content: content.into(),
        model_content: model_content.map(str::to_owned),
        created_at: at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::attachments::{self, NewAttachment};
    use crate::db::testing::stores;

    async fn titled(db: &Store, user_id: &str, title: &str) -> String {
        let new = NewConversation {
            title: title.into(),
            ..NewConversation::default()
        };
        create(db, user_id, new).await.unwrap().id
    }

    async fn titles(db: &Store, user_id: &str, archived: bool) -> Vec<String> {
        let list = list(db, user_id, archived).await.unwrap();
        list.into_iter().map(|c| c.title).collect()
    }

    fn file(conversation_id: &str) -> NewAttachment<'_> {
        NewAttachment {
            conversation_id,
            name: "a.txt",
            mime: "text/plain",
            size: 3,
            kind: "text",
            text: "ñu",
            b64: "eA==",
        }
    }

    #[tokio::test]
    async fn nobody_reaches_the_chats_of_another() {
        for db in stores().await {
            let id = titled(&db, "ana", "Uno").await;
            let said = add_message(&db, "ana", &id, "user", "hola", None).await;
            let said = said.unwrap().unwrap();
            let sent = attachments::create(&db, "ana", file(&id))
                .await
                .unwrap()
                .unwrap();

            assert!(by_id(&db, "beto", &id).await.unwrap().is_none());
            assert!(messages(&db, "beto", &id).await.unwrap().is_empty());
            let intruder = add_message(&db, "beto", &id, "user", "x", None)
                .await
                .unwrap();
            assert!(intruder.is_none());
            assert!(attachments::create(&db, "beto", file(&id))
                .await
                .unwrap()
                .is_none());
            assert!(attachments::download(&db, "beto", &sent.id)
                .await
                .unwrap()
                .is_none());
            let ids = [sent.id.clone()];
            attachments::link(&db, "beto", &id, &said.id, &ids)
                .await
                .unwrap();
            assert!(attachments::list(&db, "ana", &id).await.unwrap().is_empty());
            attachments::link(&db, "ana", &id, &said.id, &ids)
                .await
                .unwrap();
            assert!(attachments::list(&db, "beto", &id)
                .await
                .unwrap()
                .is_empty());
            assert!(attachments::texts(&db, "beto", &id)
                .await
                .unwrap()
                .is_empty());
            assert!(attachments::files(&db, "beto", &id)
                .await
                .unwrap()
                .is_empty());
            let changes = UpdateConversation {
                title: Some("Robado".into()),
                archived: Some(true),
                ..UpdateConversation::default()
            };
            update(&db, "beto", &id, changes).await.unwrap();
            touch(&db, "beto", &id).await.unwrap();
            adopt(&db, "beto", &id).await.unwrap();
            delete(&db, "beto", &id).await.unwrap();

            assert_eq!(titles(&db, "ana", false).await, ["Uno"]);
            assert_eq!(messages(&db, "ana", &id).await.unwrap().len(), 1);
            let listed = attachments::list(&db, "ana", &id).await.unwrap();
            assert_eq!((listed.len(), listed[0].text_chars), (1, 2));
            assert_eq!(listed[0].message_id.as_ref(), Some(&said.id));

            delete(&db, "ana", &id).await.unwrap();
            assert!(messages(&db, "ana", &id).await.unwrap().is_empty());
            assert!(attachments::download(&db, "ana", &sent.id)
                .await
                .unwrap()
                .is_none());
        }
    }

    #[tokio::test]
    async fn only_the_last_files_that_fit_are_read() {
        for db in stores().await {
            let id = titled(&db, "ana", "Uno").await;
            let said = add_message(&db, "ana", &id, "user", "hola", None).await;
            let said = said.unwrap().unwrap().id;
            let size = attachments::MAX_TOTAL / 2;
            for name in ["1", "2", "3"] {
                let new = NewAttachment {
                    name,
                    size,
                    ..file(&id)
                };
                let sent = attachments::create(&db, "ana", new).await;
                let ids = [sent.unwrap().unwrap().id];
                attachments::link(&db, "ana", &id, &said, &ids)
                    .await
                    .unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            let read = attachments::files(&db, "ana", &id).await.unwrap();
            let read: Vec<_> = read.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(read, ["2", "3"]);
            let total = attachments::total(&db, "ana", &id).await.unwrap();
            assert_eq!(total, size * 3 + 6);
            assert_eq!(attachments::total(&db, "beto", &id).await.unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn pinned_go_first_and_archived_apart() {
        for db in stores().await {
            let [one, two, _] = [
                titled(&db, "ana", "1").await,
                titled(&db, "ana", "2").await,
                titled(&db, "ana", "3").await,
            ];
            let before = by_id(&db, "ana", &one).await.unwrap().unwrap().updated_at;
            let flags = |pinned, archived| UpdateConversation {
                pinned,
                archived,
                ..UpdateConversation::default()
            };
            update(&db, "ana", &one, flags(Some(true), None))
                .await
                .unwrap();
            update(&db, "ana", &two, flags(None, Some(true)))
                .await
                .unwrap();
            assert_eq!(titles(&db, "ana", false).await, ["1", "3"]);
            assert_eq!(titles(&db, "ana", true).await, ["2"]);
            let after = by_id(&db, "ana", &one).await.unwrap().unwrap().updated_at;
            assert_eq!(before, after);
        }
    }

    #[tokio::test]
    async fn an_answer_in_an_automation_chat_makes_it_yours() {
        for db in stores().await {
            let new = NewConversation {
                automation_id: Some("a1".into()),
                title: "Corrida".into(),
                tool_ids: vec!["t".into()],
                ..NewConversation::default()
            };
            let id = create(&db, "ana", new).await.unwrap().id;
            assert!(titles(&db, "ana", false).await.is_empty());
            assert_eq!(of_automation(&db, "ana", "a1").await.unwrap().len(), 1);
            assert!(of_automation(&db, "beto", "a1").await.unwrap().is_empty());
            adopt(&db, "ana", &id).await.unwrap();
            assert_eq!(titles(&db, "ana", false).await, ["Corrida"]);
            assert_eq!(
                by_id(&db, "ana", &id).await.unwrap().unwrap().tool_ids,
                ["t"]
            );
        }
    }

    #[tokio::test]
    async fn repeated_and_old_tags_are_read_well() {
        for db in stores().await {
            let id = titled(&db, "ana", "1").await;
            let tags = ["Ventas", "ventas", "Ñu", "ñu"].map(str::to_owned);
            let changes = UpdateConversation {
                tags: Some(tags.into()),
                ..UpdateConversation::default()
            };
            update(&db, "ana", &id, changes).await.unwrap();
            let read = |db: Store, id: String| async move {
                by_id(&db, "ana", &id).await.unwrap().unwrap().tags
            };
            assert_eq!(read(db.clone(), id.clone()).await, ["Ventas", "Ñu"]);
            db.run("UPDATE chat_conversations SET tags = 'a, b,,'", &[])
                .await
                .unwrap();
            assert_eq!(read(db, id).await, ["a", "b"]);
        }
    }

    #[tokio::test]
    async fn what_the_model_read_is_kept_only_if_it_differs() {
        for db in stores().await {
            let id = titled(&db, "ana", "1").await;
            for (sent, kept) in [(None, None), (Some("a"), None), (Some("[x]"), Some("[x]"))] {
                let added = add_message(&db, "ana", &id, "user", "a", sent).await;
                assert_eq!(added.unwrap().unwrap().model_content.as_deref(), kept);
            }
            let read = messages(&db, "ana", &id).await.unwrap();
            assert_eq!(read.iter().filter(|m| m.model_content.is_some()).count(), 1);
        }
    }
}
