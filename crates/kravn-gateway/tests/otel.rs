//! Las trazas, con el programa de verdad y un colector de mentira en esta máquina.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::Router;
use kravn_gateway::{config::Env, db::Store, params};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};

#[derive(Default)]
struct Received {
    /// Dirección, encabezados y cuerpo de cada envío aceptado.
    posts: Vec<(String, HeaderMap, Value)>,
    /// Cuántos envíos rechazar antes de aceptar.
    busy: usize,
}

type Shared = Arc<Mutex<Received>>;

async fn receive(
    State(shared): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
    body: String,
) -> StatusCode {
    let mut received = shared.lock().unwrap();
    if received.busy > 0 {
        received.busy -= 1;
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    let body = serde_json::from_str(&body).unwrap();
    received.posts.push((uri.to_string(), headers, body));
    StatusCode::OK
}

async fn collector() -> (String, Shared) {
    let shared = Shared::default();
    let routes = Router::new().fallback(receive).with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async { axum::serve(listener, routes).await });
    (base, shared)
}

struct Kravn {
    process: Child,
    base: String,
    http: reqwest::Client,
    _dir: tempfile::TempDir,
}

impl Kravn {
    /// Con una herramienta de un servidor que no contesta.
    async fn boot(vars: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let free = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let mut all: HashMap<String, String> = HashMap::from([
            ("HOST".into(), "127.0.0.1".into()),
            ("PORT".into(), port.to_string()),
            ("KRAVN_DATA_DIR".into(), dir.path().display().to_string()),
        ]);
        all.extend(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let db = Store::open(&Env::load(&all).unwrap().database)
            .await
            .unwrap();
        let sql = "INSERT INTO servers (id, name, slug, description, transport, url, command, args, env, headers, auth_type, auth_value, enabled, status, last_error, created_at, updated_at) VALUES ('srv', 'S', 's', '', 'http', 'http://127.0.0.1:1/mcp?key=s3creta-url', '', '[]', '{}', '{}', 'none', '', 1, 'unknown', '', '', '')";
        db.run(sql, params![]).await.unwrap();
        let sql = "INSERT INTO tools (id, server_id, name, description, input_schema, enabled, created_at, updated_at) VALUES ('tool', 'srv', 'buscar', '', '{}', 1, '', '')";
        db.run(sql, params![]).await.unwrap();
        db.close().await;
        let process = Command::new(env!("CARGO_BIN_EXE_kravn-gateway"))
            .env_clear()
            .envs(&all)
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let kravn = Self {
            process,
            base: format!("http://127.0.0.1:{port}"),
            http: reqwest::Client::new(),
            _dir: dir,
        };
        for _ in 0..200 {
            let ready = kravn.http.get(format!("{}/healthz", kravn.base));
            if ready.send().await.is_ok() {
                return kravn;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no arrancó");
    }

    async fn post(&self, path: &str, token: &str, body: Value) -> (u16, Value) {
        let request = self.http.post(format!("{}{path}", self.base));
        let request = request
            .bearer_auth(token)
            .header("cookie", "s=s3creta-cookie");
        let res = request.json(&body).send().await.unwrap();
        let status = res.status().as_u16();
        (status, res.json().await.unwrap_or_default())
    }

    async fn stop(mut self) -> Duration {
        let start = Instant::now();
        let pid = self.process.id().unwrap().to_string();
        let killed = Command::new("kill").args(["-TERM", &pid]).status().await;
        assert!(killed.unwrap().success());
        assert!(self.process.wait().await.unwrap().success());
        start.elapsed()
    }
}

fn attribute<'a>(span: &'a Value, key: &str) -> &'a Value {
    let mut all = span["attributes"].as_array().unwrap().iter();
    all.find(|a| a["key"] == key)
        .map_or(&Value::Null, |a| &a["value"])
}

#[tokio::test]
async fn requests_and_tools_are_traced_without_their_secrets() {
    let (base, received) = collector().await;
    // El primer envío se rechaza: hay que insistir.
    received.lock().unwrap().busy = 1;
    let kravn = Kravn::boot(&[
        ("KRAVN_OTEL_ENABLED", "true"),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &base),
        ("OTEL_EXPORTER_OTLP_HEADERS", "x-key=clave%20uno"),
        ("OTEL_SERVICE_NAME", "kravn-prueba"),
    ])
    .await;
    let setup = json!({ "email": "ana@example.com", "password": "s3creta-larga" });
    let (_, answer) = kravn.post("/api/setup", "", setup).await;
    let token = answer["token"].as_str().unwrap();
    let args = json!({ "arguments": { "q": "s3creta-dato" } });
    let (status, _) = kravn.post("/api/tools/tool/invoke", token, args).await;
    assert_eq!(status, 400);
    kravn
        .post("/api/hooks/s3creta-ruta?t=s3creta-consulta", "", json!({}))
        .await;
    kravn.post("/api/s3creta", "", json!({})).await;
    let provider = json!({ "name": "P", "type": "openai-compatible", "baseUrl": "http://127.0.0.1:1", "apiKey": "s3creta-clave" });
    let (_, answer) = kravn.post("/api/llm/providers", token, provider).await;
    let chat = json!({ "providerId": answer["provider"]["id"], "model": "gpt" });
    let (_, answer) = kravn.post("/api/chat/conversations", token, chat).await;
    let id = answer["conversation"]["id"].as_str().unwrap();
    let path = format!("/api/chat/conversations/{id}/messages");
    let question = json!({ "content": "s3creta-pregunta" });
    assert_eq!(kravn.post(&path, token, question).await.0, 400);
    assert!(kravn.stop().await < Duration::from_secs(5));

    let received = received.lock().unwrap();
    let mut spans = Vec::new();
    for (path, headers, body) in &received.posts {
        assert_eq!(path, "/v1/traces");
        assert_eq!(headers["x-key"], "clave uno");
        assert_eq!(headers["content-type"], "application/json");
        let resource = &body["resourceSpans"][0]["resource"];
        assert_eq!(
            attribute(resource, "service.name")["stringValue"],
            "kravn-prueba"
        );
        let text = body.to_string();
        assert!(!text.contains("s3creta") && !text.contains(token), "{text}");
        let sent = &body["resourceSpans"][0]["scopeSpans"][0]["spans"];
        spans.extend(sent.as_array().unwrap().clone());
    }
    let named = |name: &str| spans.iter().find(|s| s["name"] == name).unwrap();
    let request = named("POST /api/tools/{id}/invoke");
    assert_eq!(request["kind"], 2);
    assert_eq!(
        attribute(request, "http.response.status_code")["intValue"],
        "400"
    );
    assert_eq!(
        attribute(request, "http.route")["stringValue"],
        "/api/tools/{id}/invoke"
    );
    assert_eq!(request["traceId"].as_str().unwrap().len(), 32);
    assert_eq!(request["parentSpanId"], Value::Null);

    // La herramienta cuelga del pedido que la llamó.
    let tool = named("mcp.tool buscar");
    assert_eq!(tool["traceId"], request["traceId"]);
    assert_eq!(tool["parentSpanId"], request["spanId"]);
    assert_eq!(tool["status"], json!({ "code": 2 }));
    assert_eq!(attribute(tool, "mcp.server.id")["stringValue"], "srv");
    let nanos = |s: &Value, key: &str| s[key].as_str().unwrap().parse::<u128>().unwrap();
    assert!(nanos(request, "startTimeUnixNano") <= nanos(tool, "startTimeUnixNano"));
    assert!(nanos(tool, "endTimeUnixNano") <= nanos(request, "endTimeUnixNano"));
    named("POST /api/hooks/{token}");
    named("POST unmatched");

    let model = named("llm.chat openai-compatible");
    let request = named("POST /api/chat/conversations/{id}/messages");
    assert_eq!(model["parentSpanId"], request["spanId"]);
    assert_eq!(model["status"], json!({ "code": 2 }));
    assert_eq!(attribute(model, "llm.model")["stringValue"], "gpt");
}

#[tokio::test]
async fn a_collector_that_hangs_does_not_hold_the_shutdown() {
    // Acepta la conexión y nunca contesta.
    let hung = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", hung.local_addr().unwrap());
    let kravn = Kravn::boot(&[
        ("KRAVN_OTEL_ENABLED", "true"),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &base),
    ])
    .await;
    let took = kravn.stop().await;
    assert!(took < Duration::from_secs(8), "{took:?}");
}

#[tokio::test]
async fn nothing_is_sent_unless_asked() {
    let (base, received) = collector().await;
    let kravn = Kravn::boot(&[("OTEL_EXPORTER_OTLP_ENDPOINT", &base)]).await;
    kravn.stop().await;
    assert!(received.lock().unwrap().posts.is_empty());
}
