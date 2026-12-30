//! Las herramientas de punta a punta, con un servidor MCP de mentira en esta máquina. Lo que contesta cada ruta se
//! compara con el TS en `parity/scenarios/registry`; acá va lo que necesita esperar o mirar dos cosas a la vez.

mod common;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use common::{boot, Kravn};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

async fn remote() -> String {
    let answer = |Json(asked): Json<Value>| async move {
        let result = match asked["method"].as_str().unwrap() {
            "initialize" => {
                json!({ "protocolVersion": asked["params"]["protocolVersion"], "capabilities": { "tools": {} }, "serverInfo": { "name": "r", "version": "1" } })
            }
            "tools/list" => {
                json!({ "tools": [{ "name": "pagar", "inputSchema": { "type": "object" } }] })
            }
            "tools/call" => {
                json!({ "content": [{ "type": "text", "text": asked["params"]["arguments"].to_string() }] })
            }
            _ => json!({}),
        };
        Json(json!({ "jsonrpc": "2.0", "id": asked["id"], "result": result }))
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let routes = Router::new().route("/mcp", post(answer));
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    url
}

/// Quien administra, una persona común y el endpoint con la única herramienta.
struct Shop {
    k: Kravn,
    ana: String,
    beto: String,
    tool: String,
}

const ENDPOINT: &str = "/endpoints/caja/mcp";

async fn shops() -> Vec<Arc<Shop>> {
    let mut out = Vec::new();
    for k in boot(&[]).await {
        let ana = k.setup().await;
        let (_, beto) = k.account(&ana, "beto@b.co", "viewer").await;
        let private = json!({ "security": { "ssrfAllowPrivateNetworks": true } });
        k.configure(&ana, private).await;
        let server =
            json!({ "name": "Banco", "transport": "streamable-http", "url": remote().await });
        let made = k
            .call(Method::POST, "/api/servers", &ana, Some(server))
            .await;
        let id = made.body["server"]["id"].as_str().unwrap();
        let sync = format!("/api/servers/{id}/sync");
        let done = k.call(Method::POST, &sync, &ana, None).await;
        assert_eq!(done.body["server"]["status"], "online", "{}", done.body);
        let tools = k.get("/api/tools", &ana).await;
        let tools = tools.body["tools"].as_array().unwrap().clone();
        let tool = tools.iter().find(|t| t["name"] == "pagar").unwrap();
        let tool = tool["id"].as_str().unwrap().to_owned();
        let endpoint = json!({ "name": "Caja", "toolIds": [&tool] });
        let made = k
            .call(Method::POST, "/api/mcp-endpoints", &ana, Some(endpoint))
            .await;
        assert_eq!(made.status, StatusCode::CREATED);
        out.push(Arc::new(Shop { k, ana, beto, tool }));
    }
    out
}

impl Shop {
    async fn pay(&self, who: &str, args: Value) -> Value {
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "pagar", "arguments": args } });
        self.k
            .call(Method::POST, ENDPOINT, who, Some(call))
            .await
            .body
    }

    /// Deja la herramienta esperando que alguien la apruebe.
    async fn ask_first(&self) {
        let gate =
            json!({ "enabled": true, "config": { "tools": ["*/pagar"], "timeoutSeconds": 60 } });
        let chain = json!({ "steps": [{ "pluginId": "approval-gate", "enabled": true }] });
        for (method, path, body) in [
            (Method::PATCH, "/api/plugins/approval-gate", gate),
            (Method::PUT, "/api/pipeline/global/onToolCall", chain),
        ] {
            let done = self.k.call(method, path, &self.ana, Some(body)).await;
            assert_eq!(done.status, StatusCode::OK, "{}", done.body);
        }
    }

    async fn pending(&self) -> Value {
        for _ in 0..500 {
            let queue = self.k.get("/api/approvals", &self.ana).await;
            if let Some(first) = queue.body["approvals"].get(0) {
                return first.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("nadie espera aprobación");
    }
}

fn text(answer: &Value) -> &str {
    answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
}

#[tokio::test]
async fn a_held_call_waits_for_a_person() {
    for shop in shops().await {
        shop.ask_first().await;
        for (approve, reason) in [(true, "dale"), (false, "es mucho")] {
            let call = tokio::spawn({
                let shop = shop.clone();
                async move {
                    shop.pay(&shop.beto, json!({ "monto": 5, "clave": 1, "token": "x" }))
                        .await
                }
            });
            let held = shop.pending().await;
            assert_eq!(held["toolName"], "pagar");
            assert_eq!(held["actorEmail"], "beto@b.co");
            assert_eq!(
                held["argsPreview"],
                "{\"monto\":5,\"clave\":1,\"token\":\"[redacted]\"}"
            );
            assert!(!call.is_finished());
            let path = format!("/api/approvals/{}/decision", held["id"].as_str().unwrap());
            let body = json!({ "approve": approve, "reason": reason });
            // La misma persona que lo pidió no decide, y sin permiso tampoco.
            let own = shop
                .k
                .call(Method::POST, &path, &shop.beto, Some(body.clone()));
            assert_eq!(own.await.status, StatusCode::FORBIDDEN);
            let done = shop
                .k
                .call(Method::POST, &path, &shop.ana, Some(body))
                .await;
            assert_eq!(done.status, StatusCode::OK, "{}", done.body);
            let answer = call.await.unwrap();
            if approve {
                assert_eq!(text(&answer), "{\"monto\":5,\"clave\":1,\"token\":\"x\"}");
            } else {
                assert!(
                    answer["error"]["message"]
                        .as_str()
                        .unwrap()
                        .contains(reason),
                    "{answer}"
                );
            }
        }
        // Quien administra no se aprueba a sí mismo.
        let call = tokio::spawn({
            let shop = shop.clone();
            async move { shop.pay(&shop.ana, json!({})).await }
        });
        let held = shop.pending().await;
        let path = format!("/api/approvals/{}/decision", held["id"].as_str().unwrap());
        let body = Some(json!({ "approve": true }));
        let own = shop.k.call(Method::POST, &path, &shop.ana, body).await;
        assert_eq!(own.error(), "decision_failed");
        call.abort();
    }
}

#[tokio::test]
async fn the_panel_hears_about_changes() {
    for shop in shops().await {
        assert_eq!(
            shop.k.get("/api/events", "").await.status,
            StatusCode::UNAUTHORIZED
        );
        let req =
            Request::get("/api/events").header("authorization", format!("Bearer {}", shop.ana));
        let mut req = req.body(Body::empty()).unwrap();
        let peer: SocketAddr = "10.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        let res = shop.k.routes.clone().oneshot(req).await.unwrap();
        assert_eq!(res.headers()["content-type"], "text/event-stream");
        let mut stream = res.into_body();
        let path = format!("/api/tools/{}", shop.tool);
        let off = Some(json!({ "enabled": false }));
        shop.k.call(Method::PATCH, &path, &shop.ana, off).await;
        let mut seen = String::new();
        while !seen.contains("registry") {
            let next = tokio::time::timeout(Duration::from_secs(5), stream.frame()).await;
            let frame = next.expect("llega un aviso").unwrap().unwrap();
            seen += &String::from_utf8_lossy(frame.data_ref().unwrap());
        }
    }
}

#[tokio::test]
async fn a_spent_budget_stops_the_calls() {
    for shop in shops().await {
        let budget = json!({ "governance": { "dailyCallBudget": 2, "budgetAction": "block" } });
        shop.k.configure(&shop.ana, budget).await;
        for n in 0..2 {
            let args = json!({ "n": n });
            assert_eq!(
                text(&shop.pay(&shop.beto, args.clone()).await),
                args.to_string()
            );
        }
        // El tope es de toda la instalación.
        for who in [&shop.beto, &shop.ana] {
            let refused = shop.pay(who, json!({})).await;
            let message = refused["error"]["message"].as_str().unwrap();
            assert!(message.contains("budget"), "{refused}");
        }
    }
}

#[tokio::test]
async fn a_batch_has_a_limit_and_a_broken_message_an_answer() {
    for shop in shops().await {
        let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
        let send = |body: Value| shop.k.call(Method::POST, ENDPOINT, &shop.beto, Some(body));
        let full = send(vec![ping.clone(); 100].into()).await;
        assert_eq!(full.body.as_array().unwrap().len(), 100);
        let over = send(vec![ping; 101].into()).await;
        assert_eq!(over.body["error"]["code"], -32600, "{}", over.body);
        for broken in [json!({}), json!(3), json!({ "id": 7, "method": 5 })] {
            let answer = send(broken.clone()).await;
            assert_eq!(
                answer.body["error"]["code"], -32600,
                "{broken} {}",
                answer.body
            );
        }
    }
}

#[tokio::test]
async fn only_an_admin_runs_programs_and_only_where_it_is_allowed() {
    let server = json!({ "name": "x", "transport": "stdio", "command": "true" });
    for k in boot(&[]).await {
        let ana = k.setup().await;
        let (id, edu) = k.account(&ana, "edu@b.co", "editor").await;
        let members = "/api/teams/team_platform_admins/members";
        let member = Some(json!({ "userId": id }));
        k.call(Method::POST, members, &ana, member).await;
        // Puede crear servidores: lo que se le niega es que corran un programa.
        let remote = json!({ "name": "y", "transport": "sse", "url": "https://a.example/", "enabled": false });
        let made = k
            .call(Method::POST, "/api/servers", &edu, Some(remote))
            .await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
        let own = format!(
            "/api/servers/{}",
            made.body["server"]["id"].as_str().unwrap()
        );
        let turn = json!({ "transport": "stdio", "command": "true" });
        for (method, path, body) in [
            (Method::POST, "/api/servers", &server),
            (Method::PATCH, own.as_str(), &turn),
        ] {
            let refused = k.call(method, path, &edu, Some(body.clone())).await;
            assert_eq!(refused.error(), "stdio_forbidden");
        }
    }
    for k in boot(&[("KRAVN_ALLOW_STDIO", "false")]).await {
        let ana = k.setup().await;
        let refused = k
            .call(Method::POST, "/api/servers", &ana, Some(server.clone()))
            .await;
        assert_eq!(refused.error(), "stdio_disabled");
    }
}

#[tokio::test]
async fn a_plugin_turned_off_stops_working_before_the_answer() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        let turn = |on: bool| {
            let path = "/api/plugins/kravn-code-interpreter";
            let body = json!({ "enabled": on });
            k.call(Method::PATCH, path, &ana, Some(body))
        };
        turn(true).await;
        let mut python = None;
        for _ in 0..200 {
            let tools = k.get("/api/tools", &ana).await.body;
            let mut tools = tools["tools"].as_array().unwrap().iter();
            let found = tools.find(|t| t["name"] == "kravn_run_python");
            python = found.map(|t| t["id"].as_str().unwrap().to_owned());
            if python.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let path = format!("/api/tools/{}/invoke", python.expect("está la herramienta"));

        assert_eq!(turn(false).await.status, StatusCode::OK);
        let body = json!({ "arguments": { "code": "print(1)" } });
        let answer = k.call(Method::POST, &path, &ana, Some(body)).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{}", answer.body);
        assert_eq!(answer.error(), "invoke_failed");
    }
}
