//! El cliente contra lo que hizo el TS con cada proveedor. Los casos quedaron grabados en `fixtures/llm.json`.

use super::*;
use crate::outbound::Outbound;
use crate::plugins::api::Live;
use crate::plugins::replay::{check, Canned};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use crate::settings::Settings;
use async_trait::async_trait;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn provider(config: &Value) -> Provider {
    let text = |name: &str| config[name].as_str().unwrap_or_default().to_owned();
    Provider {
        id: "p".into(),
        name: "P".into(),
        kind: serde_json::from_value(config["type"].clone()).unwrap(),
        base_url: text("baseUrl"),
        api_key_set: true,
        api_key: text("apiKey"),
        default_model: text("defaultModel"),
        models: serde_json::from_value(config["models"].clone()).unwrap_or_default(),
        enabled: true,
        status: "unknown".into(),
        last_error: String::new(),
        last_tested_at: None,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

fn message(from: &Value) -> Message {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    match from["role"].as_str().unwrap() {
        "system" => Message::System(text(&from["content"])),
        "user" => match from["content"].as_array() {
            None => Message::User {
                text: text(&from["content"]),
                images: Vec::new(),
            },
            Some(blocks) => Message::User {
                text: text(&blocks[0]["text"]),
                images: blocks[1..]
                    .iter()
                    .map(|b| Image {
                        mime: text(&b["mime"]),
                        b64: text(&b["b64"]),
                    })
                    .collect(),
            },
        },
        "assistant" => Message::Assistant(Said {
            text: text(&from["content"]),
            tool_calls: list(&from["tool_calls"]),
            reasoning: list(&from["reasoning"]),
        }),
        _ => Message::Tool {
            call_id: text(&from["tool_call_id"]),
            name: text(&from["name"]),
            content: text(&from["content"]),
        },
    }
}

fn tool(from: &Value) -> Tool {
    let function = &from["function"];
    Tool {
        name: function["name"].as_str().unwrap().into(),
        description: function["description"].as_str().unwrap_or_default().into(),
        parameters: function["parameters"].clone(),
    }
}

/// El cliente vestido de plugin, para usar el mismo repetidor de grabaciones.
struct Recorded(Models);

#[async_trait]
impl Server for Recorded {
    fn definition(&self) -> &Definition {
        unreachable!("no es un plugin de verdad")
    }

    async fn call(
        &self,
        tool_name: &str,
        args: &Args,
        config: &Config,
        _: &Call,
    ) -> Result<ToolResult> {
        let provider = provider(&Value::Object(config.clone()));
        let model = args.get("model").and_then(Value::as_str).unwrap_or("");
        let result = match tool_name {
            "complete" => {
                let messages: Vec<_> = args["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(message)
                    .collect();
                let tools: Vec<_> = args["tools"].as_array().unwrap().iter().map(tool).collect();
                let prompt = Prompt {
                    model,
                    messages: &messages,
                    tools: &tools,
                    web_search: args["webSearch"] == true,
                };
                match self.0.complete(&provider, &prompt).await {
                    Ok(Reply { said, tokens }) => json!({
                        "text": said.text, "toolCalls": said.tool_calls, "reasoning": said.reasoning,
                        "tokens": { "input": tokens.input, "output": tokens.output },
                    }),
                    Err(e) => json!({ "error": e.message, "contextOverflow": e.context_overflow }),
                }
            }
            "test" => {
                let result = self.0.test(&provider, model).await?;
                json!({ "ok": result.ok, "model": result.model, "message": result.message })
            }
            _ => json!(self.0.discover(&provider).await?),
        };
        Ok(ToolResult::text(js::stringify(&result)))
    }
}

#[tokio::test]
async fn every_provider_is_spoken_to_like_the_ts() {
    check(include_str!("../../tests/fixtures/llm.json"), |host| {
        Box::new(Recorded(Models::new(host, Encryptor::new("s"))))
    })
    .await;
}

const KEY: &str = "clave-secreta/1";

fn hello() -> Vec<Message> {
    vec![Message::User {
        text: "Hola".into(),
        images: Vec::new(),
    }]
}

async fn say(models: &Models, provider: &Provider) -> Result<Reply, Failure> {
    let prompt = Prompt {
        model: "m",
        messages: &hello(),
        tools: &[],
        web_search: false,
    };
    models.complete(provider, &prompt).await
}

#[tokio::test]
async fn the_key_never_comes_back_in_an_error() {
    let encryptor = Encryptor::new("s");
    let host = Canned::new(|_| {
        (
            422,
            r#"{"message":"clave-secreta/1 no sirve, clave-secreta%2F1"}"#.into(),
        )
    });
    let models = Models::new(host, encryptor.clone());
    for kind in ["openai", "anthropic", "gemini", "azure-openai", "ollama"] {
        let mut provider = provider(&json!({ "type": kind, "baseUrl": "http://x" }));
        provider.api_key = encryptor.encrypt(KEY).unwrap();
        let said = say(&models, &provider).await.unwrap_err().message;
        let tested = models.test(&provider, "m").await.unwrap().message;
        let found = models.discover(&provider).await.unwrap().message;
        for text in [said, tested] {
            assert!(text.contains("[redacted] no sirve, [redacted]"), "{text}");
        }
        assert!(!found.contains("clave-secreta"), "{found}");
    }
}

#[tokio::test]
async fn a_key_it_cannot_read_is_an_error_and_not_an_empty_key() {
    let models = Models::new(
        Canned::new(|_| panic!("no debía pedir nada")),
        Encryptor::new("s"),
    );
    let mut provider = provider(&json!({ "type": "openai" }));
    provider.api_key = Encryptor::new("otra").encrypt(KEY).unwrap();
    assert!(say(&models, &provider).await.is_err());
    assert!(models.test(&provider, "m").await.is_err());
    assert!(models.discover(&provider).await.is_err());
}

#[tokio::test]
async fn a_model_cannot_climb_the_address() {
    let models = Models::new(
        Canned::new(|_| panic!("no debía pedir nada")),
        Encryptor::new("s"),
    );
    let provider = provider(&json!({ "type": "azure-openai", "baseUrl": "http://x" }));
    let result = models.test(&provider, "..").await.unwrap();
    assert!(
        !result.ok && result.message.contains("Invalid name"),
        "{}",
        result.message
    );
}

/// Un proveedor que contesta lo que le digan y se queda con la conexión abierta. Avisa cuando se la cortan.
async fn stalled(answer: String) -> (String, tokio::sync::oneshot::Receiver<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (closed, wait) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        let _ = socket.read(&mut buffer).await;
        let _ = socket.write_all(answer.as_bytes()).await;
        while matches!(socket.read(&mut buffer).await, Ok(n) if n > 0) {}
        let _ = closed.send(());
    });
    (base, wait)
}

async fn live() -> Models {
    let db = crate::db::testing::stores().await.remove(0);
    let settings = Arc::new(Settings::load(db).await.unwrap());
    let host = Live(Arc::new(Outbound::new(settings)));
    Models::new(Arc::new(host), Encryptor::new("s"))
}

fn at(base: String) -> Provider {
    provider(&json!({ "type": "ollama", "baseUrl": base, "apiKey": KEY }))
}

const HEAD: &str = "HTTP/1.1 200 OK\r\ncontent-length: 100000000\r\n\r\n";

#[tokio::test]
async fn an_answer_that_never_ends_is_cut() {
    let (base, _) = stalled(format!("{HEAD}{{")).await;
    let access = Access::new(ProviderType::Ollama, &base, "");
    let mut request = access.request("GET", "/models");
    request.timeout = Duration::from_millis(200);
    let models = live().await;
    let started = Instant::now();
    let why = access.send(&*models.host, request).await.unwrap_err();
    assert_eq!(why, "the request timed out");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn an_answer_too_big_is_refused() {
    let (base, _) = stalled(format!("{HEAD}{}", "x".repeat(10_500_000))).await;
    let failure = say(&live().await, &at(base)).await.unwrap_err();
    assert!(failure.message.contains("larger than"), "{failure}");
}

#[tokio::test]
async fn a_turn_that_is_dropped_hangs_up() {
    let (base, closed) = stalled(HEAD.into()).await;
    let (models, provider) = (live().await, at(base));
    let turn = tokio::time::timeout(Duration::from_millis(300), say(&models, &provider));
    assert!(turn.await.is_err());
    tokio::time::timeout(Duration::from_secs(5), closed)
        .await
        .expect("cortó")
        .unwrap();
}

#[tokio::test]
async fn a_provider_that_is_down_is_explained() {
    let failure = say(&live().await, &at("http://127.0.0.1:1".into()))
        .await
        .unwrap_err();
    assert!(
        failure
            .message
            .starts_with("Could not reach the AI provider: "),
        "{failure}"
    );
    assert!(!failure.message.contains("127.0.0.1") && !failure.context_overflow);
}
