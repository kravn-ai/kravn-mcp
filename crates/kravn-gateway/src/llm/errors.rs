//! Los errores de los proveedores, dichos para quien conversa. Ellos contestan un JSON que no le dice nada: acá se
//! clasifica y se explica qué hacer. El original queda en el log.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

macro_rules! matches_text {
    ($pattern:literal, $text:expr) => {{
        static PATTERN: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pattern).expect("expresión regular válida"));
        PATTERN.is_match($text)
    }};
}

/// Si el pedido no entraba en el modelo.
pub fn overflows(body: &str) -> bool {
    matches_text!(
        r"too long|context length|context window|maximum context|too many tokens|reduce the length|maximum.*tokens",
        &body.to_lowercase()
    )
}

pub fn friendly(status: u16, body: &str) -> String {
    let data: Value = serde_json::from_str(body).unwrap_or_default();
    let field = |name: &str| {
        let value = data["error"][name].as_str().or(data[name].as_str());
        value.unwrap_or_default()
    };
    let (kind, message) = (field("type"), field("message"));
    let all = format!("{kind} {message} {body}").to_lowercase();
    if overflows(&all) {
        return "This conversation is too long for the model to read in one go (it exceeds the model’s context window). Start a new chat, or remove older messages or large attachments, and try again.".into();
    }
    if status == 429 || matches_text!(r"rate.?limit", &all) {
        return "The assistant is receiving too many requests right now. Please wait a few seconds and try again.".into();
    }
    if status == 529 || all.contains("overloaded") {
        return "The model is temporarily overloaded. Please try again in a few seconds.".into();
    }
    if matches!(status, 401 | 403)
        || matches_text!(
            r"authentication|permission|invalid.?api.?key|unauthorized|credit balance|billing",
            &all
        )
    {
        return "The AI provider rejected the request (authentication, permissions or billing). Please ask an administrator to check the model provider’s settings.".into();
    }
    if status == 404
        || matches_text!(
            r"not_found|no such model|does not exist|model.*(not.*found|unavailable)",
            &all
        )
    {
        static PREFIX: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^\s*model:\s*").expect("expresión regular válida"));
        let name = PREFIX.replace(message, "");
        let name = match name.trim() {
            "" => String::new(),
            name => format!(" “{name}”"),
        };
        return format!("The selected model{name} isn’t available from this provider (it may have been retired or renamed). An administrator can pick a current model in Settings → LLM Models — use “Fetch models” there to load the provider’s live list.");
    }
    if status >= 500 {
        return "The AI provider had a temporary error. Please try again in a moment.".into();
    }
    if message.is_empty() {
        return "The assistant could not complete this request. Please try again.".into();
    }
    format!("The assistant could not complete this request: {message}")
}
