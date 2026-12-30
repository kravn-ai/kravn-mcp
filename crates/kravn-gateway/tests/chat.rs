//! Los modelos, los agentes y el chat de punta a punta: quién llega a qué, y qué queda guardado. Corre en SQLite y, si
//! `KRAVN_TEST_POSTGRES` trae un servidor de pruebas, también en PostgreSQL.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use kravn_gateway::db::llm;
use kravn_gateway::{app, config::Env, crypto::new_id, services::App, services::Services};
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
