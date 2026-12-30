//! La API de punta a punta, sin red: el alta, el ingreso y las sesiones, con sus guardas. Corre en SQLite y,
//! si `KRAVN_TEST_POSTGRES` trae un servidor de pruebas, también en PostgreSQL.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use kravn_gateway::{app, config::Env, crypto::new_id, params, services::App, services::Services};
use serde_json::{json, Value};
use std::net::SocketAddr;
use tower::ServiceExt;

struct Kravn {
    app: App,
    routes: Router,
    _dir: tempfile::TempDir,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    fn error(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or_default()
    }
    fn token(&self) -> String {
        self.body["token"].as_str().expect("hay token").to_owned()
    }
}

/// Un gateway nuevo por motor, con las variables dadas.
async fn boot(vars: &[(&str, &str)]) -> Vec<Kravn> {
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
    async fn send(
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

    async fn get(&self, path: &str, token: &str) -> Answer {
        let auth = format!("Bearer {token}");
        self.send(Method::GET, path, &[("authorization", &auth)], None)
            .await
    }
    async fn call(&self, method: Method, path: &str, token: &str, body: Option<Value>) -> Answer {
        let auth = format!("Bearer {token}");
        self.send(method, path, &[("authorization", &auth)], body)
            .await
    }
    async fn post(&self, path: &str, body: Value) -> Answer {
        self.send(Method::POST, path, &[], Some(body)).await
    }
    async fn login(&self, email: &str, password: &str) -> Answer {
        let body = json!({ "email": email, "password": password });
        self.post("/api/auth/login", body).await
    }
    /// Crea el primer administrador y devuelve su token.
    async fn setup(&self) -> String {
        let body = json!({ "email": "ana@b.co", "password": "12345678", "name": "Ana" });
        let answer = self.post("/api/setup", body).await;
        assert_eq!(answer.status, StatusCode::CREATED);
        answer.token()
    }
    async fn configure(&self, token: &str, patch: Value) {
        let answer = self
            .call(Method::PUT, "/api/settings", token, Some(patch))
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }
}

#[tokio::test]
async fn a_new_install_is_set_up_once() {
    for k in boot(&[]).await {
        let before = k.get("/api/bootstrap", "").await;
        assert_eq!(before.body["setupRequired"], true);
        let token = k.setup().await;
        let me = k.get("/api/auth/me", &token).await;
        assert_eq!(me.body["user"]["permissions"], json!(["*"]));
        assert_eq!(me.body["user"]["teams"], json!(["team_platform_admins"]));
        assert_eq!(
            k.get("/api/bootstrap", "").await.body["setupRequired"],
            false
        );
        let body = json!({ "email": "x@b.co", "password": "12345678" });
        let again = k.post("/api/setup", body).await;
        assert_eq!(
            (again.status, again.error()),
            (StatusCode::CONFLICT, "already_initialized")
        );
    }
}

#[tokio::test]
async fn the_admin_can_come_from_the_environment() {
    let vars = [
        ("KRAVN_ADMIN_EMAIL", "Root@B.co"),
        ("KRAVN_ADMIN_PASSWORD", "12345678"),
    ];
    for k in boot(&vars).await {
        assert_eq!(
            k.get("/api/bootstrap", "").await.body["setupRequired"],
            false
        );
        assert_eq!(
            k.login("root@b.co", "12345678").await.status,
            StatusCode::OK
        );
    }
}

#[tokio::test]
async fn a_closed_session_stops_working_at_once() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        let logout = k.call(Method::POST, "/api/auth/logout", &token, None).await;
        assert_eq!(logout.body, json!({ "ok": true }));
        let me = k.get("/api/auth/me", &token).await;
        assert_eq!(
            (me.status, me.error()),
            (StatusCode::UNAUTHORIZED, "token_revoked")
        );
    }
}

#[tokio::test]
async fn refreshing_replaces_the_token() {
    for k in boot(&[]).await {
        let old = k.setup().await;
        let new = k
            .call(Method::POST, "/api/auth/refresh", &old, None)
            .await
            .token();
        assert_eq!(k.get("/api/auth/me", &old).await.error(), "token_revoked");
        assert_eq!(k.get("/api/auth/me", &new).await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn everyone_sees_and_closes_only_their_own_sessions() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        k.configure(
            &ana,
            json!({ "auth": { "publicRegistrationEnabled": true } }),
        )
        .await;
        let body = json!({ "email": "beto@b.co", "password": "12345678" });
        let beto = k.post("/api/auth/register", body).await;
        assert_eq!(beto.status, StatusCode::CREATED);
        let beto = beto.token();
        let other = k.login("ana@b.co", "12345678").await.token();

        let mine = k.get("/api/auth/sessions", &ana).await.body;
        let mine = mine["sessions"].as_array().unwrap();
        assert_eq!(mine.len(), 2);
        assert_eq!(mine.iter().filter(|s| s["current"] == true).count(), 1);
        let jti = mine.iter().find(|s| s["current"] == true).unwrap()["jti"]
            .as_str()
            .unwrap();

        let path = format!("/api/auth/sessions/{jti}");
        let foreign = k.call(Method::DELETE, &path, &beto, None).await;
        assert_eq!(
            (foreign.status, foreign.error()),
            (StatusCode::NOT_FOUND, "not_found")
        );

        let closed = k
            .call(Method::POST, "/api/auth/sessions/revoke-others", &ana, None)
            .await;
        assert_eq!(closed.body, json!({ "ok": true, "revoked": 1 }));
        assert_eq!(k.get("/api/auth/me", &other).await.error(), "token_revoked");
        assert_eq!(k.get("/api/auth/me", &ana).await.status, StatusCode::OK);
        assert_eq!(k.get("/api/auth/me", &beto).await.status, StatusCode::OK);

        assert_eq!(
            k.call(Method::DELETE, &path, &ana, None).await.status,
            StatusCode::OK
        );
        assert_eq!(k.get("/api/auth/me", &ana).await.error(), "token_revoked");
    }
}

#[tokio::test]
async fn a_consumer_does_not_enter_the_console() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        k.configure(
            &ana,
            json!({ "auth": { "publicRegistrationEnabled": true } }),
        )
        .await;
        let body = json!({ "email": "beto@b.co", "password": "12345678" });
        let beto = k.post("/api/auth/register", body).await.token();
        for method in [Method::GET, Method::PUT] {
            let answer = k
                .call(method, "/api/settings", &beto, Some(json!({})))
                .await;
            assert_eq!(
                (answer.status, answer.error()),
                (StatusCode::FORBIDDEN, "not_platform_admin")
            );
        }
        assert_eq!(k.get("/api/settings", "").await.error(), "invalid_token");
        let none = k.send(Method::GET, "/api/settings", &[], None).await;
        assert_eq!(none.error(), "unauthenticated");
    }
}

#[tokio::test]
async fn a_disabled_account_is_out_even_with_a_valid_token() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.app
            .db
            .run("UPDATE users SET disabled = 1", &[])
            .await
            .unwrap();
        let me = k.get("/api/auth/me", &token).await;
        assert_eq!(
            (me.status, me.error()),
            (StatusCode::FORBIDDEN, "account_disabled")
        );
        k.app.db.run("DELETE FROM users", &[]).await.unwrap();
        assert_eq!(k.get("/api/auth/me", &token).await.error(), "unknown_user");
    }
}

#[tokio::test]
async fn an_idle_session_expires_and_stays_closed() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.configure(&token, json!({ "auth": { "idleTimeoutMinutes": 5 } }))
            .await;
        let old = "2020-01-01T00:00:00.000Z";
        k.app
            .db
            .run("UPDATE sessions SET last_seen_at = ?", params![old])
            .await
            .unwrap();
        assert_eq!(k.get("/api/auth/me", &token).await.error(), "session_idle");
        assert_eq!(k.get("/api/auth/me", &token).await.error(), "token_revoked");
    }
}

#[tokio::test]
async fn guessing_passwords_is_stopped_without_locking_the_owner_out() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.configure(
            &token,
            json!({ "auth": { "loginRateLimit": { "maxAttempts": 3 } } }),
        )
        .await;
        let from = |ip: &'static str, password: &'static str| {
            let body = json!({ "email": "ana@b.co", "password": password });
            let k = &k;
            async move {
                k.send(
                    Method::POST,
                    "/api/auth/login",
                    &[("x-forwarded-for", ip)],
                    Some(body),
                )
                .await
            }
        };
        assert_eq!(from("6.6.6.6", "mala").await.error(), "invalid_credentials");
        assert_eq!(from("6.6.6.6", "mala").await.error(), "invalid_credentials");
        let blocked = from("6.6.6.6", "mala").await;
        assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(blocked.headers.contains_key(header::RETRY_AFTER));
        // Esa IP ya no puede ni con la contraseña correcta; la dueña, desde otra, sí.
        assert_eq!(
            from("6.6.6.6", "12345678").await.error(),
            "too_many_attempts"
        );
        assert_eq!(from("7.7.7.7", "12345678").await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn hanging_up_does_not_hide_a_failed_attempt() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.configure(
            &token,
            json!({ "auth": { "loginRateLimit": { "maxAttempts": 3 } } }),
        )
        .await;
        for _ in 0..3 {
            // Se abandona apenas empieza, como quien corta la conexión.
            let attempt = k.login("ana@b.co", "mala");
            let _ = tokio::time::timeout(std::time::Duration::from_micros(1), attempt).await;
        }
        let blocked = async {
            while k.app.logins.blocked_for("ip:10.0.0.1", 3).await.is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        let limit = std::time::Duration::from_secs(10);
        tokio::time::timeout(limit, blocked)
            .await
            .expect("los intentos se contaron");
        assert_eq!(
            k.login("ana@b.co", "mala").await.error(),
            "too_many_attempts"
        );
    }
}

#[tokio::test]
async fn a_strange_byte_does_not_hide_the_client_ip() {
    for k in boot(&[]).await {
        k.setup().await;
        let mut req = Request::post("/api/auth/login")
            .header(
                "x-forwarded-for",
                header::HeaderValue::from_bytes(b"\x80, 6.6.6.6").unwrap(),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"email":"ana@b.co","password":"mala"}"#))
            .unwrap();
        let peer: SocketAddr = "10.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        k.routes.clone().oneshot(req).await.unwrap();
        assert!(k.app.logins.blocked_for("ip:6.6.6.6", 1).await.is_some());
        assert!(k.app.logins.blocked_for("ip:10.0.0.1", 1).await.is_none());
    }
}

#[tokio::test]
async fn passwords_cannot_be_turned_off_without_another_way_in() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        let patch = json!({ "auth": { "passwordLoginEnabled": false } });
        let answer = k
            .call(Method::PUT, "/api/settings", &token, Some(patch))
            .await;
        assert_eq!(
            (answer.status, answer.error()),
            (StatusCode::BAD_REQUEST, "passwordless_lockout")
        );
        assert_eq!(
            k.get("/api/bootstrap", "").await.body["passwordLoginEnabled"],
            true
        );
    }
}

#[tokio::test]
async fn an_sso_admin_email_cannot_be_registered_with_a_password() {
    use kravn_gateway::db::settings::{write, Document};
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.configure(
            &token,
            json!({ "auth": { "publicRegistrationEnabled": true } }),
        )
        .await;
        write(
            &k.app.db,
            Document::Auth,
            r#"{"adminEmails":["jefa@b.co"]}"#,
        )
        .await
        .unwrap();
        let body = json!({ "email": "Jefa@B.co", "password": "12345678" });
        assert_eq!(
            k.post("/api/auth/register", body).await.error(),
            "reserved_email"
        );
    }
}

#[tokio::test]
async fn a_cookie_session_needs_the_csrf_value_to_change_things() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        let cookie = format!("kravn_token={token}; kravn_csrf=abc");
        let read = k
            .send(Method::GET, "/api/auth/me", &[("cookie", &cookie)], None)
            .await;
        assert_eq!(read.status, StatusCode::OK);
        for headers in [
            vec![("cookie", cookie.as_str())],
            vec![("cookie", cookie.as_str()), ("x-csrf-token", "otro")],
        ] {
            let answer = k
                .send(Method::POST, "/api/auth/logout", &headers, None)
                .await;
            assert_eq!(
                (answer.status, answer.error()),
                (StatusCode::FORBIDDEN, "csrf")
            );
        }
        let headers = [("cookie", cookie.as_str()), ("x-csrf-token", "abc")];
        let answer = k
            .send(Method::POST, "/api/auth/logout", &headers, None)
            .await;
        assert_eq!(answer.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn scoped_tokens_do_not_open_the_control_api() {
    use kravn_gateway::auth::jwt::{Scope, Subject};
    for k in boot(&[]).await {
        k.setup().await;
        for scope in [Scope::Mcp, Scope::Handoff] {
            let subject = Subject {
                user_id: "u",
                email: "ana@b.co",
                role: "admin",
            };
            let (token, _) = k
                .app
                .jwt
                .sign(subject, Some(scope), time::Duration::HOUR)
                .unwrap();
            let answer = k.get("/api/auth/me", &token).await;
            assert_eq!(
                (answer.status, answer.error()),
                (StatusCode::FORBIDDEN, "wrong_scope")
            );
        }
    }
}

#[tokio::test]
async fn when_the_database_fails_the_door_stays_closed() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.app.db.close().await;
        assert_eq!(
            k.get("/api/auth/me", &token).await.status,
            StatusCode::UNAUTHORIZED
        );
        let answer = k.login("ana@b.co", "12345678").await;
        assert_eq!(
            (answer.status, answer.error()),
            (StatusCode::INTERNAL_SERVER_ERROR, "internal")
        );
    }
}

#[tokio::test]
async fn the_chat_role_does_not_serve_the_console() {
    for k in boot(&[("KRAVN_ROLE", "chat")]).await {
        let token = k.setup().await;
        assert_eq!(
            k.get("/api/settings", &token).await.status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(k.get("/", "").await.error(), "not_found");
    }
}

#[tokio::test]
async fn every_answer_carries_the_security_headers() {
    for k in boot(&[]).await {
        for path in ["/healthz", "/api/no-existe", "/api/auth/me"] {
            let answer = k.send(Method::GET, path, &[], None).await;
            assert_eq!(answer.headers["x-frame-options"], "DENY", "{path}");
            assert_eq!(answer.headers["vary"], "Origin", "{path}");
            assert!(answer.headers.contains_key("content-security-policy"));
        }
    }
}

#[tokio::test]
async fn only_the_configured_sites_can_read_the_api_from_a_browser() {
    let vars = [("KRAVN_CLIENT_URL", "https://chat.example")];
    for k in boot(&vars).await {
        let from = |origin: &'static str| {
            let k = &k;
            async move {
                k.send(Method::GET, "/healthz", &[("origin", origin)], None)
                    .await
            }
        };
        let own = from("https://chat.example").await;
        assert_eq!(
            own.headers["access-control-allow-origin"],
            "https://chat.example"
        );
        for foreign in ["https://evil.example", "https://chat.example.evil", "null"] {
            let answer = from(foreign).await;
            assert!(
                !answer.headers.contains_key("access-control-allow-origin"),
                "{foreign}"
            );
        }
        let headers = [
            ("origin", "https://chat.example"),
            ("access-control-request-method", "PUT"),
            ("access-control-request-headers", "authorization"),
        ];
        let preflight = k
            .send(Method::OPTIONS, "/api/settings", &headers, None)
            .await;
        assert_eq!(preflight.status, StatusCode::NO_CONTENT);
        assert_eq!(
            preflight.headers["access-control-allow-headers"],
            "authorization"
        );
    }
}
