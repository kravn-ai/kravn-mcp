//! Rutas que ningún otro archivo prueba: que cada una haga lo suyo, que se vea al volver a leer, y a quién no deja
//! pasar.

mod common;

use axum::http::{header, Method};
use axum::routing::post;
use axum::{Json, Router};
use common::{boot, Answer, Kravn};
use serde_json::{json, Value};
use std::time::Duration;

const GET: Method = Method::GET;
const POST: Method = Method::POST;
const PUT: Method = Method::PUT;
const PATCH: Method = Method::PATCH;
const DELETE: Method = Method::DELETE;

const PUBLIC_URL: &str = "https://kravn.example";
const DENY_LIST: &str = "deny-list-filter";

/// Un servidor MCP con dos herramientas y un modelo que a todo contesta `listo`, los dos en esta máquina.
async fn remote() -> String {
    let mcp = |Json(asked): Json<Value>| async move {
        let tool = |name: &str| json!({ "name": name, "inputSchema": { "type": "object" } });
        let result = match asked["method"].as_str().unwrap() {
            "initialize" => {
                json!({ "protocolVersion": asked["params"]["protocolVersion"], "capabilities": { "tools": {} }, "serverInfo": { "name": "r", "version": "1" } })
            }
            "tools/list" => json!({ "tools": [tool("pagar"), tool("borrar")] }),
            "tools/call" => {
                json!({ "content": [{ "type": "text", "text": asked["params"]["arguments"].to_string() }] })
            }
            _ => json!({}),
        };
        Json(json!({ "jsonrpc": "2.0", "id": asked["id"], "result": result }))
    };
    let model = |Json(_): Json<Value>| async {
        let message = json!({ "role": "assistant", "content": "listo" });
        let usage = json!({ "prompt_tokens": 1, "completion_tokens": 1 });
        Json(json!({ "choices": [{ "message": message }], "usage": usage }))
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let routes = Router::new()
        .route("/mcp", post(mcp))
        .route("/chat/completions", post(model));
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    url
}

/// Ana administra. Edu (editor) y Vera (lectora) entran a la consola; Beto no.
struct World {
    k: Kravn,
    ana: String,
    edu: String,
    vera: String,
    beto: String,
    beto_id: String,
}

async fn worlds() -> Vec<World> {
    let mut out = Vec::new();
    for k in boot(&[("KRAVN_PUBLIC_URL", PUBLIC_URL)]).await {
        let ana = k.setup().await;
        let private = json!({ "security": { "ssrfAllowPrivateNetworks": true } });
        k.configure(&ana, private).await;
        let (edu_id, edu) = k.account(&ana, "edu@b.co", "editor").await;
        let (vera_id, vera) = k.account(&ana, "vera@b.co", "viewer").await;
        let (beto_id, beto) = k.account(&ana, "beto@b.co", "viewer").await;
        let w = World {
            k,
            ana,
            edu,
            vera,
            beto,
            beto_id,
        };
        for id in [edu_id, vera_id] {
            let members = "/api/teams/team_platform_admins/members";
            w.ok(POST, members, json!({ "userId": id })).await;
        }
        out.push(w);
    }
    out
}

fn id(entity: &Value) -> String {
    entity["id"].as_str().expect("hay id").to_owned()
}

/// Lo que se ve de una respuesta: el estado y el código del error.
fn why(answer: &Answer) -> (u16, &str) {
    (answer.status.as_u16(), answer.error())
}

/// El código para quien no entra a la consola.
const OUTSIDE: &str = "not_platform_admin";
const INVALID: (u16, &str) = (400, "validation");
const MISSING: (u16, &str) = (404, "not_found");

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

impl World {
    async fn call(&self, who: &str, method: Method, path: &str, body: Value) -> Answer {
        self.k.call(method, path, who, Some(body)).await
    }

    /// Un pedido de Ana que tiene que salir bien. Devuelve el cuerpo.
    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let label = format!("{method} {path}");
        let answer = self.call(&self.ana, method, path, body).await;
        assert!(answer.status.is_success(), "{label}: {}", answer.body);
        answer.body
    }

    async fn read(&self, path: &str) -> Value {
        let answer = self.k.get(path, &self.ana).await;
        assert_eq!(answer.status, 200, "{path}: {}", answer.body);
        answer.body
    }

    /// Sin sesión da 401, y a cada uno de `refused`, un 403 con ese código.
    async fn guarded(&self, method: Method, path: &str, body: Value, refused: &[(&str, &str)]) {
        let nobody = self.k.send(method.clone(), path, &[], Some(body.clone()));
        assert_eq!(nobody.await.status, 401, "{method} {path}");
        for (who, code) in refused {
            let answer = self.call(who, method.clone(), path, body.clone()).await;
            assert_eq!(why(&answer), (403, *code), "{method} {path}");
        }
    }

    /// Un servidor remoto ya conectado, y los id de `pagar` y `borrar`.
    async fn server(&self) -> (String, [String; 2]) {
        let url = format!("{}/mcp", remote().await);
        let body = json!({ "name": "Banco", "transport": "streamable-http", "url": url });
        let server = id(&self.ok(POST, "/api/servers", body).await["server"]);
        let sync = format!("/api/servers/{server}/sync");
        let done = self.ok(POST, &sync, Value::Null).await;
        assert_eq!(done["server"]["status"], "online", "{done}");
        let tools = self.read("/api/tools").await;
        let tool = |name: &str| {
            let all = tools["tools"].as_array().unwrap();
            id(all.iter().find(|t| t["name"] == name).unwrap())
        };
        (server, [tool("pagar"), tool("borrar")])
    }

    async fn endpoint(&self, body: Value) -> Value {
        self.ok(POST, "/api/mcp-endpoints", body).await["mcpEndpoint"].take()
    }

    /// El endpoint como lo muestra la lista. Nulo si no está.
    async fn listed(&self, id: &str) -> Value {
        let list = self.read("/api/mcp-endpoints").await;
        let all = list["mcpEndpoints"].as_array().unwrap();
        let found = all.iter().find(|e| e["id"] == id);
        found.cloned().unwrap_or_default()
    }

    async fn provider(&self, url: &str) -> String {
        let body = json!({ "name": "P", "type": "openai-compatible", "baseUrl": url, "models": ["m"], "defaultModel": "m" });
        id(&self.ok(POST, "/api/llm/providers", body).await["provider"])
    }
}

// ─── A2A y auditoría ───

#[tokio::test]
async fn the_console_previews_the_a2a_card_even_before_it_is_published() {
    for w in worlds().await {
        let hidden = json!({ "name": "Caja", "access": "restricted" });
        w.endpoint(hidden).await;
        let off = json!({ "a2a": { "serverEnabled": false, "exposeEndpoints": true } });
        w.k.configure(&w.ana, off).await;
        let seen = w.read("/api/a2a/card").await;
        assert_eq!(seen["enabled"], false);
        assert_eq!(seen["card"]["url"], format!("{PUBLIC_URL}/a2a"));
        assert!(seen["card"]["skills"].to_string().contains("Caja"));
        let public = "/.well-known/agent-card.json";
        assert_eq!(w.k.send(GET, public, &[], None).await.status, 404);

        // Publicada, afuera no se ve lo restringido.
        let on = json!({ "a2a": { "serverEnabled": true } });
        w.k.configure(&w.ana, on).await;
        assert_eq!(w.read("/api/a2a/card").await["enabled"], true);
        let public = w.k.send(GET, public, &[], None).await;
        assert_eq!(public.body["skills"], json!([]));
        assert_eq!(w.k.get("/api/a2a/card", &w.vera).await.status, 200);
        let refused = [(w.beto.as_str(), OUTSIDE)];
        w.guarded(GET, "/api/a2a/card", Value::Null, &refused).await;
    }
}

#[tokio::test]
async fn the_audit_filters_offer_only_what_was_recorded() {
    for w in worlds().await {
        let has = |facets: &Value, kind: &str| {
            let types = facets["resourceTypes"].as_array().unwrap();
            types.iter().any(|t| t == kind)
        };
        let before = w.read("/api/audit/facets").await;
        w.endpoint(json!({ "name": "Caja" })).await;
        let events = w.read("/api/audit").await;
        let mut events = events["events"].as_array().unwrap().iter();
        let own = events.find(|e| e["action"] == "POST /api/mcp-endpoints");
        let kind = own.unwrap()["resourceType"].as_str().unwrap();
        assert!(!has(&before, kind), "{before}");

        let after = w.read("/api/audit/facets").await;
        assert!(has(&after, kind), "{after}");
        for facet in ["categories", "resourceTypes"] {
            let all: Vec<_> = after[facet].as_array().unwrap().iter().collect();
            let mut once: Vec<_> = all.iter().map(|v| v.as_str().unwrap()).collect();
            once.sort_unstable();
            once.dedup();
            assert_eq!(all, once, "{facet}");
        }
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.edu, "forbidden")];
        let path = "/api/audit/facets";
        w.guarded(GET, path, Value::Null, &refused).await;
    }
}

// ─── El chat ───

#[tokio::test]
async fn a_chat_prompt_is_changed_and_deleted_by_its_owner() {
    for w in worlds().await {
        let list = "/api/chat/prompts";
        let new = json!({ "name": "Saludo", "content": "Hola" });
        let made = w.ok(POST, list, new).await;
        let path = format!("{list}/{}", id(&made["prompt"]));
        let changed = w.ok(PUT, &path, json!({ "content": "Chau" })).await;
        let prompt = &changed["prompt"];
        assert_eq!(
            (&prompt["name"], &prompt["content"]),
            (&json!("Saludo"), &json!("Chau"))
        );
        for bad in [
            json!({ "name": "" }),
            json!({ "name": "x".repeat(500) }),
            json!({ "content": 1 }),
        ] {
            assert_eq!(why(&w.call(&w.ana, PUT, &path, bad).await), INVALID);
        }
        assert_eq!(w.read(list).await["prompts"], json!([prompt]));
        assert_eq!(w.ok(DELETE, &path, Value::Null).await, Value::Null);
        assert_eq!(w.read(list).await["prompts"], json!([]));
        let gone = w.call(&w.ana, PUT, &path, json!({ "name": "x" })).await;
        assert_eq!(why(&gone), MISSING);
    }
}

#[tokio::test]
async fn a_memory_is_changed_and_deleted_by_its_owner() {
    for w in worlds().await {
        let list = "/api/chat/memory";
        let made = w.ok(POST, list, json!({ "content": "Usa SQL" })).await;
        let path = format!("{list}/{}", id(&made["item"]));
        let changed = w.ok(PUT, &path, json!({ "content": " Usa Rust " })).await;
        assert_eq!(changed["item"]["content"], "Usa Rust");
        for bad in [
            json!({}),
            json!({ "content": "" }),
            json!({ "content": "x".repeat(2_001) }),
        ] {
            assert_eq!(why(&w.call(&w.ana, PUT, &path, bad).await), INVALID);
        }
        assert_eq!(w.read(list).await["memory"], json!([changed["item"]]));
        w.ok(DELETE, &path, Value::Null).await;
        assert_eq!(w.read(list).await["memory"], json!([]));
        let gone = w.call(&w.ana, PUT, &path, json!({ "content": "x" })).await;
        assert_eq!(why(&gone), MISSING);
    }
}

#[tokio::test]
async fn a_project_document_is_deleted_only_through_its_project_and_by_who_edits() {
    for w in worlds().await {
        let project = async |who: &str| {
            let made = w.call(who, POST, "/api/chat/projects", json!({ "name": "P" }));
            format!("/api/chat/projects/{}", id(&made.await.body["project"]))
        };
        let (path, of_beto) = (project(&w.ana).await, project(&w.beto).await);
        let new = json!({ "name": "a.txt", "content": "hola" });
        let documents = format!("{path}/documents");
        let made = w.ok(POST, &documents, new).await;
        let document = id(&made["document"]);
        let own = format!("{documents}/{document}");
        let share = async |role: &str| {
            let body = json!({ "email": "beto@b.co", "role": role });
            w.ok(POST, &format!("{path}/share"), body).await
        };
        let left = async || {
            let seen = w.read(&path).await;
            seen["documents"].as_array().unwrap().len()
        };

        // Editar un proyecto propio no alcanza para llegar al documento de otro.
        let crossed = format!("{of_beto}/documents/{document}");
        w.call(&w.beto, DELETE, &crossed, Value::Null).await;
        assert_eq!(left().await, 1);
        share("viewer").await;
        let refused = w.call(&w.beto, DELETE, &own, Value::Null).await;
        assert_eq!(refused.status, 403);
        assert_eq!(left().await, 1);

        share("editor").await;
        let done = w.call(&w.beto, DELETE, &own, Value::Null).await;
        assert_eq!(done.status, 204);
        assert_eq!(left().await, 0);
    }
}

#[tokio::test]
async fn sharing_a_project_checks_who_asks_and_with_whom() {
    for w in worlds().await {
        let made = w.ok(POST, "/api/chat/projects", json!({ "name": "P" }));
        let path = format!("/api/chat/projects/{}", id(&made.await["project"]));
        let share = format!("{path}/share");
        let with = |email: &str| json!({ "email": email, "role": "viewer" });
        for (body, expected) in [
            (with("no es un correo"), INVALID),
            (json!({ "email": "beto@b.co", "role": "owner" }), INVALID),
            (with("ana@b.co"), (400, "bad_request")),
            (with("nadie@b.co"), MISSING),
        ] {
            let answer = w.call(&w.ana, POST, &share, body).await;
            assert_eq!(why(&answer), expected);
        }
        assert_eq!(w.read(&path).await["members"], json!([]));

        // Quien no es dueño recibe lo mismo exista o no la cuenta.
        for email in ["vera@b.co", "nadie@b.co"] {
            let answer = w.call(&w.beto, POST, &share, with(email)).await;
            assert_eq!(why(&answer), (403, "forbidden"));
        }
        let shared = w.ok(POST, &share, with("beto@b.co")).await;
        let member = json!([{ "userId": w.beto_id, "email": "beto@b.co", "role": "viewer" }]);
        assert_eq!(shared["members"], member);
        w.ok(DELETE, &format!("{share}/nadie"), Value::Null).await;
        assert_eq!(w.read(&path).await["members"], member);
        w.ok(DELETE, &format!("{share}/{}", w.beto_id), Value::Null)
            .await;
        assert_eq!(w.read(&path).await["members"], json!([]));
    }
}

// ─── Automatizaciones ───

#[tokio::test]
async fn an_automation_keeps_what_arrived_and_why_it_did_not_run() {
    for w in worlds().await {
        let list = "/api/chat/automations";
        let new = json!({
            "name": "A", "prompt": "Mirá", "providerId": "p", "model": "m", "kind": "event",
            "eventAuth": "none", "eventFilter": "tipo = alta",
        });
        let made = w.ok(POST, list, new).await["automation"].take();
        let path = format!("{list}/{}", id(&made));
        let deliveries = format!("{path}/deliveries");
        assert_eq!(w.read(&deliveries).await["deliveries"], json!([]));

        let hook = format!("/api/hooks/{}", made["eventToken"].as_str().unwrap());
        w.k.post(&hook, json!({ "tipo": "baja" })).await;
        w.ok(PUT, &path, json!({ "enabled": false })).await;
        w.k.post(&hook, json!({ "tipo": "alta" })).await;

        let seen = w.read(&deliveries).await;
        let seen = seen["deliveries"].as_array().unwrap();
        assert_eq!(seen.len(), 2);
        let of = |outcome: &str| seen.iter().find(|d| d["outcome"] == outcome).unwrap();
        assert_eq!(of("filtered")["reason"], "tipo=alta");
        assert!(of("filtered")["payload"].as_str().unwrap().contains("baja"));
        assert_eq!(of("disabled")["reason"], Value::Null);
        assert_eq!(of("disabled")["truncated"], false);
        let missing = w.k.get(&format!("{list}/nada/deliveries"), &w.ana).await;
        assert_eq!(why(&missing), MISSING);
    }
}

#[tokio::test]
async fn testing_an_automation_shows_the_prompt_and_runs_only_when_asked() {
    for w in worlds().await {
        let provider = w.provider(&remote().await).await;
        let new = json!({
            "name": "A", "prompt": "Mirá", "providerId": provider, "model": "m", "kind": "event",
            "eventFilter": "tipo = alta", "payloadTemplate": "Llegó {{ quien }}",
        });
        let made = w.ok(POST, "/api/chat/automations", new).await;
        let path = format!("/api/chat/automations/{}", id(&made["automation"]));
        let test = format!("{path}/test");
        let runs = async || {
            let seen = w.read(&format!("{path}/runs")).await;
            seen["runs"].as_array().unwrap().clone()
        };
        let sample = json!({ "tipo": "alta", "quien": "Eva" });

        let dry = w.ok(POST, &test, json!({ "payload": sample })).await;
        let expected = json!({ "dryRun": true, "matched": true, "failedCondition": null, "prompt": "Mirá\n\nLlegó Eva" });
        assert_eq!(dry, expected);
        // Sin cuerpo también es un ensayo.
        let empty = w.k.call(POST, &test, &w.ana, None).await.body;
        assert_eq!(
            (&empty["matched"], &empty["failedCondition"]),
            (&json!(false), &json!("tipo=alta"))
        );
        for (body, expected) in [
            (json!({ "dryRun": "no" }), INVALID),
            (
                json!({ "dryRun": false, "payload": { "tipo": "baja" } }),
                (400, "bad_request"),
            ),
        ] {
            assert_eq!(why(&w.call(&w.ana, POST, &test, body).await), expected);
        }
        let real = json!({ "dryRun": false, "payload": sample });
        w.guarded(POST, &test, real.clone(), &[]).await;
        let other = w.call(&w.beto, POST, &test, real.clone()).await;
        assert_eq!(why(&other), MISSING);
        assert_eq!(runs().await.len(), 0);

        let started = w.call(&w.ana, POST, &test, real).await;
        assert_eq!(started.status, 202);
        assert_eq!(started.body, json!({ "accepted": true }));
        let run = wait(async || runs().await.into_iter().find(|r| r["status"] == "ok"));
        assert_eq!(run.await["trigger"], "manual");
        assert_eq!(runs().await.len(), 1);
    }
}

// ─── Proveedores de modelos ───

#[tokio::test]
async fn testing_a_provider_records_how_it_went() {
    for w in worlds().await {
        let provider = w.provider(&remote().await).await;
        let path = format!("/api/llm/providers/{provider}");
        let test = format!("{path}/test");
        let shown = async || {
            let list = w.read("/api/llm/providers").await;
            list["providers"][0].clone()
        };
        // Sin cuerpo usa el modelo por defecto.
        let done = w.k.call(POST, &test, &w.ana, None).await;
        let result = &done.body["result"];
        assert_eq!(
            (&result["ok"], &result["model"], &result["message"]),
            (&json!(true), &json!("m"), &json!("OK"))
        );
        let good = shown().await;
        assert_eq!(good["status"], "ok");
        assert!(good["lastTestedAt"].is_string(), "{good}");
        let other = w.ok(POST, &test, json!({ "model": "otro" })).await;
        assert_eq!(other["result"]["model"], "otro");

        w.ok(PATCH, &path, json!({ "baseUrl": "http://127.0.0.1:1" }))
            .await;
        let failed = w.ok(POST, &test, json!({})).await;
        assert_eq!(failed["result"]["ok"], false);
        let bad = shown().await;
        assert_eq!(bad["status"], "error");
        assert_eq!(bad["lastError"], failed["result"]["message"]);

        let answer = w.call(&w.ana, POST, &test, json!({ "model": 1 })).await;
        assert_eq!(why(&answer), INVALID);
        let missing = "/api/llm/providers/nada/test";
        let answer = w.call(&w.ana, POST, missing, json!({})).await;
        assert_eq!(why(&answer), (400, "test_failed"));
    }
}

// ─── Prompts de Kravn ───

#[tokio::test]
async fn a_prompt_preview_renders_and_stores_nothing() {
    for w in worlds().await {
        let path = "/api/local-prompts/preview";
        let template = "Hola {{ quien | upper }}{% if tono %}, {{ tono }}{% endif %}";
        let body = json!({ "template": template, "values": { "quien": "eva" } });
        let seen = w.call(&w.vera, POST, path, body.clone()).await;
        assert_eq!(seen.body, json!({ "rendered": "Hola EVA" }));
        assert_eq!(w.ok(POST, path, json!({})).await["rendered"], "");
        for (bad, expected) in [
            (json!({ "template": "{% if %}" }), (400, "render_error")),
            (json!({ "template": 1 }), INVALID),
            (json!({ "template": "x", "values": [] }), INVALID),
        ] {
            assert_eq!(why(&w.call(&w.ana, POST, path, bad).await), expected);
        }
        let list = w.read("/api/local-prompts").await;
        assert_eq!(list["localPrompts"], json!([]));
        let refused = [(w.beto.as_str(), OUTSIDE)];
        w.guarded(POST, path, body, &refused).await;
    }
}

#[tokio::test]
async fn a_local_prompt_is_changed_and_deleted() {
    for w in worlds().await {
        let list = "/api/local-prompts";
        let create = |name: &str| w.ok(POST, list, json!({ "name": name, "template": "Hola" }));
        let made = create("saludo").await["localPrompt"].take();
        create("otro").await;
        let path = format!("{list}/{}", id(&made));
        let shown = async || {
            let all = w.read(list).await["localPrompts"].take();
            let all = all.as_array().unwrap().clone();
            all.into_iter().find(|p| p["id"] == made["id"])
        };

        let change = json!({ "template": "Chau {{ quien }}", "enabled": false });
        // Alcanza con ser editor.
        let changed = w.call(&w.edu, PATCH, &path, change.clone()).await;
        let changed = &changed.body["localPrompt"];
        assert_eq!(changed["name"], "saludo");
        assert_eq!(changed["template"], "Chau {{ quien }}");
        assert_eq!(changed["enabled"], false);
        assert_eq!(changed["version"], made["version"].as_i64().unwrap() + 1);
        // Guardarlo con el nombre que ya tiene no es repetirlo.
        w.ok(PATCH, &path, json!({ "name": "saludo" })).await;
        for (bad, expected) in [
            (json!({ "name": "otro" }), (409, "name_taken")),
            (json!({ "template": "{% if %}" }), (400, "invalid_template")),
            (json!({ "role": "nadie" }), INVALID),
        ] {
            assert_eq!(why(&w.call(&w.ana, PATCH, &path, bad).await), expected);
        }
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.vera, "forbidden")];
        w.guarded(PATCH, &path, change.clone(), &refused).await;
        w.guarded(DELETE, &path, Value::Null, &refused).await;
        let kept = shown().await.unwrap();
        assert_eq!(kept["template"], changed["template"]);
        assert_eq!(kept["name"], "saludo");

        w.ok(DELETE, &path, Value::Null).await;
        assert!(shown().await.is_none());
        let gone = w.call(&w.ana, PATCH, &path, change).await;
        assert_eq!(why(&gone), MISSING);
    }
}

// ─── Endpoints MCP ───

#[tokio::test]
async fn an_mcp_endpoint_is_changed_and_deleted() {
    for w in worlds().await {
        let made = w.endpoint(json!({ "name": "Caja" })).await;
        let own = id(&made);
        let path = format!("/api/mcp-endpoints/{own}");
        let change = json!({ "name": "Caja chica", "access": "restricted", "allowedTeams": ["t"], "toolIds": ["a"] });
        let changed = w.call(&w.edu, PATCH, &path, change.clone()).await;
        let changed = &changed.body["mcpEndpoint"];
        assert_eq!(changed["slug"], "caja-chica");
        for (field, value) in change.as_object().unwrap() {
            assert_eq!(&changed[field], value, "{field}");
        }
        assert_eq!(changed["enabled"], true);
        for bad in [
            json!({ "name": "" }),
            json!({ "access": "todos" }),
            json!({ "toolIds": "a" }),
        ] {
            assert_eq!(why(&w.call(&w.ana, PATCH, &path, bad).await), INVALID);
        }
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.vera, "forbidden")];
        let open = json!({ "access": "public" });
        w.guarded(PATCH, &path, open.clone(), &refused).await;
        // Un editor lo cambia, pero no lo borra.
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.edu, "forbidden")];
        w.guarded(DELETE, &path, Value::Null, &refused).await;
        assert_eq!(&w.listed(&own).await, changed);

        w.ok(DELETE, &path, Value::Null).await;
        assert_eq!(w.listed(&own).await, Value::Null);
        let gone = w.call(&w.ana, PATCH, &path, open).await;
        assert_eq!(why(&gone), MISSING);
    }
}

#[tokio::test]
async fn the_copy_of_an_endpoint_is_off_and_keeps_its_limits() {
    for w in worlds().await {
        let (_, [pay, erase]) = w.server().await;
        let body = json!({ "name": "Caja", "toolIds": [pay, erase] });
        let source = id(&w.endpoint(body).await);
        let team = w.ok(POST, "/api/teams", json!({ "name": "Datos" })).await;
        let servers = format!("/api/teams/{}/servers", id(&team["team"]));
        let grant = json!({ "granted": true, "toolIds": [pay] });
        w.ok(PUT, &format!("{servers}/{source}"), grant).await;
        let steps = json!({ "steps": [{ "pluginId": DENY_LIST, "enabled": true }] });
        w.ok(PUT, &format!("/api/pipeline/{source}/onToolCall"), steps)
            .await;

        let clone = format!("/api/mcp-endpoints/{source}/clone");
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.vera, "forbidden")];
        w.guarded(POST, &clone, Value::Null, &refused).await;
        let made = w.call(&w.edu, POST, &clone, Value::Null).await;
        assert_eq!(made.status, 201);
        let copy = &made.body["mcpEndpoint"];
        let own = id(copy);
        assert_ne!(own, source);
        assert_eq!(copy["name"], "Caja (copy)");
        assert_eq!(copy["enabled"], false);
        let original = w.listed(&source).await;
        assert_eq!(original["enabled"], true);
        for field in ["toolIds", "access", "allowedTeams"] {
            assert_eq!(copy[field], original[field], "{field}");
        }
        assert_eq!(&w.listed(&own).await, copy);
        let access = w.read(&servers).await;
        let access = access["servers"].as_array().unwrap();
        let access = access.iter().find(|s| s["id"] == own.as_str()).unwrap();
        assert_eq!(access["toolIds"], json!([pay]));
        // El plugin está apagado, así que solo aparece si está en la cadena.
        let chain = |scope: &str| format!("/api/pipeline?scope={scope}");
        let chains = w.read(&chain(&own)).await.to_string();
        assert!(chains.contains(DENY_LIST), "{chains}");

        w.ok(DELETE, &format!("/api/mcp-endpoints/{own}"), Value::Null)
            .await;
        let kept = w.read(&chain(&source)).await.to_string();
        assert!(kept.contains(DENY_LIST));
        let missing = "/api/mcp-endpoints/nada/clone";
        let answer = w.call(&w.ana, POST, missing, Value::Null).await;
        assert_eq!(why(&answer), MISSING);
    }
}

#[tokio::test]
async fn the_old_address_of_an_endpoint_works_with_the_same_guards() {
    for w in worlds().await {
        let (_, [pay, _]) = w.server().await;
        let made = w
            .endpoint(json!({ "name": "Caja", "toolIds": [pay] }))
            .await;
        let edit = format!("/api/mcp-endpoints/{}", id(&made));
        let path = "/servers/caja/mcp";
        let ask = |method: &str, params: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let list = ask("tools/list", json!({}));

        let tools = w.call(&w.beto, POST, path, list.clone()).await.body;
        let tools = tools["result"]["tools"].as_array().unwrap().clone();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "pagar");
        let pay = ask(
            "tools/call",
            json!({ "name": "pagar", "arguments": { "n": 7 } }),
        );
        let paid = w.call(&w.beto, POST, path, pay).await.body;
        assert_eq!(paid["result"]["content"][0]["text"], r#"{"n":7}"#);
        // La que no es de este endpoint no se puede usar, aunque se sepa el nombre.
        let erase = ask("tools/call", json!({ "name": "borrar", "arguments": {} }));
        let erased = w.call(&w.beto, POST, path, erase).await.body;
        let failed = erased["error"].is_object() || erased["result"]["isError"] == true;
        assert!(failed, "{erased}");

        let nobody = w.k.post(path, list.clone()).await;
        assert_eq!(nobody.status, 401);
        assert!(nobody.headers.contains_key(header::WWW_AUTHENTICATE));
        for method in [GET, DELETE] {
            let answer = w.k.call(method, path, &w.beto, None).await;
            assert_eq!(why(&answer), (405, "method_not_allowed"));
        }
        w.ok(PATCH, &edit, json!({ "access": "restricted" })).await;
        let refused = w.call(&w.beto, POST, path, list.clone()).await;
        assert_eq!(why(&refused), (403, "forbidden"));
        w.ok(PATCH, &edit, json!({ "access": "public" })).await;
        assert_eq!(w.k.post(path, list.clone()).await.status, 200);
        w.ok(PATCH, &edit, json!({ "enabled": false })).await;
        for path in [path, "/servers/nada/mcp"] {
            let answer = w.call(&w.ana, POST, path, list.clone()).await;
            assert_eq!(why(&answer), MISSING, "{path}");
        }
    }
}

// ─── Plugins ───

#[tokio::test]
async fn a_dry_run_of_the_chain_shows_each_step_and_who_stopped_it() {
    for w in worlds().await {
        let endpoint = id(&w.endpoint(json!({ "name": "Caja" })).await);
        let config = json!({ "enabled": true, "config": { "patterns": ["mala"] } });
        w.ok(PATCH, &format!("/api/plugins/{DENY_LIST}"), config)
            .await;
        let trace = |scope: &str, point: &str| format!("/api/pipeline/{scope}/{point}/trace");
        let global = trace("global", "onToolCall");
        let good = json!({ "payload": { "texto": "buena" }, "server": "s", "tool": "t" });
        let bad = json!({ "payload": { "texto": "mala" } });

        // Fuera de la cadena no corre.
        let steps = async |chain: Value| {
            let body = json!({ "steps": chain });
            w.ok(PUT, "/api/pipeline/global/onToolCall", body).await;
        };
        steps(json!([])).await;
        let seen = w.ok(POST, &global, bad.clone()).await;
        assert_eq!((&seen["steps"], seen.get("denied")), (&json!([]), None));

        steps(json!([{ "pluginId": DENY_LIST, "enabled": true }])).await;
        let seen = w.ok(POST, &global, good.clone()).await;
        assert_eq!(seen["hookPoint"], "onToolCall");
        assert_eq!(seen["steps"][0]["pluginId"], DENY_LIST);
        assert_eq!(seen["steps"][0]["changed"], false);
        assert_eq!(seen["output"], good["payload"]);
        assert_eq!(seen.get("denied"), None);
        // Un endpoint también pasa por la cadena de todos.
        for scope in ["global", &endpoint] {
            let seen = w.ok(POST, &trace(scope, "onToolCall"), bad.clone()).await;
            assert_eq!(seen["denied"]["pluginId"], DENY_LIST, "{scope}");
            assert_eq!(seen["steps"][0]["denied"], seen["denied"]["reason"]);
        }

        let failed = (400, "pipeline_trace_failed");
        let long = json!({ "tool": "x".repeat(129) });
        for (path, body, expected) in [
            (trace("global", "nada"), good.clone(), failed),
            (trace(&endpoint, "resolveUser"), good.clone(), failed),
            (global.clone(), long, INVALID),
        ] {
            let answer = w.call(&w.ana, POST, &path, body).await;
            assert_eq!(why(&answer), expected, "{path}");
        }
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.edu, "forbidden")];
        w.guarded(POST, &global, good, &refused).await;
    }
}

#[tokio::test]
async fn a_rescan_installs_what_was_left_in_the_plugins_folder() {
    const HOOK: &str = "export default {
        manifest: { id: 'mi-gancho', name: 'Mi gancho', version: '1.0.0', type: 'hook', description: 'Prueba' },
        hooks: { onToolCall(ctx) { ctx.arguments.paso = 1; } },
    };";
    for w in worlds().await {
        let path = "/api/plugins/rescan";
        let folder = &w.k.app.env.plugins_dir;
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("mi-gancho.mjs"), HOOK).unwrap();
        std::fs::write(folder.join("roto.mjs"), "export default {").unwrap();
        let own = |list: &Value| {
            let all = list["plugins"].as_array().unwrap().iter();
            all.filter(|p| p["id"] == "mi-gancho").count()
        };
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.edu, "forbidden")];
        w.guarded(POST, path, Value::Null, &refused).await;
        assert_eq!(own(&w.read("/api/plugins").await), 0);

        // El que no se puede leer se informa, y no frena a los demás.
        let seen = w.ok(POST, path, Value::Null).await;
        assert_eq!(own(&seen), 1);
        assert!(seen["loadErrors"].to_string().contains("roto.mjs"));
        w.ok(POST, path, Value::Null).await;
        assert_eq!(own(&w.read("/api/plugins").await), 1);
    }
}

// ─── OAuth de los servidores ───

#[tokio::test]
async fn the_oauth_settings_of_a_server_never_show_the_secret() {
    const SECRET: &str = "muy-secreto";
    for w in worlds().await {
        let (server, _) = w.server().await;
        let path = format!("/api/servers/{server}/oauth/config");
        assert_eq!(w.read(&path).await, json!({ "config": null }));
        let config = |secret: &str, token_url: &str| {
            json!({
                "clientId": " c ", "clientSecret": secret, "scope": "repo", "tokenUrl": token_url,
                "authorizationUrl": "https://ingreso.example/authorize",
            })
        };
        let token_url = "https://ingreso.example/token";
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.vera, "forbidden")];
        w.guarded(PUT, &path, config("x", token_url), &refused)
            .await;
        w.guarded(GET, &path, Value::Null, &refused[..1]).await;
        assert_eq!(w.read(&path).await["config"], Value::Null);

        let saved = w.call(&w.edu, PUT, &path, config(SECRET, token_url)).await;
        assert_eq!(saved.status, 204);
        let seen = w.read(&path).await;
        assert_eq!(seen["config"]["clientId"], "c");
        assert_eq!(seen["config"]["scope"], "repo");
        assert_eq!(seen["config"]["clientSecretSet"], true);
        assert!(!seen.to_string().contains(SECRET));
        // Vacío deja el que estaba, pero no sirve para mandarlo a otra dirección.
        w.ok(PUT, &path, config("", token_url)).await;
        assert_eq!(w.read(&path).await["config"]["clientSecretSet"], true);
        w.ok(PUT, &path, config("", "https://otro.example/token"))
            .await;
        assert_eq!(w.read(&path).await["config"]["clientSecretSet"], false);
        let audit = w.read("/api/audit?limit=500").await;
        assert!(!audit.to_string().contains(SECRET));

        let missing = "/api/servers/nada/oauth/config";
        assert_eq!(why(&w.k.get(missing, &w.ana).await), MISSING);
        let answer = w.call(&w.ana, PUT, missing, json!({})).await;
        assert_eq!(why(&answer), MISSING);
    }
}

#[tokio::test]
async fn connecting_a_server_sends_the_browser_to_its_provider() {
    for w in worlds().await {
        let (server, _) = w.server().await;
        let path = format!("/api/servers/{server}/oauth/authorize");
        let base = remote().await;
        let config = json!({
            "clientId": "gh", "scope": "repo",
            "authorizationUrl": format!("{base}/authorize"), "tokenUrl": format!("{base}/token"),
        });
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.vera, "forbidden")];
        w.guarded(POST, &path, config.clone(), &refused).await;

        let started = w.call(&w.edu, POST, &path, config.clone()).await;
        assert_eq!(started.status, 200, "{}", started.body);
        let url = started.body["authorizationUrl"].as_str().unwrap();
        let url = url::Url::parse(url).unwrap();
        assert!(url.as_str().starts_with(&format!("{base}/authorize?")));
        let query = |name: &str| {
            let found = url.query_pairs().find(|(key, _)| key == name);
            found.map(|(_, value)| value.into_owned())
        };
        assert_eq!(query("client_id").as_deref(), Some("gh"));
        assert_eq!(query("scope").as_deref(), Some("repo"));
        assert_eq!(query("code_challenge_method").as_deref(), Some("S256"));
        let back = format!("{PUBLIC_URL}/oauth/upstream/callback");
        assert_eq!(query("redirect_uri"), Some(back));
        assert!(query("state").is_some_and(|state| !state.is_empty()));

        let script = json!({ "clientId": "gh", "authorizationUrl": "javascript:alert(1)", "tokenUrl": config["tokenUrl"] });
        let answer = w.call(&w.ana, POST, &path, script).await;
        assert_eq!(why(&answer), (400, "oauth_start_failed"));
        let missing = "/api/servers/nada/oauth/authorize";
        let answer = w.call(&w.ana, POST, missing, config.clone()).await;
        assert_eq!(why(&answer), MISSING);
        // Los que vienen con Kravn no tienen a dónde ir.
        let jira =
            json!({ "baseUrl": "https://e.atlassian.net", "email": "a@b.co", "apiToken": "x" });
        let jira = json!({ "typeId": "kravn-jira", "name": "Jira", "config": jira });
        let native = w.ok(POST, "/api/servers/plugin-instance", jira).await;
        let path = format!("/api/servers/{}/oauth/authorize", id(&native["server"]));
        let answer = w.call(&w.ana, POST, &path, config).await;
        assert_eq!(why(&answer), (400, "oauth_start_failed"));
    }
}

// ─── Equipos ───

#[tokio::test]
async fn removing_someone_from_a_team_takes_the_access_away() {
    for w in worlds().await {
        let platform = "/api/teams/team_platform_admins/members";
        let members = async || {
            let list = w.read(platform).await;
            let all = list["members"].as_array().unwrap().iter();
            all.map(|m| m["email"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let vera = w.k.get("/api/auth/me", &w.vera).await;
        let vera = format!("{platform}/{}", id(&vera.body["user"]));
        let refused = [(w.beto.as_str(), OUTSIDE), (&w.edu, "forbidden")];
        w.guarded(DELETE, &vera, Value::Null, &refused).await;
        assert_eq!(members().await.len(), 3);
        assert_eq!(w.k.get("/api/servers", &w.vera).await.status, 200);

        w.ok(DELETE, &vera, Value::Null).await;
        assert!(!members().await.contains(&"vera@b.co".to_owned()));
        let out = w.k.get("/api/servers", &w.vera).await;
        assert_eq!(why(&out), (403, OUTSIDE));

        // Nadie se deja afuera solo.
        let me = w.read("/api/auth/me").await;
        let me = format!("{platform}/{}", id(&me["user"]));
        let answer = w.call(&w.ana, DELETE, &me, Value::Null).await;
        assert_eq!(why(&answer), (400, "self_lockout"));
        w.ok(DELETE, &format!("{platform}/nadie"), Value::Null)
            .await;
        assert_eq!(members().await.len(), 2);
    }
}
