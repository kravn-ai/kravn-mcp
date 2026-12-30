//! OpenAI, Azure, Ollama y los que hablan como ellos.

use super::{Failure, Message, Prompt, Reply, Said, Tokens};
use crate::contracts::llm::ProviderType;
use serde_json::{json, Value};

pub fn body(kind: ProviderType, prompt: &Prompt<'_>) -> Value {
    let messages: Vec<Value> = prompt.messages.iter().map(message).collect();
    let mut body = json!({ "model": prompt.model, "messages": messages });
    if !prompt.tools.is_empty() {
        let tools = prompt.tools.iter().map(|tool| {
            let mut function = json!({ "name": tool.name });
            if !tool.description.is_empty() {
                function["description"] = json!(tool.description);
            }
            function["parameters"] = tool.schema();
            json!({ "type": "function", "function": function })
        });
        body["tools"] = tools.collect();
        body["tool_choice"] = json!("auto");
    }
    // Solo anda con los modelos que buscan. Con otro, OpenAI contesta un error claro.
    if prompt.web_search && kind != ProviderType::Ollama {
        body["web_search_options"] = json!({});
    }
    body
}

fn message(message: &Message) -> Value {
    match message {
        Message::System(text) => json!({ "role": "system", "content": text }),
        Message::User { text, images } if images.is_empty() => {
            json!({ "role": "user", "content": text })
        }
        Message::User { text, images } => {
            let mut content = vec![json!({ "type": "text", "text": text })];
            content.extend(images.iter().map(|image| {
                let url = format!("data:{};base64,{}", image.mime, image.b64);
                json!({ "type": "image_url", "image_url": { "url": url } })
            }));
            json!({ "role": "user", "content": content })
        }
        Message::Assistant(said) => {
            let mut message = json!({ "role": "assistant", "content": said.text });
            if !said.tool_calls.is_empty() {
                message["tool_calls"] = json!(said.tool_calls);
            }
            message
        }
        Message::Tool {
            call_id,
            name,
            content,
        } => json!({
            "role": "tool", "tool_call_id": call_id, "name": name, "content": content,
        }),
    }
}

pub fn read(data: &Value) -> Result<Reply, Failure> {
    let message = &data["choices"][0]["message"];
    if !message.is_object() {
        return Err(Failure::new("LLM returned no message."));
    }
    let usage = &data["usage"];
    Ok(Reply {
        said: Said {
            text: message["content"].as_str().unwrap_or_default().to_owned(),
            tool_calls: message["tool_calls"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
            reasoning: Vec::new(),
        },
        tokens: Tokens::read(&usage["prompt_tokens"], &usage["completion_tokens"]),
    })
}
