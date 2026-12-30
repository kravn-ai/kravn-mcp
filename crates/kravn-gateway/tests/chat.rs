//! Los modelos, los agentes y el chat de punta a punta: quién llega a qué, y qué queda guardado. Corre en SQLite y, si
//! `KRAVN_TEST_POSTGRES` trae un servidor de pruebas, también en PostgreSQL.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use kravn_gateway::db::{automations, llm};
use kravn_gateway::{app, config::Env, crypto::new_id, params, services::App, services::Services};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use tower::ServiceExt;

const POST: Method = Method::POST;
const PATCH: Method = Method::PATCH;
const PUT: Method = Method::PUT;
const DELETE: Method = Method::DELETE;

struct Kravn {
    app: App,
    routes: Router,
    _dir: tempfile::TempDir,
}

struct Answer {
    status: StatusCode,
    raw: Vec<u8>,
    body: Value,
}

impl Answer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.raw).into_owned()
    }
    /// El `id` de lo que se acaba de crear.
    fn id(&self, name: &str) -> String {
        let id = self.body[name]["id"].as_str();
        id.unwrap_or_else(|| panic!("{} {}", self.status, self.body))
            .to_owned()
    }
}

/// Un gateway nuevo por motor.
async fn boot() -> Vec<Kravn> {
    let mut databases = vec![(String::new(), String::new())];
    if let Ok(url) = std::env::var("KRAVN_TEST_POSTGRES") {
        databases.push((url, format!("t_{}", new_id())));
    }
    let mut out = Vec::new();
    for (url, schema) in databases {
        let dir = tempfile::tempdir().unwrap();
        let vars = HashMap::from([
            ("KRAVN_DATA_DIR".into(), dir.path().display().to_string()),
            ("DATABASE_URL".into(), url),
            ("KRAVN_DB_SCHEMA".into(), schema),
        ]);
        let services = Services::start(Env::load(&vars).unwrap()).await.unwrap();
        out.push(Kravn {
            routes: app(services.clone()),
            app: services,
            _dir: dir,
        });
    }
    out
}

impl Kravn {
    async fn send(&self, req: Request<Body>) -> Answer {
        let mut req = req;
        let peer: SocketAddr = "10.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        let res = self.routes.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let raw = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        Answer {
            status,
            body: serde_json::from_slice(&raw).unwrap_or_default(),
            raw,
        }
    }

    async fn call(&self, token: &str, method: Method, path: &str, body: Value) -> Answer {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        let req = if body.is_null() {
            req.body(Body::empty())
        } else {
            req.header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
        };
        self.send(req.unwrap()).await
    }

    async fn get(&self, token: &str, path: &str) -> Answer {
        self.call(token, Method::GET, path, Value::Null).await
    }

    /// Crea el primer administrador y devuelve su token.
    async fn setup(&self) -> String {
        let body = json!({ "email": "ana@b.co", "password": "12345678" });
        let answer = self.call("", POST, "/api/setup", body).await;
        answer.body["token"].as_str().unwrap().to_owned()
    }

    /// Crea una cuenta y devuelve su id y su token.
    async fn account(&self, admin: &str, email: &str, role: &str) -> (String, String) {
        let body = json!({ "email": email, "password": "12345678", "role": role });
        let id = self
            .call(admin, POST, "/api/users", body.clone())
            .await
            .id("user");
        let login = self.call("", POST, "/api/auth/login", body).await;
        (id, login.body["token"].as_str().unwrap().to_owned())
    }
}

const KEY: &str = "sk-clave-muy-secreta";

#[tokio::test]
async fn a_provider_key_is_stored_encrypted_and_never_shown() {
    for k in boot().await {
        let ana = k.setup().await;
        let body = json!({ "name": "P", "type": "openai", "apiKey": KEY, "baseUrl": "http://127.0.0.1:1" });
        let made = k.call(&ana, POST, "/api/llm/providers", body).await;
        let path = format!("/api/llm/providers/{}", made.id("provider"));
        let changed = k
            .call(&ana, PATCH, &path, json!({ "apiKey": "", "name": "Q" }))
            .await;
        let tested = k
            .call(&ana, POST, &format!("{path}/test"), json!({ "model": "m" }))
            .await;
        let audit = k.get(&ana, "/api/audit").await;
        let listed = k.get(&ana, "/api/llm/providers").await;
        assert_eq!(listed.body["providers"][0]["apiKeySet"], true);
        assert_eq!(listed.body["providers"][0]["status"], "error");
        for answer in [made, changed, tested, audit, listed] {
            assert!(!answer.text().contains(KEY), "{}", answer.text());
        }
        let stored = llm::list(&k.app.db).await.unwrap().remove(0);
        assert!(!stored.api_key.contains(KEY));
        assert_eq!(k.app.encryptor.decrypt(&stored.api_key).unwrap(), KEY);
    }
}

#[tokio::test]
async fn only_who_can_change_the_settings_changes_the_providers() {
    for k in boot().await {
        let ana = k.setup().await;
        let body = json!({ "name": "P", "type": "ollama" });
        let made = k.call(&ana, POST, "/api/llm/providers", body.clone()).await;
        let path = format!("/api/llm/providers/{}", made.id("provider"));
        let test = format!("{path}/test");
        let (_, beto) = k.account(&ana, "beto@b.co", "viewer").await;
        for (token, expected) in [
            ("", StatusCode::UNAUTHORIZED),
            (&beto, StatusCode::FORBIDDEN),
        ] {
            for (method, path) in [
                (POST, "/api/llm/providers"),
                (PATCH, &path),
                (DELETE, &path),
                (POST, &test),
                (POST, "/api/llm/discover"),
            ] {
                let answer = k.call(token, method, path, body.clone()).await;
                assert_eq!(answer.status, expected, "{path}");
            }
        }
        assert_eq!(
            k.get("", "/api/llm/providers").await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(llm::list(&k.app.db).await.unwrap()[0].name, "P");
    }
}

#[tokio::test]
async fn only_who_can_change_the_settings_manages_the_agents() {
    for k in boot().await {
        let ana = k.setup().await;
        let body =
            json!({ "name": "Ventas", "instructions": "secreto", "access": "authenticated" });
        let made = k.call(&ana, POST, "/api/agents", body.clone()).await;
        let path = format!("/api/agents/{}", made.id("agent"));
        let (_, beto) = k.account(&ana, "beto@b.co", "viewer").await;
        for (token, expected) in [
            ("", StatusCode::UNAUTHORIZED),
            (&beto, StatusCode::FORBIDDEN),
        ] {
            for (method, path) in [(POST, "/api/agents"), (PUT, &path), (DELETE, &path)] {
                let answer = k.call(token, method, path, body.clone()).await;
                assert_eq!(answer.status, expected, "{path}");
            }
        }
        for path in ["/api/agents", &path] {
            assert_eq!(k.get("", path).await.status, StatusCode::UNAUTHORIZED);
        }
        let off = k.call(&ana, PUT, &path, json!({ "enabled": false })).await;
        assert_eq!(off.body["agent"]["enabled"], false);
        assert_eq!(off.body["agent"]["instructions"], "secreto");
        assert_eq!(
            k.call(&ana, DELETE, &path, Value::Null).await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(k.get(&ana, &path).await.status, StatusCode::NOT_FOUND);
    }
}

/// Un formulario con un archivo, para una conversación.
fn upload(token: &str, conversation: &str, name: &str, content: &[u8]) -> Request<Body> {
    let head = format!(
        "--corte\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain\r\n\r\n"
    );
    let body = [head.as_bytes(), content, b"\r\n--corte--\r\n"].concat();
    Request::builder()
        .method(POST)
        .uri(format!(
            "/api/chat/conversations/{conversation}/attachments"
        ))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=corte")
        .body(Body::from(body))
        .unwrap()
}

/// Lo que tiene alguien en el chat, con lo que hay que conocer para llegar.
struct Belongings {
    project: String,
    document: String,
    conversation: String,
    file: String,
    automation: String,
    prompt: String,
    memory: String,
}

const SECRET: &str = "secreto-de-ana";

impl Kravn {
    async fn belongings(&self, token: &str) -> Belongings {
        let make = |path: &'static str, body: Value| async move {
            self.call(token, POST, &format!("/api/chat/{path}"), body)
                .await
        };
        let project = json!({ "name": SECRET, "instructions": SECRET });
        let project = make("projects", project).await.id("project");
        let documents = format!("/api/chat/projects/{project}/documents");
        let document = json!({ "name": SECRET, "content": SECRET });
        let document = self.call(token, POST, &documents, document).await;
        let chat =
            json!({ "title": SECRET, "providerId": "p", "model": "m", "projectId": project });
        let conversation = make("conversations", chat).await.id("conversation");
        let file = upload(token, &conversation, "a.txt", SECRET.as_bytes());
        let automation = json!({
            "name": SECRET, "prompt": SECRET, "providerId": "p", "model": "m", "kind": "event",
            "eventAuth": "hmac", "eventSecret": KEY, "projectId": project,
        });
        let prompt = json!({ "name": SECRET, "content": SECRET });
        Belongings {
            document: document.id("document"),
            file: self.send(file).await.id("attachment"),
            automation: make("automations", automation).await.id("automation"),
            prompt: make("prompts", prompt).await.id("prompt"),
            memory: make("memory", json!({ "content": SECRET }))
                .await
                .id("item"),
            project,
            conversation,
        }
    }

    /// Todo lo que ve alguien de lo suyo.
    async fn everything(&self, token: &str, own: &Belongings) -> String {
        let mut out = String::new();
        for path in [
            "projects".to_owned(),
            format!("projects/{}", own.project),
            "conversations".into(),
            "conversations?archived=1".into(),
            format!("conversations/{}", own.conversation),
            format!("attachments/{}/download", own.file),
            "automations".into(),
            format!("automations/{}/runs", own.automation),
            format!("automations/{}/deliveries", own.automation),
            "prompts".into(),
            "memory".into(),
        ] {
            let answer = self.get(token, &format!("/api/chat/{path}")).await;
            out.push_str(&format!("{path} {} {}\n", answer.status, answer.text()));
        }
        out
    }
}

#[tokio::test]
async fn nobody_reaches_the_chat_of_another() {
    for k in boot().await {
        // Ana administra Kravn, y tampoco llega a lo de Beto.
        let ana = k.setup().await;
        let (beto_id, beto) = k.account(&ana, "beto@b.co", "viewer").await;
        let of_ana = k.belongings(&ana).await;
        let of_beto = k.belongings(&beto).await;
        for (owner, own, other) in [(&ana, &of_ana, &beto), (&beto, &of_beto, &ana)] {
            let before = k.everything(owner, own).await;
            assert!(!before.contains(" 404 Not Found"), "{before}");
            assert!(!before.contains(KEY), "{before}");
            let automation = json!({
                "name": "x", "prompt": "x", "providerId": "p", "model": "m", "kind": "event", "projectId": own.project,
            });
            let chat = json!({ "providerId": "p", "model": "m", "projectId": own.project });
            let name = json!({ "name": "x" });
            let share = json!({ "email": "beto@b.co", "role": "editor" });
            let project = format!("projects/{}", own.project);
            let conversation = format!("conversations/{}", own.conversation);
            let task = format!("automations/{}", own.automation);
            let document = format!("{project}/documents/{}", own.document);
            let documents = format!("{project}/documents");
            let new_document = json!({ "name": "x", "content": "x" });
            let member = format!("{project}/share/{beto_id}");
            let calls = [
                (Method::GET, project.clone(), Value::Null, 404),
                (PUT, project.clone(), name.clone(), 404),
                (DELETE, project.clone(), Value::Null, 204),
                (POST, format!("{project}/share"), share, 403),
                (DELETE, member, Value::Null, 403),
                (POST, documents, new_document, 404),
                (DELETE, document, Value::Null, 404),
                (POST, "conversations".into(), chat, 404),
                (Method::GET, conversation.clone(), Value::Null, 404),
                (PUT, conversation.clone(), json!({ "title": "x" }), 404),
                (DELETE, conversation, Value::Null, 204),
                (
                    Method::GET,
                    format!("attachments/{}/download", own.file),
                    Value::Null,
                    404,
                ),
                (POST, "automations".into(), automation, 404),
                (PUT, task.clone(), name.clone(), 404),
                (Method::GET, format!("{task}/runs"), Value::Null, 404),
                (Method::GET, format!("{task}/deliveries"), Value::Null, 404),
                (DELETE, task, Value::Null, 204),
                (PUT, format!("prompts/{}", own.prompt), name, 404),
                (DELETE, format!("prompts/{}", own.prompt), Value::Null, 204),
                (
                    PUT,
                    format!("memory/{}", own.memory),
                    json!({ "content": "x" }),
                    404,
                ),
                (DELETE, format!("memory/{}", own.memory), Value::Null, 204),
            ];
            for (method, path, body, status) in calls {
                let label = format!("{method} {path}");
                let path = format!("/api/chat/{path}");
                let nobody = k.call("", method.clone(), &path, body.clone()).await;
                assert_eq!(nobody.status, StatusCode::UNAUTHORIZED, "{label}");
                let answer = k.call(other, method, &path, body).await;
                assert_eq!(answer.status.as_u16(), status, "{label}");
                assert!(!answer.text().contains(SECRET), "{label}");
            }
            for (token, status) in [("", 401), (other, 404)] {
                let file = upload(token, &own.conversation, "x.txt", b"x");
                assert_eq!(k.send(file).await.status.as_u16(), status);
            }
            // Los borrados que contestaron que sí no borraron nada, y lo demás tampoco cambió.
            assert_eq!(k.everything(owner, own).await, before);
        }
        for list in [
            "options",
            "agents",
            "shareable-users",
            "projects",
            "conversations",
            "automations",
            "prompts",
            "memory",
        ] {
            let answer = k.get("", &format!("/api/chat/{list}")).await;
            assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{list}");
        }
    }
}

#[tokio::test]
async fn a_shared_project_gives_what_its_owner_chose() {
    for k in boot().await {
        let ana = k.setup().await;
        let (beto_id, beto) = k.account(&ana, "beto@b.co", "viewer").await;
        let own = k.belongings(&ana).await;
        let path = format!("/api/chat/projects/{}", own.project);
        let share = |role: &'static str| {
            let body = json!({ "email": "beto@b.co", "role": role });
            let path = format!("{path}/share");
            let (k, ana) = (&k, &ana);
            async move { k.call(ana, POST, &path, body).await }
        };
        share("viewer").await;
        let seen = k.get(&beto, &path).await.body;
        assert_eq!(seen["project"]["access"], "viewer");
        assert_eq!(seen["documents"][0]["name"], SECRET);
        // Los chats de cada uno son suyos, también adentro del proyecto; y con quién más se comparte lo ve el dueño.
        assert_eq!(seen["conversations"], json!([]));
        assert_eq!(seen["members"], json!([]));
        let rename = json!({ "name": "x" });
        assert_eq!(
            k.call(&beto, PUT, &path, rename.clone()).await.status,
            StatusCode::FORBIDDEN
        );
        share("editor").await;
        let renamed = k.call(&beto, PUT, &path, rename).await;
        assert_eq!(renamed.body["project"]["name"], "x");
        k.call(&beto, DELETE, &path, Value::Null).await;
        assert_eq!(k.get(&ana, &path).await.status, StatusCode::OK);
        let member = format!("{path}/share/{beto_id}");
        k.call(&ana, DELETE, &member, Value::Null).await;
        assert_eq!(k.get(&beto, &path).await.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn nobody_picks_a_tool_out_of_reach() {
    for k in boot().await {
        let ana = k.setup().await;
        let (_, beto) = k.account(&ana, "beto@b.co", "viewer").await;
        for id in ["abierta", "cerrada"] {
            k.app
                .db
                .run(
                    "INSERT INTO tools (id, server_id, name, description, input_schema, enabled, created_at, updated_at)
                     VALUES (?,'s',?,'','{}',1,'','')",
                    params![id, id],
                )
                .await
                .unwrap();
        }
        let endpoint =
            json!({ "name": "Abierto", "access": "authenticated", "toolIds": ["abierta"] });
        let made = k.call(&ana, POST, "/api/mcp-endpoints", endpoint).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
        let tools = json!(["abierta", "cerrada"]);
        let project = json!({ "name": "P", "toolIds": tools });
        let project = k.call(&beto, POST, "/api/chat/projects", project).await;
        assert_eq!(project.body["project"]["toolIds"], json!(["abierta"]));
        let task = json!({
            "name": "x", "prompt": "x", "providerId": "p", "model": "m", "kind": "event", "toolIds": tools,
        });
        let task = k.call(&beto, POST, "/api/chat/automations", task).await;
        assert_eq!(task.body["automation"]["toolIds"], json!(["abierta"]));

        // Lo que ya estaba elegido queda, aunque quien guarda no llegue.
        let id = project.id("project");
        k.app
            .db
            .run(
                "UPDATE chat_projects SET tool_ids = '[\"cerrada\"]' WHERE id = ?",
                params![&id],
            )
            .await
            .unwrap();
        let path = format!("/api/chat/projects/{id}");
        let saved = k
            .call(
                &beto,
                PUT,
                &path,
                json!({ "toolIds": ["abierta", "cerrada", "otra"] }),
            )
            .await;
        assert_eq!(saved.body["project"]["toolIds"], tools);
    }
}

#[tokio::test]
async fn a_file_goes_up_and_comes_down_the_same() {
    for k in boot().await {
        let ana = k.setup().await;
        let chat = json!({ "providerId": "p", "model": "m" });
        let chat = k.call(&ana, POST, "/api/chat/conversations", chat).await;
        let chat = chat.id("conversation");
        // Con un cero en el medio, que PostgreSQL no acepta en un texto.
        let content = b"hola\0 \xc3\xb1and\xc3\xba";
        let up = k.send(upload(&ana, &chat, "a.txt", content)).await;
        assert_eq!(up.status, StatusCode::CREATED, "{}", up.body);
        assert_eq!(up.body["attachment"]["kind"], "text");
        assert_eq!(up.body["attachment"]["textChars"], 10);
        let path = format!("/api/chat/attachments/{}/download", up.id("attachment"));
        assert_eq!(k.get(&ana, &path).await.raw, content);

        let big = vec![b'a'; 10 * 1024 * 1024 + 1];
        let big = k.send(upload(&ana, &chat, "b.txt", &big)).await;
        assert_eq!(big.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(big.body["error"]["code"], "too_large");
    }
}

#[tokio::test]
async fn a_conversation_and_a_project_hold_only_so_much() {
    for k in boot().await {
        let ana = k.setup().await;
        let own = k.belongings(&ana).await;
        let send = async || {
            k.send(upload(&ana, &own.conversation, "b.txt", b"hola"))
                .await
        };
        assert_eq!(send().await.status, StatusCode::CREATED);
        let almost = 50 * 1024 * 1024 - 1;
        let sql = "UPDATE chat_attachments SET size = ? WHERE id = ?";
        k.app.db.run(sql, params![almost, &own.file]).await.unwrap();
        let full = send().await;
        assert_eq!(full.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(full.body["error"]["code"], "too_large");

        let path = format!("/api/chat/projects/{}/documents", own.project);
        let add = async |content: &str| {
            let body = json!({ "name": "d", "content": content });
            k.call(&ana, POST, &path, body).await.status
        };
        assert_eq!(add("x").await, StatusCode::CREATED);
        let sql = "UPDATE chat_project_documents SET content = ? WHERE id = ?";
        let big = "a".repeat(4_999_990);
        k.app
            .db
            .run(sql, params![big, &own.document])
            .await
            .unwrap();
        assert_eq!(add("0123456789").await, StatusCode::PAYLOAD_TOO_LARGE);
    }
}

#[tokio::test]
async fn the_secret_of_an_automation_is_stored_encrypted_and_never_shown() {
    for k in boot().await {
        let ana = k.setup().await;
        let own = k.belongings(&ana).await;
        let path = format!("/api/chat/automations/{}", own.automation);
        let user = k.get(&ana, "/api/auth/me").await.id("user");
        let stored = || async {
            let found = automations::by_id(&k.app.db, &user, &own.automation).await;
            found.unwrap().unwrap().config
        };
        let first = stored().await;
        assert_eq!(k.app.encryptor.decrypt(&first.event_secret).unwrap(), KEY);
        let changed = k
            .call(
                &ana,
                PUT,
                &path,
                json!({ "name": "x", "rotateToken": true }),
            )
            .await;
        assert_eq!(changed.body["automation"]["hasEventSecret"], true);
        assert!(!changed.text().contains(KEY));
        let second = stored().await;
        assert_eq!(second.event_secret, first.event_secret);
        assert_ne!(second.event_token, first.event_token);
        // No puede quedar esperando avisos firmados sin tener con qué comprobarlos.
        let cleared = k
            .call(&ana, PUT, &path, json!({ "eventSecret": " " }))
            .await;
        assert_eq!(cleared.status, StatusCode::BAD_REQUEST);
        let open = json!({ "eventSecret": "", "eventAuth": "none" });
        let open = k.call(&ana, PUT, &path, open).await;
        assert_eq!(open.body["automation"]["hasEventSecret"], false);
    }
}
