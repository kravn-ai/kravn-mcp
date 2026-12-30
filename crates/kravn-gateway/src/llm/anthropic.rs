//! Anthropic, con su propio formato de mensajes y de herramientas.

use super::{Message, Prompt, Reply, Said, Tokens};
use crate::plugins::js;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

/// Lo que piensa sale de acá: con un tope bajo se corta la respuesta. Más que esto exige transmitirla.
const MAX_TOKENS: u32 = 16_000;
/// Una respuesta así de larga tarda minutos.
pub const TIMEOUT: u64 = 180;

pub fn body(prompt: &Prompt<'_>) -> Value {
    let mut body = json!({
        "model": prompt.model,
        "max_tokens": MAX_TOKENS,
        "messages": messages(prompt.messages),
    });
    if let Some(thinking) = thinking(prompt.model) {
        body["thinking"] = thinking;
    }
    // Lo que se repite igual en cada pedido, las instrucciones y las herramientas, se marca para que lo guarde: leerlo
    // de ahí cuesta la décima parte.
    let cached = json!({ "type": "ephemeral" });
    if !prompt.system().is_empty() {
        body["system"] =
            json!([{ "type": "text", "text": prompt.system(), "cache_control": cached }]);
    }
    let mut tools: Vec<Value> = prompt
        .tools
        .iter()
        .map(|tool| {
            let mut out = json!({ "name": tool.name });
            if !tool.description.is_empty() {
                out["description"] = json!(tool.description);
            }
            out["input_schema"] = tool.schema();
            out
        })
        .collect();
    if prompt.web_search {
        tools.push(json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 5 }));
    }
    if let Some(last) = tools.last_mut() {
        last["cache_control"] = cached;
        body["tools"] = tools.into();
    }
    body
}

/// Cómo pedirle a cada modelo que razone antes de contestar. La forma equivocada es un error, así que a un modelo
/// que no se reconoce no se le pide nada:
///  - Desde Claude 4.6 decide solo cuánto pensar, y rechaza un presupuesto fijo.
///  - De 3.7 a 4.5 solo acepta un presupuesto fijo, menor que el tope de la respuesta.
///  - Los anteriores no razonan.
fn thinking(model: &str) -> Option<Value> {
    static ADAPTIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("(opus|sonnet)-4-[678]|sonnet-5|fable-5|mythos").expect("expresión válida")
    });
    // Estos no mandan lo que pensaron si no se les pide.
    static SILENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("opus-4-[78]|sonnet-5|fable-5|mythos").expect("expresión válida")
    });
    static BUDGET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("(opus|sonnet|haiku)-4-[015]|(opus|sonnet)-4-2025|3-7-sonnet")
            .expect("expresión válida")
    });
    let model = model.to_lowercase();
    if SILENT.is_match(&model) {
        Some(json!({ "type": "adaptive", "display": "summarized" }))
    } else if ADAPTIVE.is_match(&model) {
        Some(json!({ "type": "adaptive" }))
    } else if BUDGET.is_match(&model) {
        Some(json!({ "type": "enabled", "budget_tokens": MAX_TOKENS / 2 }))
    } else {
        None
    }
}

fn messages(messages: &[Message]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for message in messages {
        match message {
            Message::System(_) => {}
            Message::User { text, images } if images.is_empty() => {
                out.push(json!({ "role": "user", "content": text }));
            }
            Message::User { text, images } => {
                let mut content = vec![json!({ "type": "text", "text": text })];
                content.extend(images.iter().map(|image| {
                    json!({ "type": "image", "source": {
                        "type": "base64", "media_type": image.mime, "data": image.b64,
                    } })
                }));
                out.push(json!({ "role": "user", "content": content }));
            }
            Message::Assistant(said) => {
                // El razonamiento va primero, y sin tocar.
                let mut content = said.reasoning.clone();
                if !said.text.is_empty() {
                    content.push(json!({ "type": "text", "text": said.text }));
                }
                content.extend(said.tool_calls.iter().map(tool_use));
                let content = match content.len() {
                    0 => json!(""),
                    _ => content.into(),
                };
                out.push(json!({ "role": "assistant", "content": content }));
            }
            Message::Tool {
                call_id, content, ..
            } => {
                let block = json!({
                    "type": "tool_result", "tool_use_id": call_id, "content": content,
                });
                // Las respuestas a los pedidos de un mismo turno van juntas en un solo mensaje.
                let last = out.last_mut().filter(|last| last["role"] == "user");
                match last.and_then(|last| last["content"].as_array_mut()) {
                    Some(blocks) => blocks.push(block),
                    None => out.push(json!({ "role": "user", "content": [block] })),
                }
            }
        }
    }
    out
}

fn tool_use(call: &Value) -> Value {
    let function = &call["function"];
    let arguments = function["arguments"].as_str().unwrap_or_default();
    let input = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
    json!({ "type": "tool_use", "id": call["id"], "name": function["name"], "input": input })
}

pub fn read(data: &Value) -> Reply {
    let usage = &data["usage"];
    let count = |name: &str| usage[name].as_i64().unwrap_or(0);
    let (read, written) = (
        count("cache_read_input_tokens"),
        count("cache_creation_input_tokens"),
    );
    if read > 0 || written > 0 {
        tracing::debug!(read, written, "anthropic prompt cache");
    }
    // `input_tokens` no incluye lo que pasó por la caché, y también se usó.
    let mut tokens = Tokens::read(&usage["input_tokens"], &usage["output_tokens"]);
    tokens.input = tokens.input.saturating_add(read).saturating_add(written);
    let mut said = Said::default();
    for block in data["content"].as_array().into_iter().flatten() {
        match block["type"].as_str().unwrap_or_default() {
            "text" => said.text += &js::text(&block["text"]),
            "tool_use" => {
                let arguments = match &block["input"] {
                    Value::Null => "{}".to_owned(),
                    input => js::stringify(input),
                };
                said.tool_calls.push(json!({
                    "id": block["id"], "type": "function",
                    "function": { "name": block["name"], "arguments": arguments },
                }));
            }
            "thinking" | "redacted_thinking" => said.reasoning.push(block.clone()),
            _ => {}
        }
    }
    Reply { said, tokens }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_went_through_the_cache_was_used_too() {
        let usage = json!({
            "input_tokens": 10, "output_tokens": 5,
            "cache_read_input_tokens": 200, "cache_creation_input_tokens": 3000,
        });
        let tokens = read(&json!({ "usage": usage })).tokens;
        assert_eq!((tokens.input, tokens.output), (3210, 5));
    }
}
