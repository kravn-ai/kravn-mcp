//! Un gateway entero, sin red, para probar la API.
#![allow(dead_code)]

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use kravn_gateway::{app, config::Env, crypto::new_id, services::App, services::Services};
use serde_json::{json, Value};
use std::net::SocketAddr;
use tower::ServiceExt;

pub struct Kravn {
    pub app: App,
    pub routes: Router,
    _dir: tempfile::TempDir,
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Answer {
    pub fn error(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or_default()
    }
    pub fn token(&self) -> String {
        self.body["token"].as_str().expect("hay token").to_owned()
    }
}

/// Un gateway nuevo por motor, con las variables dadas.
pub async fn boot(vars: &[(&str, &str)]) -> Vec<Kravn> {
    let mut databases = vec![(String::new(), String::new())];
    if let Ok(url) = std::env::var("KRAVN_TEST_POSTGRES") {
        databases.push((url, format!("t_{}", new_id())));
    }
    let mut out = Vec::new();
    for (url, schema) in databases {
        let dir = tempfile::tempdir().unwrap();
        let mut all = std::collections::HashMap::new();
        for (key, value) in vars {
            all.insert(key.to_string(), value.to_string());
        }
        all.insert("KRAVN_DATA_DIR".into(), dir.path().display().to_string());
        all.insert("DATABASE_URL".into(), url);
        all.insert("KRAVN_DB_SCHEMA".into(), schema);
        let services = Services::start(Env::load(&all).unwrap()).await.unwrap();
        out.push(Kravn {
            routes: app(services.clone()),
            app: services,
            _dir: dir,
        });
    }
    out
}

impl Kravn {
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Answer {
        let mut req = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let mut req = req.body(body).unwrap();
        let peer: SocketAddr = "10.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        let res = self.routes.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or_default();
        Answer {
            status,
            headers,
            body,
        }
    }

    pub async fn get(&self, path: &str, token: &str) -> Answer {
        let auth = format!("Bearer {token}");
        self.send(Method::GET, path, &[("authorization", &auth)], None)
            .await
    }
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> Answer {
        let auth = format!("Bearer {token}");
        self.send(method, path, &[("authorization", &auth)], body)
            .await
    }
    pub async fn post(&self, path: &str, body: Value) -> Answer {
        self.send(Method::POST, path, &[], Some(body)).await
    }
    pub async fn login(&self, email: &str, password: &str) -> Answer {
        let body = json!({ "email": email, "password": password });
        self.post("/api/auth/login", body).await
    }
    /// Crea el primer administrador y devuelve su token.
    pub async fn setup(&self) -> String {
        let body = json!({ "email": "ana@b.co", "password": "12345678", "name": "Ana" });
        let answer = self.post("/api/setup", body).await;
        assert_eq!(answer.status, StatusCode::CREATED);
        answer.token()
    }
    /// Crea una cuenta y devuelve su id y su token.
    pub async fn account(&self, admin: &str, email: &str, role: &str) -> (String, String) {
        let body = json!({ "email": email, "password": "12345678", "role": role });
        let made = self
            .call(Method::POST, "/api/users", admin, Some(body))
            .await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
        let id = made.body["user"]["id"].as_str().unwrap().to_owned();
        (id, self.login(email, "12345678").await.token())
    }
    pub async fn configure(&self, token: &str, patch: Value) {
        let answer = self
            .call(Method::PUT, "/api/settings", token, Some(patch))
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }
}
