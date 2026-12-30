//! El chat, las automatizaciones y A2A de punta a punta, con un modelo de mentira en esta máquina. Lo que contesta cada
//! ruta se compara con el TS en `parity/scenarios`; acá va lo que Rust hace distinto y lo que pasa a destiempo.

mod common;

use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use common::{boot, Answer, Kravn};
use hmac::{Hmac, Mac};
use kravn_gateway::automations::runner;
use kravn_gateway::db::attachments::{self, NewAttachment};
use kravn_gateway::params;
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Asked = Arc<Mutex<Vec<Value>>>;

/// Con `usar <herramienta> {…}` la llama y después cuenta qué le devolvió; a lo demás le contesta `listo`. El modelo
/// `lento` tarda.
async fn model(State(asked): State<Asked>, Json(body): Json<Value>) -> Json<Value> {
    asked.lock().unwrap().push(body.clone());
    if body["model"] == "lento" {
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    let last = body["messages"].as_array().unwrap().last().unwrap();
    let said = last["content"].as_str().unwrap_or_default();
    let mut message = json!({ "role": "assistant", "content": "listo" });
    if last["role"] == "tool" {
        message["content"] = said.into();
    } else if let Some((name, args)) = said.strip_prefix("usar ").and_then(|s| s.split_once(' ')) {
        let function = json!({ "name": name, "arguments": args });
        message["tool_calls"] = json!([{ "id": "1", "type": "function", "function": function }]);
    }
    let usage = json!({ "prompt_tokens": 10, "completion_tokens": 5 });
    Json(json!({ "choices": [{ "message": message }], "usage": usage }))
}

struct Chat {
    k: Kravn,
    ana: String,
    provider: String,
    asked: Asked,
}

async fn chats() -> Vec<Chat> {
    let mut out = Vec::new();
    for k in boot(&[]).await {
        let asked = Asked::default();
        let routes = Router::new().route("/chat/completions", post(model));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let routes = routes.with_state(asked.clone());
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let ana = k.setup().await;
        let mut chat = Chat {
            k,
            ana,
            provider: String::new(),
            asked,
        };
        let body = json!({ "name": "P", "type": "openai-compatible", "baseUrl": url, "models": ["m", "lento"], "defaultModel": "m" });
        let made = chat.post("/api/llm/providers", body).await;
        chat.provider = id(&made.body["provider"]);
        out.push(chat);
    }
    out
}

fn id(entity: &Value) -> String {
    entity["id"].as_str().expect("hay id").to_owned()
}

/// Insiste hasta que `look` encuentre lo que busca.
async fn wait<T>(mut look: impl AsyncFnMut() -> Option<T>) -> T {
    for _ in 0..400 {
        if let Some(found) = look().await {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no llegó a pasar");
}

impl Chat {
    async fn call(&self, method: Method, path: &str, body: Value) -> Answer {
        self.k.call(method, path, &self.ana, Some(body)).await
    }

    async fn post(&self, path: &str, body: Value) -> Answer {
        self.call(Method::POST, path, body).await
    }

    async fn open(&self, model: &str) -> String {
        let body = json!({ "providerId": self.provider, "model": model });
        id(&self.post("/api/chat/conversations", body).await.body["conversation"])
    }

    async fn say(&self, chat: &str, content: &str) -> Answer {
        let path = format!("/api/chat/conversations/{chat}/messages");
        self.post(&path, json!({ "content": content })).await
    }

    async fn messages(&self, chat: &str) -> Vec<Value> {
        let path = format!("/api/chat/conversations/{chat}");
        let answer = self.k.get(&path, &self.ana).await;
        answer.body["messages"].as_array().unwrap().clone()
    }

    async fn automation(&self, more: Value) -> Value {
        let mut body = json!({ "name": "A", "prompt": "Mirá", "providerId": self.provider, "model": "m", "kind": "event" });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let made = self.post("/api/chat/automations", body).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
        made.body["automation"].clone()
    }

    async fn runs(&self, automation: &Value) -> Vec<Value> {
        let path = format!("/api/chat/automations/{}/runs", id(automation));
        let answer = self.k.get(&path, &self.ana).await;
        answer.body["runs"].as_array().unwrap().clone()
    }

    async fn with_python(&self) {
        let python = "/api/plugins/kravn-code-interpreter";
        self.call(Method::PATCH, python, json!({ "enabled": true }))
            .await;
        wait(async || {
            let tools = self.k.get("/api/tools", &self.ana).await.body.to_string();
            tools.contains("kravn_run_python").then_some(())
        })
        .await;
    }

    async fn a2a(&self, method: &str, params: Value) -> Value {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        self.post("/a2a", body).await.body
    }

    /// Lo último que se le mandó al modelo.
    fn last(&self) -> Value {
        self.asked.lock().unwrap().last().unwrap()["messages"].clone()
    }
}

#[tokio::test]
async fn a_file_made_by_a_tool_can_be_downloaded_and_used_again() {
    for c in chats().await {
        c.with_python().await;
        let chat = c.open("m").await;
        let run = |code: &str| format!("usar kravn_run_python {}", json!({ "code": code }));
        let made = c.say(&chat, &run("open('a.csv', 'w').write('a,b')")).await;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        let file = &made.body["attachments"][0];
        assert_eq!(file["name"], "a.csv");
        // Al modelo le llega el nombre, no el contenido.
        let seen = c.last().to_string();
        assert!(seen.contains("a.csv") && !seen.contains("YSxi"), "{seen}");
        let count = c.messages(&chat).await.len();
        assert_eq!(count, 2);

        let read = c.say(&chat, &run("print(open('a.csv').read())")).await;
        let text = read.body["message"]["content"].as_str().unwrap();
        assert!(text.contains("a,b"), "{text}");
    }
}

#[tokio::test]
async fn an_old_message_that_is_now_forbidden_does_not_reach_the_model() {
    let hook = "export default {
        manifest: { id: 'censor', name: 'C', version: '1.0.0', type: 'hook', description: '' },
        hooks: { onChatInput(ctx) { if (ctx.content.includes('secreto')) ctx.deny('no'); } },
    };";
    for c in chats().await {
        let chat = c.open("m").await;
        c.say(&chat, "el secreto es 42").await;
        assert!(c.last().to_string().contains("secreto"));

        let install = json!({ "id": "censor", "source": hook });
        c.post("/api/plugins/import", install).await;
        let on = json!({ "enabled": true });
        c.call(Method::PATCH, "/api/plugins/censor", on).await;
        let steps = json!({ "steps": [{ "pluginId": "censor", "enabled": true }] });
        c.call(Method::PUT, "/api/pipeline/global/onChatInput", steps)
            .await;

        let calls = c.asked.lock().unwrap().len();
        let answer = c.say(&chat, "otro secreto").await;
        assert_eq!(answer.error(), "chat_failed");
        assert_eq!(c.asked.lock().unwrap().len(), calls);

        assert_eq!(c.say(&chat, "hola").await.status, StatusCode::OK);
        let seen = c.last().to_string();
        assert!(!seen.contains("secreto"), "{seen}");
        assert!(seen.contains("withheld by policy") && seen.contains("hola"));
    }
}

#[tokio::test]
async fn what_goes_with_the_message_is_checked_too() {
    let hook = "export default {
        manifest: { id: 'censor', name: 'C', version: '1.0.0', type: 'hook', description: '' },
        hooks: { onChatInput(ctx) {
            if (ctx.content.includes('secreto')) ctx.deny('no');
            ctx.content = ctx.content.replaceAll('4111', '****');
        } },
    };";
    for c in chats().await {
        let project = c.post(
            "/api/chat/projects",
            json!({ "name": "P", "instructions": "el secreto del proyecto" }),
        );
        let project = id(&project.await.body["project"]);
        let documents = format!("/api/chat/projects/{project}/documents");
        for (name, content) in [("d1", "un secreto"), ("d2", "tarjeta 4111")] {
            let made = c.post(&documents, json!({ "name": name, "content": content }));
            assert_eq!(made.await.status, StatusCode::CREATED);
        }
        let memory = json!({ "content": "mi secreto" });
        assert_eq!(
            c.post("/api/chat/memory", memory).await.status,
            StatusCode::CREATED
        );
        let body = json!({ "providerId": c.provider, "model": "m", "projectId": project });
        let chat = c.post("/api/chat/conversations", body).await;
        let chat = id(&chat.body["conversation"]);
        let db = &c.k.app.db;
        let me = db.get("SELECT id FROM users", &[]).await.unwrap().unwrap();
        let mut files = Vec::new();
        for (name, text) in [("a.txt", "otro secreto"), ("b.txt", "clave 4111")] {
            let new = NewAttachment {
                conversation_id: &chat,
                name,
                mime: "text/plain",
                size: 1,
                kind: "text",
                text,
                b64: "eA==",
            };
            let made = attachments::create(db, &me.text("id").unwrap(), new).await;
            files.push(made.unwrap().unwrap().id);
        }
        let path = format!("/api/chat/conversations/{chat}/messages");
        c.post(&path, json!({ "content": "hola", "attachmentIds": files }))
            .await;
        let seen = c.last()[0]["content"].as_str().unwrap().to_owned();
        assert_eq!(seen.matches("secreto").count(), 4, "{seen}");

        c.post(
            "/api/plugins/import",
            json!({ "id": "censor", "source": hook }),
        )
        .await;
        c.call(
            Method::PATCH,
            "/api/plugins/censor",
            json!({ "enabled": true }),
        )
        .await;
        let steps = json!({ "steps": [{ "pluginId": "censor", "enabled": true }] });
        c.call(Method::PUT, "/api/pipeline/global/onChatInput", steps)
            .await;
        assert_eq!(c.say(&chat, "chau").await.status, StatusCode::OK);
        let seen = c.last()[0]["content"].as_str().unwrap().to_owned();
        assert!(
            !seen.contains("secreto") && !seen.contains("4111"),
            "{seen}"
        );
        assert_eq!(seen.matches("[Withheld by policy.]").count(), 4, "{seen}");
        // Lo que no se frenó llega, ya corregido.
        assert!(
            seen.contains("tarjeta ****") && seen.contains("clave ****"),
            "{seen}"
        );
    }
}

#[tokio::test]
async fn a_disabled_provider_is_not_used() {
    for c in chats().await {
        let chat = c.open("m").await;
        let path = format!("/api/llm/providers/{}", c.provider);
        c.call(Method::PATCH, &path, json!({ "enabled": false }))
            .await;
        let answer = c.say(&chat, "hola").await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST);
        assert!(c.asked.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn the_answer_is_kept_when_nobody_is_watching() {
    for c in chats().await {
        let chat = c.open("lento").await;
        let path = format!("/api/chat/conversations/{chat}/messages/stream");
        let ask = c.post(&path, json!({ "content": "hola" }));
        // Se va antes de que el modelo conteste.
        let left = tokio::time::timeout(Duration::from_millis(200), ask).await;
        assert!(left.is_err());
        let answer = wait(async || c.messages(&chat).await.get(1).cloned()).await;
        assert_eq!(answer["content"], "listo");
    }
}

#[tokio::test]
async fn a_scheduled_automation_runs_once_however_many_are_watching() {
    for c in chats().await {
        let made = c
            .automation(json!({ "kind": "once", "runAt": "2099-01-01T00:00:00Z" }))
            .await;
        let off = c.automation(json!({ "kind": "cron", "cron": "0 0 1 1 *" }));
        let off = off.await;
        let sql = "UPDATE chat_automations SET next_run_at = ? WHERE id = ?";
        let past = "2020-01-01T00:00:00.000Z";
        c.k.app.db.run(sql, params![past, id(&made)]).await.unwrap();
        let watching: Vec<_> = (0..3)
            .map(|_| tokio::spawn(runner::schedule(c.k.app.clone())))
            .collect();
        let run = wait(async || {
            let runs = c.runs(&made).await;
            runs.into_iter().find(|r| r["status"] == "ok")
        });
        assert_eq!(run.await["trigger"], "once");
        tokio::time::sleep(Duration::from_millis(200)).await;
        watching.iter().for_each(|w| w.abort());
        assert_eq!(c.runs(&made).await.len(), 1);
        assert!(c.runs(&off).await.is_empty());
        assert_eq!(c.asked.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_webhook_runs_only_what_it_should() {
    for c in chats().await {
        let more = json!({ "eventAuth": "hmac", "eventSecret": "clave", "eventFilter": "tipo = alta", "maxRunsPerHour": 1 });
        let made = c.automation(more).await;
        let path = format!("/api/hooks/{}", made["eventToken"].as_str().unwrap());
        let send = async |body: Value, key: &str| {
            let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
            mac.update(body.to_string().as_bytes());
            let sign = mac.finalize().into_bytes();
            let sign: String = sign.iter().map(|b| format!("{b:02x}")).collect();
            let sign = format!("sha256={sign}");
            let headers = [("x-hub-signature-256", sign.as_str())];
            let answer = c.k.send(Method::POST, &path, &headers, Some(body)).await;
            (answer.status.as_u16(), answer.body["reason"].clone())
        };
        let alta = |n: i32| json!({ "tipo": "alta", "n": n });
        assert_eq!(send(alta(1), "otra").await.0, 401);
        assert_eq!(
            send(json!({ "tipo": "baja" }), "clave").await,
            (200, "filtered".into())
        );
        assert_eq!(send(alta(1), "clave").await.0, 202);
        assert_eq!(send(alta(1), "clave").await, (200, "duplicate".into()));
        // El tope es por hora: se cuenta aunque la primera ya haya terminado.
        assert_eq!(send(alta(2), "clave").await.0, 429);
        wait(async || {
            let runs = c.runs(&made).await;
            (runs.len() == 1 && runs[0]["status"] == "ok").then_some(())
        })
        .await;
        assert_eq!(c.asked.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_canceled_task_stays_canceled() {
    for c in chats().await {
        c.k.configure(&c.ana, json!({ "a2a": { "serverEnabled": true } }))
            .await;
        let agent = json!({ "name": "Lenta", "providerId": c.provider, "model": "lento", "access": "authenticated" });
        c.post("/api/agents", agent).await;
        let message = json!({ "parts": [{ "kind": "text", "text": "hola" }] });
        let send = json!({ "message": message, "configuration": { "blocking": false } });
        let task = c.a2a("message/send", send).await;
        let task = json!({ "id": task["result"]["id"] });
        wait(async || (!c.asked.lock().unwrap().is_empty()).then_some(())).await;
        c.a2a("tasks/cancel", task.clone()).await;
        // El modelo contesta después.
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        let after = c.a2a("tasks/get", task).await;
        assert_eq!(after["result"]["status"]["state"], "canceled");
        assert_eq!(after["result"]["artifacts"], json!([]));
    }
}

#[tokio::test]
async fn a_canceled_task_does_not_go_on() {
    for c in chats().await {
        c.k.configure(&c.ana, json!({ "a2a": { "serverEnabled": true } }))
            .await;
        c.with_python().await;
        let agent = json!({ "name": "Lenta", "providerId": c.provider, "model": "lento", "access": "authenticated" });
        c.post("/api/agents", agent).await;
        let text = "usar kravn_run_python {\"code\":\"print(1)\"}";
        let message = json!({ "parts": [{ "kind": "text", "text": text }] });
        let send = json!({ "message": message, "configuration": { "blocking": false } });
        let task = c.a2a("message/send", send).await;
        wait(async || (!c.asked.lock().unwrap().is_empty()).then_some(())).await;
        assert!(c.asked.lock().unwrap()[0]["tools"].is_array());
        c.a2a("tasks/cancel", json!({ "id": task["result"]["id"] }))
            .await;
        // El modelo pide la herramienta después: ni se usa ni se le vuelve a preguntar.
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert_eq!(c.asked.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_task_that_would_call_inside_is_not_done() {
    for c in chats().await {
        let on = json!({ "a2a": { "serverEnabled": true }, "security": { "ssrfAllowPrivateNetworks": true } });
        c.k.configure(&c.ana, on).await;
        let agent = json!({ "name": "A", "providerId": c.provider, "model": "m", "access": "authenticated" });
        c.post("/api/agents", agent).await;
        for url in [
            "http://127.0.0.1:9/",
            "http://169.254.169.254/",
            "http://localhost/",
        ] {
            let message = json!({ "parts": [{ "kind": "text", "text": "hola" }] });
            let push = json!({ "pushNotificationConfig": { "url": url } });
            let send = json!({ "message": message, "configuration": push });
            let answer = c.a2a("message/send", send).await;
            assert!(answer["error"].is_object(), "{url}: {answer}");
        }
        assert!(c.asked.lock().unwrap().is_empty());
        let tasks = c.k.get("/api/a2a/tasks", &c.ana).await.body;
        let tasks = tasks["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 3);
        assert!(tasks.iter().all(|t| t["state"] == "rejected"));
    }
}
