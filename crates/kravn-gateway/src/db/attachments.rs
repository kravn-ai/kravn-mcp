//! Los archivos de una conversación. Espejo de esa parte de `ChatRepo`.

use super::{now, Change, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::Result;
use serde::Serialize;

/// Cuánto pueden ocupar los archivos de una conversación.
pub const MAX_TOTAL: i64 = 50 * 1024 * 1024;

/// Un archivo sin su contenido.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: String,
    pub conversation_id: String,
    /// El mensaje con el que se mandó. Vacío mientras no se manda.
    pub message_id: Option<String>,
    pub name: String,
    pub mime: String,
    pub size: i64,
    /// `pdf`, `document`, `spreadsheet`, `text` u `other`.
    pub kind: String,
    /// Cuántos caracteres de texto se le sacaron.
    pub text_chars: i64,
    pub created_at: String,
}

pub struct NewAttachment<'a> {
    pub conversation_id: &'a str,
    pub name: &'a str,
    pub mime: &'a str,
    pub size: i64,
    pub kind: &'a str,
    pub text: &'a str,
    pub b64: &'a str,
}

/// Un archivo que ya se mandó, con sus bytes en base64.
pub struct File {
    pub message_id: String,
    pub name: String,
    pub b64: String,
}

pub struct Download {
    pub name: String,
    pub mime: String,
    pub b64: String,
}

/// `None` si la conversación no es de quien lo sube.
pub async fn create(
    db: &Store,
    user_id: &str,
    new: NewAttachment<'_>,
) -> Result<Option<Attachment>> {
    let (id, at) = (new_id(), now());
    let done = db
        .run(
            "INSERT INTO chat_attachments (id, conversation_id, message_id, user_id, name, mime, size, kind, extracted_text, data_b64, created_at)
             SELECT ?, id, NULL, user_id, ?, ?, ?, ?, ?, ?, ? FROM chat_conversations WHERE id = ? AND user_id = ?",
            params![
                &id,
                new.name,
                new.mime,
                new.size,
                new.kind,
                new.text,
                new.b64,
                &at,
                new.conversation_id,
                user_id,
            ],
        )
        .await?;
    Ok((done > 0).then(|| Attachment {
        id,
        conversation_id: new.conversation_id.into(),
        message_id: None,
        name: new.name.into(),
        mime: new.mime.into(),
        size: new.size,
        kind: new.kind.into(),
        text_chars: new.text.chars().count() as i64,
        created_at: at,
    }))
}

/// Los que ya se mandaron, en orden.
pub async fn list(db: &Store, user_id: &str, conversation_id: &str) -> Result<Vec<Attachment>> {
    let rows = db
        .all(
            "SELECT id, conversation_id, message_id, name, mime, size, kind, LENGTH(extracted_text) AS text_chars, created_at
             FROM chat_attachments WHERE conversation_id = ? AND user_id = ? AND message_id IS NOT NULL
             ORDER BY created_at ASC, id ASC",
            params![conversation_id, user_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Attachment {
                id: row.text("id")?,
                conversation_id: row.text("conversation_id")?,
                message_id: row.opt_text("message_id")?,
                name: row.text("name")?,
                mime: row.text("mime")?,
                size: row.int("size")?,
                kind: row.text("kind")?,
                text_chars: row.int("text_chars")?,
                created_at: row.text("created_at")?,
            })
        })
        .collect()
}

/// El nombre y el texto de cada uno, para darle contexto al modelo.
pub async fn texts(
    db: &Store,
    user_id: &str,
    conversation_id: &str,
) -> Result<Vec<(String, String)>> {
    let rows = db
        .all(
            "SELECT name, extracted_text FROM chat_attachments
             WHERE conversation_id = ? AND user_id = ? AND message_id IS NOT NULL
             ORDER BY created_at ASC, id ASC",
            params![conversation_id, user_id],
        )
        .await?;
    rows.iter()
        .map(|row| Ok((row.text("name")?, row.text("extracted_text")?)))
        .collect()
}

/// Cuánto ocupan los de una conversación, con su texto y también los que no se mandaron.
pub async fn total(db: &Store, user_id: &str, conversation_id: &str) -> Result<i64> {
    let row = db
        .get(
            "SELECT CAST(COALESCE(SUM(size + LENGTH(extracted_text)), 0) AS BIGINT) AS total
             FROM chat_attachments WHERE conversation_id = ? AND user_id = ?",
            params![conversation_id, user_id],
        )
        .await?;
    row.map_or(Ok(0), |row| row.int("total"))
}

/// Los archivos en sí: las imágenes que ve el modelo y lo que usan las herramientas. Los últimos que entren en
/// [`MAX_TOTAL`]: se leen todos a memoria.
pub async fn files(db: &Store, user_id: &str, conversation_id: &str) -> Result<Vec<File>> {
    let rows = db
        .all(
            "SELECT message_id, name, data_b64 FROM chat_attachments WHERE id IN (
                 SELECT id FROM (
                     SELECT id, SUM(size) OVER (ORDER BY created_at DESC, id DESC) AS total FROM chat_attachments
                     WHERE conversation_id = ? AND user_id = ? AND message_id IS NOT NULL
                 ) recent WHERE total <= ?
             ) ORDER BY created_at ASC, id ASC",
            params![conversation_id, user_id, MAX_TOTAL],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(File {
                message_id: row.text("message_id")?,
                name: row.text("name")?,
                b64: row.text("data_b64")?,
            })
        })
        .collect()
}

pub async fn download(db: &Store, user_id: &str, id: &str) -> Result<Option<Download>> {
    let row = db
        .get(
            "SELECT name, mime, data_b64 FROM chat_attachments WHERE id = ? AND user_id = ?",
            params![id, user_id],
        )
        .await?;
    row.map(|row| {
        Ok(Download {
            name: row.text("name")?,
            mime: row.text("mime")?,
            b64: row.text("data_b64")?,
        })
    })
    .transpose()
}

/// Los une al mensaje con el que se mandan. Los que ya tenían uno, o son de otra conversación, no cambian.
pub async fn link(
    db: &Store,
    user_id: &str,
    conversation_id: &str,
    message_id: &str,
    ids: &[String],
) -> Result<()> {
    let sql = "UPDATE chat_attachments SET message_id = ?
        WHERE id = ? AND user_id = ? AND conversation_id = ? AND message_id IS NULL";
    let changes: Vec<_> = ids
        .iter()
        .map(|id| Change::new(sql, params![message_id, id, user_id, conversation_id]))
        .collect();
    db.batch(&changes).await?;
    Ok(())
}
