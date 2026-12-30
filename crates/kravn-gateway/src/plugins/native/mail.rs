//! Los adjuntos de un correo que va a salir. Lo comparten Gmail y Outlook.

use crate::plugins::js::{self, truthy};
use crate::plugins::sdk::{Args, Call};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;

pub struct Attachment {
    pub name: String,
    pub mime: String,
    /// En base64.
    pub data: String,
}

const DEFAULT_MIME: &str = "application/octet-stream";

/// Los que vienen escritos en `attachments` y los de la conversación nombrados en `attachFiles`. Entre todos no
/// pueden pasar de `max` bytes.
pub fn attachments(args: &Args, call: &Call, max: usize, too_big: &str) -> Result<Vec<Attachment>> {
    let mut out = Vec::new();
    let written = list(
        args,
        "attachments",
        "attachments must be a JSON array of {name, mimeType, data(base64)}.",
    )?;
    for a in &written {
        if truthy(&a["name"]) && truthy(&a["data"]) {
            let mime = js::first([&a["mimeType"]]);
            out.push(Attachment {
                name: js::text(&a["name"]),
                mime: if mime.is_empty() {
                    DEFAULT_MIME.into()
                } else {
                    mime
                },
                data: js::text(&a["data"]).split_whitespace().collect(),
            });
        }
    }
    let named = list(
        args,
        "attachFiles",
        "attachFiles must be a JSON array of file names attached to the conversation.",
    )?;
    for name in &named {
        let name = js::template(Some(name));
        let file = call.files.iter().find(|f| f.name == name).ok_or_else(|| {
            anyhow!("Attachment \"{name}\" isn't among the files attached to this conversation.")
        })?;
        let mime = file.mime.clone().filter(|m| !m.is_empty());
        out.push(Attachment {
            name: file.name.clone(),
            mime: mime.unwrap_or_else(|| DEFAULT_MIME.into()),
            data: file.b64.clone(),
        });
    }
    // En base64 ocupan un tercio más.
    if out.iter().map(|a| a.data.len()).sum::<usize>() as f64 > max as f64 * 1.37 {
        bail!("{too_big}");
    }
    Ok(out)
}

/// Una lista, o su JSON escrito como texto.
fn list(args: &Args, name: &str, wrong: &str) -> Result<Vec<Value>> {
    let value = match args.get(name) {
        Some(value) if truthy(value) => value,
        _ => return Ok(Vec::new()),
    };
    let value = match value.as_str() {
        Some(text) => serde_json::from_str(text).map_err(|_| anyhow!("{wrong}"))?,
        None => value.clone(),
    };
    Ok(match value {
        Value::Array(items) => items,
        _ => Vec::new(),
    })
}

/// Lo que se le contesta al modelo sobre los adjuntos.
pub fn sent_with(attachments: &[Attachment]) -> String {
    match attachments.len() {
        0 => String::new(),
        n => format!(" with {n} attachment(s)"),
    }
}
