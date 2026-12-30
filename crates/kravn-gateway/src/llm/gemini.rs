//! Gemini. Por ahora conversa sin herramientas y sin ver las imágenes.

use super::{Message, Prompt, Reply, Said, Tokens};
use crate::plugins::js;
use serde_json::{json, Value};

pub fn body(prompt: &Prompt<'_>) -> Value {
    let contents = prompt.messages.iter().filter_map(|message| {
        let (role, text) = match message {
            Message::User { text, .. } => ("user", text),
            Message::Assistant(said) => ("model", &said.text),
            Message::System(_) | Message::Tool { .. } => return None,
        };
        Some(json!({ "role": role, "parts": [{ "text": text }] }))
    });
    // Los modelos que razonan gastan de acá antes de escribir: con un tope bajo no queda nada para la respuesta.
    let mut body = json!({
        "contents": contents.collect::<Vec<_>>(),
        "generationConfig": { "maxOutputTokens": 8192 },
    });
    if !prompt.system().is_empty() {
        body["systemInstruction"] = json!({ "parts": [{ "text": prompt.system() }] });
    }
    if prompt.web_search {
        body["tools"] = json!([{ "google_search": {} }]);
    }
    body
}

pub fn read(data: &Value) -> Reply {
    let candidate = &data["candidates"][0];
    let parts = candidate["content"]["parts"].as_array();
    let mut text: String = parts
        .into_iter()
        .flatten()
        .map(|part| js::text(&part["text"]))
        .collect();
    if text.is_empty() && candidate["finishReason"] == "MAX_TOKENS" {
        text = "(no visible output — the model spent its whole token budget on reasoning; raise the limit or use a non-thinking model)".into();
    }
    let usage = &data["usageMetadata"];
    Reply {
        said: Said {
            text,
            ..Said::default()
        },
        tokens: Tokens::read(&usage["promptTokenCount"], &usage["candidatesTokenCount"]),
    }
}
