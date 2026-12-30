//! Lo que lee el modelo antes de contestar: sus instrucciones, lo que la persona le pidió recordar, su proyecto, los
//! archivos que mandó y la conversación hasta acá.

use super::access::can_use_agent;
use crate::auth::AuthUser;
use crate::db::conversations::{self, Conversation, Message as Stored};
use crate::db::{agents, attachments, memory, projects};
use crate::llm::{Image, Message, Said};
use crate::plugins::hooks::{Context, Point};
use crate::plugins::sdk::{Actor, File};
use crate::services::App;
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;

/// En caracteres.
const PROJECT_DOCUMENTS: usize = 60_000;
const ATTACHMENTS: usize = 120_000;
const BETWEEN: &str = "\n\n---\n\n";
const WITHHELD: &str = "[Message withheld by policy.]";
const CONTEXT_WITHHELD: &str = "[Withheld by policy.]";

/// Pasa lo que escribió una persona por los controles de entrada. Falla si uno lo frena.
pub async fn screen(
    app: &App,
    user: &AuthUser,
    endpoint: Option<&str>,
    text: &str,
) -> Result<String> {
    let actor = Actor::from(user);
    let context = Context {
        actor: Some(&actor),
        endpoint,
        ..Context::default()
    };
    let screened = app.plugins.run(Point::ChatInput, text.into(), &context);
    Ok(match screened.await? {
        Value::String(text) => text,
        other => other.to_string(),
    })
}

/// Lo que acompaña al mensaje pasa por los mismos controles que el mensaje: si no, alcanzaría con ponerlo en un archivo.
/// Lo que uno frena no llega, y el turno sigue.
async fn allowed(app: &App, user: &AuthUser, endpoint: Option<&str>, text: &str) -> String {
    let screened = screen(app, user, endpoint, text).await;
    screened.unwrap_or_else(|_| CONTEXT_WITHHELD.into())
}

/// La conversación entera, con las imágenes de cada mensaje.
pub async fn history(
    app: &App,
    user: &AuthUser,
    chat: &Conversation,
    endpoint: Option<&str>,
    files: &[attachments::File],
) -> Result<Vec<Message>> {
    let mut images: HashMap<&str, Vec<Image>> = HashMap::new();
    for file in files.iter().filter(|f| !f.b64.is_empty()) {
        if let Some(mime) = image_mime(&file.name) {
            images.entry(&file.message_id).or_default().push(Image {
                mime: mime.into(),
                b64: file.b64.clone(),
            });
        }
    }
    let mut out = Vec::new();
    for message in conversations::messages(&app.db, &user.id, &chat.id).await? {
        let Stored { id, content, .. } = message;
        out.push(match message.role.as_str() {
            "user" => Message::User {
                // Lo guardado antes de que hubiera controles pasa por ellos ahora.
                text: match message.model_content {
                    Some(text) => text,
                    None => screen(app, user, endpoint, &content)
                        .await
                        .unwrap_or_else(|_| WITHHELD.into()),
                },
                images: images.remove(id.as_str()).unwrap_or_default(),
            },
            "assistant" => Message::Assistant(Said {
                text: content,
                ..Said::default()
            }),
            _ => continue,
        });
    }
    Ok(out)
}

/// Las imágenes que aceptan los modelos.
fn image_mime(name: &str) -> Option<&'static str> {
    let (_, extension) = name.rsplit_once('.')?;
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// Un agente o un proyecto que ya no se comparte con la persona no aporta nada.
pub async fn system(
    app: &App,
    user: &AuthUser,
    chat: &Conversation,
    endpoint: Option<&str>,
    can_run_code: bool,
) -> Result<String> {
    let db = &app.db;
    let allowed = async |text: &str| allowed(app, user, endpoint, text).await;
    let mut parts = vec![
        "You are Kravn, a helpful corporate AI assistant. Use the available tools when relevant."
            .to_owned(),
    ];
    if let Some(id) = &chat.agent_id {
        let agent = agents::by_id(db, id).await?;
        if let Some(agent) = agent.filter(|a| can_use_agent(a, user)) {
            let text = agent.instructions.trim();
            if !text.is_empty() {
                parts.push(format!("Agent instructions:\n{text}"));
            }
        }
    }
    let facts = memory::list(db, &user.id).await?;
    if !facts.is_empty() {
        let facts: Vec<_> = facts
            .iter()
            .map(|m| format!("- {}", m.content.trim()))
            .collect();
        parts.push(format!(
            "The user has asked you to remember the following about them:\n{}",
            allowed(&facts.join("\n")).await
        ));
    }
    if let Some(id) = &chat.project_id {
        if let Some(project) = projects::by_id(db, &user.id, id).await? {
            let text = project.instructions.trim();
            if !text.is_empty() {
                let text = allowed(text).await;
                parts.push(format!("Project instructions:\n{text}"));
            }
            let documents = projects::contents(db, &user.id, id).await?;
            let mut pieces = Vec::new();
            for piece in within(&documents, PROJECT_DOCUMENTS) {
                pieces.push(allowed(&piece).await);
            }
            if !pieces.is_empty() {
                let documents = pieces.join(BETWEEN);
                parts.push(format!(
                    "The following project documents are provided as reference context:\n\n{documents}"
                ));
            }
        }
    }
    let files = attachments::texts(db, &user.id, &chat.id).await?;
    let names: Vec<_> = files.iter().map(|(name, _)| name.clone()).collect();
    let mut files = files;
    files.retain(|(_, text)| !text.trim().is_empty());
    let mut pieces = Vec::new();
    for piece in within(&files, ATTACHMENTS) {
        pieces.push(allowed(&piece).await);
    }
    if !pieces.is_empty() {
        let files = pieces.join(BETWEEN);
        parts.push(format!(
            "The user attached the following files — use them to answer:\n\n{files}"
        ));
    }
    if can_run_code && !names.is_empty() {
        parts.push(format!(
            "To transform or complete a file (e.g. fill in a spreadsheet), call the kravn_run_python tool with Python code. \
             The attached files ({}) are in the working directory by name. \
             Save your result to a new file in the working directory (e.g. \"completed.xlsx\") to give the user a download.",
            allowed(&names.join(", ")).await
        ));
    }
    Ok(parts.join("\n\n"))
}

/// Los que entran enteros. De los demás va solo el nombre, para que el modelo sepa que existen.
fn within(files: &[(String, String)], mut budget: usize) -> Vec<String> {
    let pieces = files.iter().map(|(name, text)| {
        let piece = format!("# {name}\n{text}");
        let size = piece.chars().count();
        if size > budget {
            return format!("# {name}\n[omitted — context budget exceeded]");
        }
        budget -= size;
        piece
    });
    pieces.collect()
}

/// Los archivos del chat, como los reciben las herramientas.
pub fn workspace(files: Vec<attachments::File>) -> Vec<File> {
    let files = files.into_iter().map(|file| File {
        name: file.name,
        b64: file.b64,
        mime: None,
    });
    files.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_does_not_fit_is_named_but_not_sent() {
        let files = [("a", "ññ"), ("b", "0123456789"), ("c", "x")];
        let files = files.map(|(name, text)| (name.to_owned(), text.to_owned()));
        assert_eq!(
            within(&files, 12),
            [
                "# a\nññ",
                "# b\n[omitted — context budget exceeded]",
                "# c\nx"
            ]
        );
        assert!(within(&[], 12).is_empty());
    }

    #[test]
    fn only_some_files_are_images_for_a_model() {
        for (name, expected) in [
            ("foto.JPG", Some("image/jpeg")),
            ("a.b.png", Some("image/png")),
            ("a.svg", None),
            ("png", None),
        ] {
            assert_eq!(image_mime(name), expected, "{name}");
        }
    }
}
