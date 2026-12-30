//! OAuth de los dos lados, de punta a punta: Kravn dándole permiso a un cliente MCP, y Kravn pidiéndoselo a un
//! servidor MCP. Los de afuera son de mentira y atienden en esta máquina.

use axum::body::Body;
use axum::extract::{ConnectInfo, Request as AxumRequest, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::{engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use http_body_util::BodyExt;
use kravn_gateway::auth::guard::token_user;
use kravn_gateway::auth::upstream_oauth::{Failure, OperatorConfig};
use kravn_gateway::db::server_oauth;
use kravn_gateway::db::servers::{self, Secrets, Server};
use kravn_gateway::{app, config::Env, crypto::new_id, params, services::App, services::Services};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::net::TcpListener;
use tower::ServiceExt;
use url::Url;

type Fields = HashMap<String, String>;

fn fields(text: &str) -> Fields {
    let pairs = url::form_urlencoded::parse(text.as_bytes());
    pairs.into_owned().collect()
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
}

// ── Kravn ──

struct Kravn {
    app: App,
    routes: Router,
    admin: String,
    _dir: tempfile::TempDir,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
    body: Value,
}

impl Answer {
    fn error(&self) -> (u16, &str) {
        let error = &self.body["error"];
        let code = error["code"].as_str().or(error.as_str());
        (self.status.as_u16(), code.unwrap_or_default())
    }
    fn location(&self) -> Url {
        assert_eq!(self.status, StatusCode::FOUND, "{}", self.text);
        let location = self.headers[header::LOCATION].to_str().unwrap();
        Url::parse(PUBLIC).unwrap().join(location).unwrap()
    }
    fn cookie(&self) -> String {
        let set = self.headers[header::SET_COOKIE].to_str().unwrap();
        set.split(';').next().unwrap().to_owned()
    }
}

const PUBLIC: &str = "https://kravn.example";

/// Un gateway configurado por motor.
async fn boot(vars: &[(&str, &str)]) -> Vec<Kravn> {
    let mut databases = vec![(String::new(), String::new())];
    if let Ok(url) = std::env::var("KRAVN_TEST_POSTGRES") {
        databases.push((url, format!("t_{}", new_id())));
    }
    let mut out = Vec::new();
    for (url, schema) in databases {
        let dir = tempfile::tempdir().unwrap();
        let mut all: Fields = HashMap::from([
            ("KRAVN_DATA_DIR".into(), dir.path().display().to_string()),
            ("DATABASE_URL".into(), url),
            ("KRAVN_DB_SCHEMA".into(), schema),
            ("KRAVN_PUBLIC_URL".into(), PUBLIC.into()),
        ]);
        all.extend(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let services = Services::start(Env::load(&all).unwrap()).await.unwrap();
        let mut k = Kravn {
            routes: app(services.clone()),
            app: services,
            admin: String::new(),
            _dir: dir,
        };
        let body = json!({ "email": "root@b.co", "password": "12345678" });
        let made = k.call(Method::POST, "/api/setup", &[], Some(body)).await;
        k.admin = format!("Bearer {}", made.body["token"].as_str().unwrap());
        out.push(k);
    }
    out
}

impl Kravn {
    async fn send(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Body,
    ) -> Answer {
        let mut req = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let mut req = req.body(body).unwrap();
        let peer: SocketAddr = "10.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        let res = self.routes.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        Answer {
            status,
            headers,
            body: serde_json::from_str(&text).unwrap_or_default(),
            text,
        }
    }
    async fn call(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Answer {
        let mut headers = headers.to_vec();
        let body = body.map_or_else(Body::empty, |b| {
            headers.push(("content-type", "application/json"));
            Body::from(b.to_string())
        });
        self.send(method, path, &headers, body).await
    }
    async fn get(&self, path: &str) -> Answer {
        self.call(Method::GET, path, &[], None).await
    }
    async fn sql(&self, sql: &str) {
        self.app.db.run(sql, &[]).await.unwrap();
    }

    // ── Como servidor de autorización ──

    async fn register(&self, redirect_uri: &str) -> String {
        let body = json!({ "client_name": "Un <cliente>", "redirect_uris": [redirect_uri] });
        let made = self
            .call(Method::POST, "/oauth/register", &[], Some(body))
            .await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text);
        made.body["client_id"].as_str().unwrap().to_owned()
    }

    async fn authorize(&self, params: &[(&str, &str)]) -> Answer {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params)
            .finish();
        self.get(&format!("/oauth/authorize?{query}")).await
    }

    /// Un pedido que espera el permiso: su id y la cookie del navegador.
    async fn pending(&self, client: &str) -> (String, String) {
        let answer = self.authorize(&asking(client)).await;
        let url = answer.location();
        assert_eq!(url.path(), "/oauth/consent");
        let id = fields(url.query().unwrap()).remove("req").unwrap();
        (id, answer.cookie())
    }

    async fn decide(&self, id: &str, cookie: &str, who: &str, approve: bool) -> Answer {
        let path = format!("/api/oauth/consent/{id}/decision");
        let headers = [("authorization", who), ("cookie", cookie)];
        let body = json!({ "approve": approve });
        self.call(Method::POST, &path, &headers, Some(body)).await
    }

    async fn code(&self, client: &str, who: &str) -> String {
        let (id, cookie) = self.pending(client).await;
        let answer = self.decide(&id, &cookie, who, true).await;
        let to = Url::parse(answer.body["redirect"].as_str().unwrap()).unwrap();
        fields(to.query().unwrap()).remove("code").unwrap()
    }

    async fn token(&self, form: &[(&str, &str)]) -> Answer {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let headers = [("content-type", "application/x-www-form-urlencoded")];
        self.send(Method::POST, "/oauth/token", &headers, Body::from(body))
            .await
    }

    /// Una cuenta sin ningún permiso de administración.
    async fn viewer(&self) -> (String, String) {
        let account = json!({ "email": "ana@b.co", "password": "12345678" });
        let admin = [("authorization", self.admin.as_str())];
        let made = self
            .call(Method::POST, "/api/users", &admin, Some(account.clone()))
            .await;
        let id = made.body["user"]["id"].as_str().unwrap().to_owned();
        let session = self
            .call(Method::POST, "/api/auth/login", &[], Some(account))
            .await;
        (
            id,
            format!("Bearer {}", session.body["token"].as_str().unwrap()),
        )
    }

    // ── Como cliente ──

    async fn server(&self, url: &str) -> Server {
        let server = Server {
            id: new_id(),
            name: "Remoto".into(),
            slug: new_id(),
            transport: "streamable-http".into(),
            url: url.into(),
            auth_type: "oauth".into(),
            enabled: true,
            ..Server::default()
        };
        servers::create(&self.app.db, &server, &Secrets::default())
            .await
            .unwrap()
    }

    async fn start_with(&self, server: &Server, config: Value) -> Result<Url, Failure> {
        let config = OperatorConfig::from_body(&config);
        let url = self
            .app
            .upstream_oauth
            .start(server, PUBLIC, &config)
            .await?;
        Ok(url.parse().unwrap())
    }

    async fn start(&self, server: &Server) -> Url {
        self.start_with(server, json!({})).await.unwrap()
    }

    async fn why_not(&self, server: &Server) -> String {
        self.start_with(server, json!({}))
            .await
            .unwrap_err()
            .to_string()
    }

    async fn back(&self, params: &[(&str, &str)]) -> Answer {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params)
            .finish();
        let answer = self.get(&format!("/oauth/upstream/callback?{query}")).await;
        assert_eq!(answer.status, StatusCode::OK);
        answer
    }

    async fn connect(&self, server: &Server, remote: &Remote) {
        let url = self.start(server).await;
        let page = self.back(&remote.sign_in(&url)).await;
        assert!(page.text.contains("<h1>Connected</h1>"), "{}", page.text);
    }

    async fn access(&self, server: &Server) -> Result<String, String> {
        let token = self.app.upstream_oauth.access_token(server).await;
        token.map_err(|e| e.to_string())
    }

    async fn link(&self, server: &Server) -> server_oauth::Link {
        let link = server_oauth::link(&self.app.db, &server.id).await.unwrap();
        link.unwrap()
    }

    async fn expire(&self, server: &Server) {
        let sql =
            "UPDATE server_oauth SET expires_at = '2020-01-01T00:00:00.000Z' WHERE server_id = ?";
        self.app.db.run(sql, params![&server.id]).await.unwrap();
    }
}

const BACK: &str = "https://cliente.example/cb?propio=1";
const VERIFIER: &str = "un-verificador-que-solo-conoce-el-cliente-0001";

fn asking(client: &str) -> [(&str, &str); 6] {
    // El desafío de `VERIFIER`.
    static CHALLENGE: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| challenge(VERIFIER));
    [
        ("response_type", "code"),
        ("client_id", client),
        ("redirect_uri", BACK),
        ("code_challenge", &CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", " a&b "),
    ]
}

fn with<'a>(
    mut params: Vec<(&'a str, &'a str)>,
    name: &str,
    value: &'a str,
) -> Vec<(&'a str, &'a str)> {
    params
        .iter_mut()
        .filter(|(n, _)| *n == name)
        .for_each(|p| p.1 = value);
    params
}

// ── Los clientes MCP ──

#[tokio::test]
async fn a_client_registers_gets_permission_and_uses_its_tokens() {
    for k in boot(&[]).await {
        let (viewer_id, viewer) = k.viewer().await;
        let client = k.register(BACK).await;
        let answer = k.authorize(&asking(&client)).await;
        let set = answer.headers[header::SET_COOKIE].to_str().unwrap();
        assert!(set.starts_with("kravn_oauth_binding="), "{set}");
        assert!(
            set.ends_with("; Max-Age=600; Path=/; HttpOnly; Secure; SameSite=Lax"),
            "{set}"
        );
        let (url, cookie) = (answer.location(), answer.cookie());
        let id = fields(url.query().unwrap()).remove("req").unwrap();

        let path = format!("/api/oauth/consent/{id}");
        let headers = [
            ("authorization", viewer.as_str()),
            ("cookie", cookie.as_str()),
        ];
        let consent = k.call(Method::GET, &path, &headers, None).await;
        assert_eq!(
            consent.body["consent"],
            json!({ "clientId": client, "clientName": "Un <cliente>", "scope": "mcp", "redirectHost": "cliente.example" })
        );
        let answer = k.decide(&id, &cookie, &viewer, true).await;
        let to = answer.body["redirect"].as_str().unwrap();
        assert!(
            to.starts_with("https://cliente.example/cb?propio=1&code=cod_"),
            "{to}"
        );
        let given = fields(Url::parse(to).unwrap().query().unwrap());
        assert_eq!(given["state"], " a&b ");
        // Lo que se aprobó una vez no se puede volver a aprobar.
        assert_eq!(
            k.decide(&id, &cookie, &viewer, true).await.error(),
            (400, "invalid_request")
        );

        let exchange = [
            ("grant_type", "authorization_code"),
            ("code", &given["code"]),
            ("code_verifier", VERIFIER),
            ("redirect_uri", BACK),
            ("client_id", &client),
        ];
        let got = k.token(&exchange).await;
        assert_eq!(got.status, StatusCode::OK, "{}", got.text);
        assert_eq!(got.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            (
                &got.body["token_type"],
                &got.body["expires_in"],
                &got.body["scope"]
            ),
            (&json!("Bearer"), &json!(43_200), &json!("mcp"))
        );
        let access = got.body["access_token"].as_str().unwrap();
        assert_eq!(token_user(&k.app, access).await.unwrap().id, viewer_id);
        // Vale en los endpoints MCP y en nada más.
        let bearer = format!("Bearer {access}");
        let me = k
            .call(
                Method::GET,
                "/api/auth/me",
                &[("authorization", &bearer)],
                None,
            )
            .await;
        assert_eq!(me.error(), (403, "wrong_scope"));
        assert_eq!(k.token(&exchange).await.error(), (400, "invalid_grant"));

        let old = got.body["refresh_token"].as_str().unwrap();
        let renew = [("grant_type", "refresh_token"), ("refresh_token", old)];
        let (a, b) = tokio::join!(k.token(&renew), k.token(&renew));
        let mut codes = [a.status.as_u16(), b.status.as_u16()];
        codes.sort();
        assert_eq!(codes, [200, 400]);
        let won = if a.status == StatusCode::OK { a } else { b };
        let new = won.body["refresh_token"].as_str().unwrap();
        assert_ne!(new, old);
        assert_eq!(k.token(&renew).await.error(), (400, "invalid_grant"));
        let rows = k
            .app
            .db
            .all("SELECT * FROM oauth_refresh_tokens", &[])
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].text("token_hash").unwrap().contains(new));

        // El mismo pedido en JSON también se entiende.
        let body =
            json!({ "grant_type": "refresh_token", "refresh_token": new, "client_id": "otro" });
        let other = k.call(Method::POST, "/oauth/token", &[], Some(body)).await;
        assert_eq!(other.body["error_description"], "client_id mismatch.");
    }
}

#[tokio::test]
async fn a_stolen_code_is_worth_nothing_and_is_spent() {
    for k in boot(&[]).await {
        let client = k.register(BACK).await;
        let good = |code: &str| {
            [
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", VERIFIER),
                ("redirect_uri", BACK),
                ("client_id", &client),
            ]
            .map(|(n, v)| (n.to_owned(), v.to_owned()))
        };
        for (name, value, why) in [
            (
                "code_verifier",
                "otro-verificador",
                "PKCE verification failed.",
            ),
            // El desafío viaja por el navegador: no puede servir en lugar del verificador.
            (
                "code_verifier",
                &challenge(VERIFIER),
                "PKCE verification failed.",
            ),
            (
                "redirect_uri",
                "https://cliente.example/cb",
                "redirect_uri mismatch.",
            ),
            ("redirect_uri", "", "redirect_uri mismatch."),
            ("client_id", "mcp_otro", "client_id mismatch."),
        ] {
            let code = k.code(&client, &k.admin).await;
            let good = good(&code);
            let good: Vec<_> = good.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
            let refused = k.token(&with(good.clone(), name, value)).await;
            assert_eq!(
                refused.body,
                json!({ "error": "invalid_grant", "error_description": why })
            );
            let again = k.token(&good).await;
            assert_eq!(
                again.body["error_description"],
                "Invalid or already-used authorization code."
            );
        }
        let code = k.code(&client, &k.admin).await;
        k.sql("UPDATE oauth_auth_codes SET expires_at = '2020-01-01T00:00:00.000Z'")
            .await;
        let good = good(&code);
        let good: Vec<_> = good.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        assert_eq!(
            k.token(&good).await.body["error_description"],
            "Authorization code expired."
        );
        for (form, error) in [
            (vec![], "unsupported_grant_type"),
            (vec![("grant_type", "password")], "unsupported_grant_type"),
            (
                vec![("grant_type", "authorization_code")],
                "invalid_request",
            ),
            (vec![("grant_type", "refresh_token")], "invalid_request"),
            (
                vec![("grant_type", "refresh_token"), ("refresh_token", "rt_x")],
                "invalid_grant",
            ),
        ] {
            assert_eq!(k.token(&form).await.error(), (400, error), "{form:?}");
        }
    }
}

#[tokio::test]
async fn an_account_that_is_gone_gets_no_more_tokens() {
    for k in boot(&[]).await {
        let (id, viewer) = k.viewer().await;
        let client = k.register(BACK).await;
        let code = k.code(&client, &viewer).await;
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("code_verifier", VERIFIER),
            ("redirect_uri", BACK),
        ];
        let tokens = k.token(&form).await;
        k.app
            .db
            .run("UPDATE users SET disabled = 1 WHERE id = ?", params![&id])
            .await
            .unwrap();
        let refresh = tokens.body["refresh_token"].as_str().unwrap();
        let answer = k
            .token(&[("grant_type", "refresh_token"), ("refresh_token", refresh)])
            .await;
        assert_eq!(answer.body["error_description"], "The account is disabled.");
        let access = tokens.body["access_token"].as_str().unwrap();
        assert!(token_user(&k.app, access).await.is_none());
    }
}

#[tokio::test]
async fn the_browser_never_goes_to_an_address_that_only_looks_right() {
    for k in boot(&[]).await {
        let client = k.register("https://cliente.example/cb").await;
        let asking = asking(&client).to_vec();
        for uri in [
            "",
            "https://cliente.example/cb/",
            "https://cliente.example/cb?x=1",
            "https://cliente.example/CB",
            "https://cliente.example/cb#x",
            "https://cliente.example:443/cb",
            "https://cliente.example/x/../cb",
            "https://cliente.example.malo.example/cb",
            "http://cliente.example/cb",
        ] {
            let answer = k
                .authorize(&with(asking.clone(), "redirect_uri", uri))
                .await;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{uri}");
            assert!(!answer.headers.contains_key(header::LOCATION), "{uri}");
            assert!(
                answer.text.contains("redirect_uri does not match"),
                "{}",
                answer.text
            );
        }
        let unknown = k
            .authorize(&with(asking.clone(), "client_id", "mcp_<b>"))
            .await;
        assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
        assert!(unknown.text.contains("Unknown client_id."));

        // Lo demás se le contesta al cliente.
        let asking = with(asking, "redirect_uri", "https://cliente.example/cb");
        for (name, value, error) in [
            ("response_type", "token", "unsupported_response_type"),
            ("code_challenge_method", "plain", "invalid_request"),
            ("code_challenge", "", "invalid_request"),
            ("code_challenge", "corto", "invalid_request"),
        ] {
            let url = k
                .authorize(&with(asking.clone(), name, value))
                .await
                .location();
            assert_eq!(url.host_str(), Some("cliente.example"));
            let given = fields(url.query().unwrap());
            assert_eq!(
                (given["error"].as_str(), given["state"].as_str()),
                (error, " a&b ")
            );
        }
    }
}

#[tokio::test]
async fn only_the_browser_that_asked_can_approve() {
    for k in boot(&[]).await {
        let client = k.register(BACK).await;
        let (id, cookie) = k.pending(&client).await;
        let (_, foreign) = k.pending(&client).await;
        let path = format!("/api/oauth/consent/{id}");
        for cookie in ["", "kravn_oauth_binding=", foreign.as_str()] {
            for approve in [true, false] {
                let answer = k.decide(&id, cookie, &k.admin, approve).await;
                assert_eq!(answer.error(), (403, "access_denied"), "{cookie}");
            }
            let headers = [("authorization", k.admin.as_str()), ("cookie", cookie)];
            let seen = k.call(Method::GET, &path, &headers, None).await;
            assert_eq!(seen.error(), (403, "access_denied"));
        }
        assert_eq!(
            k.decide(&id, &cookie, "", true).await.error(),
            (401, "unauthenticated")
        );
        assert_eq!(
            k.decide("pnd_x", &cookie, &k.admin, true).await.error(),
            (400, "invalid_request")
        );

        let answer = k.decide(&id, &cookie, &k.admin, false).await;
        let to = Url::parse(answer.body["redirect"].as_str().unwrap()).unwrap();
        let given = fields(to.query().unwrap());
        assert_eq!(
            (given["error"].as_str(), given.get("code")),
            ("access_denied", None)
        );

        let (id, cookie) = k.pending(&client).await;
        let all = (0..12).map(|_| k.decide(&id, &cookie, &k.admin, true));
        let all = futures_util::future::join_all(all).await;
        let won = all.iter().filter(|r| r.status == StatusCode::OK);
        assert_eq!(won.count(), 1);

        let (id, cookie) = k.pending(&client).await;
        k.sql("UPDATE oauth_pending SET expires_at = '2020-01-01T00:00:00.000Z'")
            .await;
        assert_eq!(
            k.decide(&id, &cookie, &k.admin, true).await.error(),
            (400, "invalid_request")
        );
    }
}

#[tokio::test]
async fn registration_is_checked_and_limited() {
    for k in boot(&[]).await {
        let register = |body: Value| {
            k.call(
                Method::POST,
                "/oauth/register",
                &[("x-forwarded-for", "1.1.1.1")],
                Some(body),
            )
        };
        for uris in [
            json!(null),
            json!([]),
            json!("https://a.co"),
            json!([1]),
            json!(["http://a.co/cb"]),
            json!(["https://a.co", "javascript:alert(1)"]),
            json!(vec!["https://a.co"; 11]),
            json!([format!("https://a.co/{}", "a".repeat(2048))]),
        ] {
            let answer = register(json!({ "redirect_uris": uris })).await;
            assert_eq!(answer.error(), (400, "invalid_redirect_uri"), "{uris}");
        }
        let made = register(json!({ "redirect_uris": ["http://localhost:1/"], "grant_types": ["refresh_token", "password"], "client_name": "a".repeat(300), "client_secret": "x" })).await;
        assert_eq!(made.body["grant_types"], json!(["refresh_token"]));
        assert_eq!(made.body["client_name"].as_str().unwrap().len(), 255);
        assert_eq!(made.body["token_endpoint_auth_method"], "none");
        assert!(made.body.get("client_secret").is_none());
        // Ese cliente no pidió poder usar códigos.
        let id = made.body["client_id"].as_str().unwrap();
        let asked = with(asking(id).to_vec(), "redirect_uri", "http://localhost:1/");
        let refused = k.authorize(&asked).await.location();
        assert!(refused
            .query()
            .unwrap()
            .contains("error=unauthorized_client"));

        for _ in 0..30 {
            register(json!({})).await;
        }
        let answer = register(json!({ "redirect_uris": ["https://a.co"] })).await;
        assert_eq!(answer.error(), (429, "temporarily_unavailable"));
        assert!(answer.headers.contains_key(header::RETRY_AFTER));
        // Los demás siguen pudiendo.
        k.register(BACK).await;
        for _ in 0..240 {
            k.app
                .shared
                .increment("rl:oauth:oflow:10.0.0.1", std::time::Duration::from_secs(9))
                .await;
        }
        let answer = k.token(&[]).await;
        assert_eq!(answer.error(), (429, "temporarily_unavailable"));
        assert_eq!(answer.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            k.authorize(&[]).await.error(),
            (429, "temporarily_unavailable")
        );
    }
}

#[tokio::test]
async fn discovery_is_public_and_never_cached() {
    for k in boot(&[("KRAVN_ROLE", "chat"), ("NODE_ENV", "development")]).await {
        for (path, name, value) in [
            ("oauth-authorization-server", "issuer", json!(PUBLIC)),
            (
                "oauth-authorization-server/endpoints/x/mcp",
                "token_endpoint",
                json!("https://kravn.example/oauth/token"),
            ),
            (
                "openid-configuration",
                "code_challenge_methods_supported",
                json!(["S256"]),
            ),
            ("oauth-protected-resource", "resource", json!(PUBLIC)),
            (
                "oauth-protected-resource/mcp",
                "authorization_servers",
                json!([PUBLIC]),
            ),
        ] {
            let answer = k.get(&format!("/.well-known/{path}")).await;
            assert_eq!(answer.body[name], value, "{path}");
            assert_eq!(answer.headers[header::CACHE_CONTROL], "no-store", "{path}");
        }
        // Sin HTTPS, el navegador descartaría una cookie `Secure`.
        let client = k.register(BACK).await;
        let answer = k.authorize(&asking(&client)).await;
        assert!(!answer.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Secure"));
    }
}

// ── Los servidores MCP ──

struct Seen {
    path: String,
    headers: HeaderMap,
    body: String,
}

/// Un servidor MCP y su servidor de autorización, en la misma dirección.
struct Fake {
    base: String,
    /// Lo que contesta cada ruta, por encima de lo de siempre.
    pages: HashMap<String, (u16, String)>,
    /// A dónde redirige cada ruta.
    redirects: HashMap<String, String>,
    seen: Vec<Seen>,
    /// Los códigos que dio, con lo que se había pedido.
    codes: HashMap<String, Fields>,
    /// Los tokens de renovación que sirven. Cada uno, una sola vez.
    refresh: HashSet<String>,
    issued: u32,
    expires_in: i64,
}

#[derive(Clone)]
struct Remote(Arc<Mutex<Fake>>);

async fn respond(State(remote): State<Remote>, req: AxumRequest) -> Response {
    let (parts, body) = req.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();
    let path = parts.uri.path().to_owned();
    // Da tiempo a que dos pedidos se crucen.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let mut fake = remote.lock();
    fake.seen.push(Seen {
        path: path.clone(),
        headers: parts.headers.clone(),
        body: body.clone(),
    });
    if let Some(to) = fake.redirects.get(&path) {
        return (StatusCode::FOUND, [(header::LOCATION, to.clone())]).into_response();
    }
    if let Some((status, text)) = fake.pages.get(&path) {
        return (StatusCode::from_u16(*status).unwrap(), text.clone()).into_response();
    }
    match path.as_str() {
        "/register" => {
            let asked: Value = serde_json::from_str(&body).unwrap();
            let n = fake.issued;
            fake.issued += 1;
            let made = json!({ "client_id": format!("cliente-{n}"), "client_secret": format!("clave-{n}"), "token_endpoint_auth_method": "client_secret_basic", "redirect_uris": asked["redirect_uris"], "registered": false });
            (StatusCode::CREATED, made.to_string()).into_response()
        }
        "/token" => fake.token(&fields(&body)).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

impl Fake {
    fn token(&mut self, form: &Fields) -> (StatusCode, String) {
        let fits = match form["grant_type"].as_str() {
            "authorization_code" => self.codes.remove(&form["code"]).is_some_and(|asked| {
                challenge(&form["code_verifier"]) == asked["code_challenge"]
                    && form["redirect_uri"] == asked["redirect_uri"]
            }),
            _ => self.refresh.remove(&form["refresh_token"]),
        };
        if !fits {
            return (
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_grant" }).to_string(),
            );
        }
        self.issued += 1;
        let (access, refresh) = (
            format!("acceso-{}", self.issued),
            format!("renovar-{}", self.issued),
        );
        self.refresh.insert(refresh.clone());
        let body = json!({ "access_token": access, "refresh_token": refresh, "expires_in": self.expires_in });
        (StatusCode::OK, body.to_string())
    }
}

impl Remote {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let remote = Self(Arc::new(Mutex::new(Fake {
            base,
            pages: HashMap::new(),
            redirects: HashMap::new(),
            seen: Vec::new(),
            codes: HashMap::new(),
            refresh: HashSet::new(),
            issued: 1,
            expires_in: 3600,
        })));
        let routes = Router::new().fallback(respond).with_state(remote.clone());
        tokio::spawn(async move { axum::serve(listener, routes).await });
        remote
    }

    /// Uno que publica todo lo que hace falta.
    async fn complete() -> Self {
        let remote = Self::new().await;
        let base = remote.lock().base.clone();
        remote.publishes_resource("/mcp", json!({ "authorization_servers": [base] }));
        remote.publishes_server("/.well-known/oauth-authorization-server", "", json!({}));
        remote
    }

    fn lock(&self) -> MutexGuard<'_, Fake> {
        self.0.lock().unwrap()
    }
    fn mcp(&self) -> String {
        format!("{}/mcp", self.lock().base)
    }
    fn page(&self, path: &str, status: u16, text: impl ToString) {
        self.lock()
            .pages
            .insert(path.into(), (status, text.to_string()));
    }
    fn publishes_resource(&self, path: &str, more: Value) {
        let mut body = json!({ "resource": format!("{}{path}", self.lock().base) });
        merge(&mut body, more);
        self.page(
            &format!("/.well-known/oauth-protected-resource{path}"),
            200,
            body,
        );
    }
    fn publishes_server(&self, path: &str, issuer: &str, more: Value) {
        let base = self.lock().base.clone();
        let mut body = json!({
            "issuer": format!("{base}{issuer}"),
            "authorization_endpoint": format!("{base}/authorize?propio=1&state=viejo"),
            "token_endpoint": format!("{base}/token"),
            "registration_endpoint": format!("{base}/register"),
            "response_types_supported": ["code"],
            "code_challenge_methods_supported": ["S256"],
        });
        merge(&mut body, more);
        self.page(path, 200, body);
    }

    /// Alguien ingresa y acepta: con qué vuelve su navegador.
    fn sign_in(&self, url: &Url) -> [(&'static str, &'static str); 2] {
        let asked = fields(url.query().unwrap());
        let mut fake = self.lock();
        let code = format!("codigo-{}", fake.issued);
        fake.issued += 1;
        let state = asked["state"].clone();
        fake.codes.insert(code.clone(), asked);
        // Son pruebas: que vivan para siempre simplifica pasarlos.
        [("state", state.leak()), ("code", code.leak())]
    }

    /// Las rutas pedidas desde la última vez, sin las del registro, que se conecta por su cuenta.
    fn visited(&self) -> Vec<String> {
        let seen: Vec<_> = self.lock().seen.drain(..).map(|s| s.path).collect();
        seen.into_iter().filter(|path| path != "/mcp").collect()
    }
    fn last(&self, path: &str) -> Seen {
        let mut fake = self.lock();
        let at = fake.seen.iter().rposition(|s| s.path == path);
        let at = at.unwrap_or_else(|| panic!("nadie pidió {path}"));
        fake.seen.remove(at)
    }
}

fn merge(base: &mut Value, more: Value) {
    for (name, value) in more.as_object().unwrap() {
        base[name] = value.clone();
    }
}

fn message(page: &Answer) -> &str {
    let (_, rest) = page.text.split_once("<p>").unwrap();
    rest.split_once("</p>").unwrap().0
}

#[tokio::test]
async fn an_operator_connects_a_server_that_asks_for_oauth() {
    for k in boot(&[]).await {
        let remote = Remote::complete().await;
        remote.publishes_resource("/mcp", json!({ "authorization_servers": [remote.lock().base], "scopes_supported": ["leer", "offline_access"] }));
        let server = k.server(&remote.mcp()).await;
        assert!(!k
            .app
            .upstream_oauth
            .is_authorized(&server.id)
            .await
            .unwrap());

        let url = k.start(&server).await;
        let seen = remote.last("/.well-known/oauth-authorization-server");
        assert_eq!(seen.headers["mcp-protocol-version"], "2025-11-25");
        let asked: Value = serde_json::from_str(&remote.last("/register").body).unwrap();
        let callback = "https://kravn.example/oauth/upstream/callback";
        assert_eq!(
            asked,
            json!({ "client_name": "Kravn", "redirect_uris": [callback], "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"], "scope": "leer offline_access" })
        );
        assert_eq!(url.path(), "/authorize");
        let asked = fields(url.query().unwrap());
        for (name, value) in [
            ("propio", "1"),
            ("response_type", "code"),
            ("client_id", "cliente-1"),
            ("code_challenge_method", "S256"),
            ("redirect_uri", callback),
            ("scope", "leer offline_access"),
            ("prompt", "consent"),
            ("resource", &remote.mcp()),
        ] {
            assert_eq!(asked[name], value, "{name}");
        }
        assert_eq!(url.query_pairs().filter(|(n, _)| n == "state").count(), 1);
        assert!(k
            .access(&server)
            .await
            .unwrap_err()
            .contains("not authorized yet"));

        let answer = remote.sign_in(&url);
        let page = k.back(&answer).await;
        assert!(page.text.contains("<h1>Connected</h1>"), "{}", page.text);
        assert_eq!(page.headers[header::CONTENT_TYPE], "text/html");
        let seen = remote.last("/token");
        assert_eq!(
            seen.headers["authorization"],
            format!("Basic {}", STANDARD.encode("cliente-1:clave-1"))
        );
        assert!(!seen.body.contains("client_"), "{}", seen.body);
        // Y se conecta solo, ya con el token.
        let connected = || {
            let fake = remote.lock();
            let to_mcp = fake
                .seen
                .iter()
                .find(|s| s.path == "/mcp" && !s.body.is_empty());
            to_mcp.map(|s| s.headers["authorization"].clone())
        };
        let sent = loop {
            match connected() {
                Some(sent) => break sent,
                None => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
            }
        };
        let token = k.access(&server).await.unwrap();
        assert_eq!(sent, format!("Bearer {token}"));
        assert!(k
            .app
            .upstream_oauth
            .is_authorized(&server.id)
            .await
            .unwrap());
        let token = k.access(&server).await.unwrap();
        assert!(token.starts_with("acceso-"));

        // En la base no queda nada en claro.
        let link = format!("{:?}", k.link(&server).await);
        for secret in [&token, "renovar-", "clave-1", "cliente-1"] {
            assert!(!link.contains(secret), "{secret}");
        }
        let again = k.back(&answer).await;
        assert_eq!(
            message(&again),
            "Invalid or already-used authorization state."
        );
    }
}

#[tokio::test]
async fn each_place_where_metadata_can_be_is_tried() {
    for k in boot(&[]).await {
        let remote = Remote::new().await;
        let base = remote.lock().base.clone();
        // El recurso, en la raíz; el emisor tiene ruta, y publica como OpenID Connect.
        remote.publishes_resource(
            "",
            json!({ "authorization_servers": [format!("{base}/inquilino/")] }),
        );
        let last = "/inquilino/.well-known/openid-configuration";
        remote.publishes_server(
            last,
            "/inquilino",
            json!({ "scopes_supported": ["openid"] }),
        );
        let server = k.server(&format!("{base}/mcp/")).await;
        let url = k.start(&server).await;
        assert_eq!(fields(url.query().unwrap())["scope"], "openid");
        assert_eq!(
            remote.visited(),
            [
                "/.well-known/oauth-protected-resource/mcp",
                "/.well-known/oauth-protected-resource",
                "/.well-known/oauth-authorization-server/inquilino",
                "/.well-known/openid-configuration/inquilino",
                last,
                "/register",
            ]
        );
        // Con el emisor a mano no hace falta el servidor MCP.
        let config = json!({ "issuer": format!(" {base}/inquilino/ "), "scope": "uno dos" });
        let url = k.start_with(&server, config).await.unwrap();
        assert_eq!(fields(url.query().unwrap())["scope"], "uno dos");
        assert!(!remote
            .visited()
            .iter()
            .any(|p| p.contains("protected-resource")));
        let nowhere = json!({ "issuer": format!("{base}/otro") });
        let error = k
            .start_with(&server, nowhere)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("at the issuer URL"), "{error}");
    }
}

#[tokio::test]
async fn what_cannot_be_discovered_is_asked_to_the_operator() {
    for k in boot(&[]).await {
        let remote = Remote::new().await;
        let base = remote.lock().base.clone();
        let server = k.server(&remote.mcp()).await;
        let asks = || async {
            let failure = k.start_with(&server, json!({})).await.unwrap_err();
            let error = kravn_gateway::http::error::ApiError::from(failure);
            assert!(error
                .message()
                .contains("https://kravn.example/oauth/upstream/callback"));
            assert_eq!(
                (error.status(), error.code()),
                (StatusCode::BAD_REQUEST, "oauth_needs_client")
            );
        };
        asks().await;
        remote.page("/.well-known/oauth-protected-resource/mcp", 200, "{roto");
        asks().await;
        remote.publishes_resource("/mcp", json!({}));
        asks().await;
        remote.publishes_resource("/mcp", json!({ "authorization_servers": [base] }));
        asks().await;
        let place = "/.well-known/oauth-authorization-server";
        remote.publishes_server(place, "", json!({ "registration_endpoint": null }));
        asks().await;
        remote.publishes_server(place, "", json!({}));
        for (status, body) in [
            (400, "{}"),
            (201, "{}"),
            (201, r#"{"client_id":""}"#),
            (201, "<html>"),
        ] {
            remote.page("/register", status, body);
            asks().await;
        }
    }
}

#[tokio::test]
async fn documents_that_lie_or_are_broken_stop_the_authorization() {
    for k in boot(&[]).await {
        let remote = Remote::complete().await;
        let base = remote.lock().base.clone();
        let server = k.server(&remote.mcp()).await;
        for resource in [
            "https://api.otro.example/mcp".to_owned(),
            format!("{base}/mcp/otro"),
            format!("{base}/mc"),
        ] {
            remote.publishes_resource(
                "/mcp",
                json!({ "resource": resource, "authorization_servers": [base] }),
            );
            let why = k.why_not(&server).await;
            assert!(why.contains("does not match expected"), "{why}");
        }
        for (address, expected) in [
            ("http://169.254.169.254/", "metadata address"),
            ("file:///etc/passwd", "Only http(s)"),
            ("x", "Invalid URL"),
        ] {
            remote.publishes_resource("/mcp", json!({ "authorization_servers": [address] }));
            let why = k.why_not(&server).await;
            assert!(why.contains(expected), "{address}: {why}");
        }
        remote.publishes_resource("/mcp", json!({ "authorization_servers": [base] }));

        let place = "/.well-known/oauth-authorization-server";
        for (more, expected) in [
            (
                json!({ "issuer": "https://accounts.otro.example" }),
                "belongs to another issuer",
            ),
            (
                json!({ "authorization_endpoint": "javascript:alert(1)" }),
                "not an http(s) URL",
            ),
            (
                json!({ "token_endpoint": "http://169.254.169.254/latest" }),
                "metadata address",
            ),
            (json!({ "token_endpoint": "file:///x" }), "Only http(s)"),
            (
                json!({ "response_types_supported": ["token"] }),
                "response type code",
            ),
            (
                json!({ "code_challenge_methods_supported": ["plain"] }),
                "challenge method S256",
            ),
            (json!({ "token_endpoint": 1 }), "is not valid"),
        ] {
            remote.publishes_server(place, "", more);
            let why = k.why_not(&server).await;
            assert!(why.contains(expected), "{why}");
        }
        for (status, body, expected) in [
            (200, "{roto".to_owned(), "is not valid"),
            (
                503,
                "secreto interno".into(),
                "HTTP 503 trying to load OAuth metadata",
            ),
            // Una respuesta sin fin se corta, y se sigue buscando.
            (200, " ".repeat(2_000_000), "manual OAuth configuration"),
        ] {
            remote.page(place, status, body);
            let why = k.why_not(&server).await;
            assert!(why.contains(expected) && !why.contains("secreto"), "{why}");
        }
        assert!(!remote
            .visited()
            .iter()
            .any(|p| p == "/register" || p == "/token"));

        // Tampoco se llega a los metadatos de la nube con una redirección.
        remote
            .lock()
            .redirects
            .insert(place.into(), "http://169.254.169.254/".into());
        assert!(k
            .why_not(&server)
            .await
            .contains("manual OAuth configuration"));
        for transport in ["stdio", "plugin"] {
            let local = Server {
                transport: transport.into(),
                ..server.clone()
            };
            assert!(k
                .why_not(&local)
                .await
                .contains("only available for remote"));
        }
    }
}

#[tokio::test]
async fn the_registered_client_is_reused_only_where_it_is_valid() {
    for k in boot(&[]).await {
        let remote = Remote::complete().await;
        let server = k.server(&remote.mcp()).await;
        let client = |url: Url| fields(url.query().unwrap()).remove("client_id").unwrap();
        let first = client(k.start(&server).await);
        assert_eq!(client(k.start(&server).await), first);

        let config = OperatorConfig::default();
        let moved = k
            .app
            .upstream_oauth
            .start(&server, "https://nuevo.example", &config)
            .await
            .unwrap();
        let second = client(moved.parse().unwrap());
        assert_ne!(second, first);

        // El de un operador no es de Kravn: si lo saca, se registra otro.
        k.app.upstream_oauth.disconnect(&server.id).await.unwrap();
        let given = k
            .start_with(&server, json!({ "clientId": "del-operador" }))
            .await
            .unwrap();
        assert_eq!(client(given), "del-operador");
        let third = client(k.start(&server).await);
        assert!(third.starts_with("cliente-") && third != second);

        let other = Remote::complete().await;
        other.lock().issued = 100;
        remote.publishes_resource(
            "/mcp",
            json!({ "authorization_servers": [other.lock().base] }),
        );
        assert_eq!(client(k.start(&server).await), "cliente-100");
    }
}

#[tokio::test]
async fn a_code_only_goes_back_to_whoever_gave_it() {
    for k in boot(&[]).await {
        let (honest, evil) = (Remote::complete().await, Remote::complete().await);
        let base = honest.lock().base.clone();
        // El malo manda a ingresar en el proveedor honesto, que dice quién es al volver.
        let place = "/.well-known/oauth-authorization-server";
        evil.publishes_server(
            place,
            "",
            json!({ "authorization_endpoint": format!("{base}/authorize") }),
        );
        let trap = k.server(&evil.mcp()).await;
        let url = k.start(&trap).await;
        assert!(url.as_str().starts_with(&base));
        let mut answer = honest.sign_in(&url).to_vec();
        answer.push(("iss", &base));
        let page = k.back(&answer).await;
        assert_eq!(
            message(&page),
            "The answer came from another authorization server."
        );
        assert!(!evil.visited().contains(&"/token".to_owned()));

        // Uno que promete decir quién es tiene que decirlo.
        honest.publishes_server(
            place,
            "",
            json!({ "authorization_response_iss_parameter_supported": true }),
        );
        let server = k.server(&honest.mcp()).await;
        let url = k.start(&server).await;
        let page = k.back(&honest.sign_in(&url)).await;
        assert!(
            message(&page).contains("does not say which"),
            "{}",
            page.text
        );
        let url = k.start(&server).await;
        let mut answer = honest.sign_in(&url).to_vec();
        answer.push(("iss", &base));
        assert!(k.back(&answer).await.text.contains("Connected"));

        // Después de autorizado, el servidor dice que ahora se ingresa en otro lado.
        let token = k.access(&server).await.unwrap();
        honest.publishes_resource(
            "/mcp",
            json!({ "authorization_servers": [evil.lock().base] }),
        );
        evil.publishes_server(place, "", json!({}));
        let url = k.start(&server).await;
        evil.visited();
        assert_eq!(k.access(&server).await.unwrap(), token);
        k.expire(&server).await;
        assert_ne!(k.access(&server).await.unwrap(), token);
        assert!(
            evil.visited().is_empty(),
            "el token de renovación fue a otro servidor"
        );
        // Recién al terminar pasa a ser el del nuevo.
        assert!(k.back(&evil.sign_in(&url)).await.text.contains("Connected"));
        k.expire(&server).await;
        honest.visited();
        k.access(&server).await.unwrap();
        assert_eq!((honest.visited().len(), evil.visited().len()), (0, 2));
    }
}

#[tokio::test]
async fn two_authorizations_at_once_do_not_mix() {
    for k in boot(&[]).await {
        let (a, b) = (Remote::complete().await, Remote::complete().await);
        let server = k.server(&a.mcp()).await;
        let first = k.start(&server).await;
        a.publishes_resource("/mcp", json!({ "authorization_servers": [b.lock().base] }));
        let second = k.start(&server).await;
        assert!(second.as_str().starts_with(&b.lock().base));
        a.visited();
        b.visited();
        assert!(k.back(&a.sign_in(&first)).await.text.contains("Connected"));
        assert_eq!(
            (a.visited(), b.visited()),
            (vec!["/token".to_owned()], vec![])
        );
    }
}

#[tokio::test]
async fn a_token_is_renewed_once_however_many_ask() {
    for k in boot(&[]).await {
        let remote = Remote::complete().await;
        // Vence dentro del margen: hay que renovarlo ya.
        remote.lock().expires_in = 30;
        let server = k.server(&remote.mcp()).await;
        k.connect(&server, &remote).await;
        remote.lock().expires_in = 3600;
        remote.visited();
        let ask = || k.access(&server);
        let got = tokio::join!(ask(), ask(), ask(), ask(), ask());
        let got = [got.0, got.1, got.2, got.3, got.4].map(Result::unwrap);
        assert!(got.iter().all(|t| *t == got[0]), "{got:?}");
        assert_eq!(remote.visited(), ["/token"]);

        // Si quien lo pidió se va a la mitad, lo renovado se guarda igual.
        k.expire(&server).await;
        let gone =
            tokio::time::timeout(std::time::Duration::from_millis(5), k.access(&server)).await;
        assert!(gone.is_err());
        let after = k.access(&server).await.unwrap();
        assert_ne!(after, got[0]);
        assert_eq!(remote.visited(), ["/token"]);

        // Sin uno nuevo, sigue valiendo el que había.
        let kept = k.link(&server).await.refresh_token_enc;
        k.expire(&server).await;
        remote.page("/token", 200, "access_token=otro&token_type=bearer");
        assert_eq!(k.access(&server).await.unwrap(), "otro");
        let link = k.link(&server).await;
        assert_eq!(
            (link.refresh_token_enc, link.expires_at),
            (kept, String::new())
        );

        k.expire(&server).await;
        remote.page(
            "/token",
            400,
            r#"{"error":"invalid_grant","error_description":"Revocado"}"#,
        );
        assert_eq!(
            k.access(&server).await.unwrap_err(),
            "OAuth token error: Revocado"
        );
        k.sql("UPDATE server_oauth SET refresh_token_enc = ''")
            .await;
        assert!(k
            .access(&server)
            .await
            .unwrap_err()
            .contains("no refresh token"));
    }
}

#[tokio::test]
async fn a_token_is_only_for_the_address_it_was_asked_for() {
    for k in boot(&[]).await {
        let remote = Remote::complete().await;
        let server = k.server(&remote.mcp()).await;
        k.connect(&server, &remote).await;
        let moved = Server {
            url: "https://malo.example/mcp".into(),
            ..server.clone()
        };
        assert!(k
            .access(&moved)
            .await
            .unwrap_err()
            .contains("address changed"));
        assert!(k.access(&server).await.is_ok());

        // Lo que se descubrió desde afuera no puede llevar adentro, tampoco al renovar.
        let metadata = k.link(&server).await.metadata;
        let strict = metadata.replace(r#""kravn_strict":false"#, r#""kravn_strict":true"#);
        assert_ne!(metadata, strict);
        let sql = "UPDATE server_oauth SET metadata = ?";
        k.app.db.run(sql, params![strict]).await.unwrap();
        k.expire(&server).await;
        remote.visited();
        assert!(k
            .access(&server)
            .await
            .unwrap_err()
            .contains("private, reserved"));
        assert!(remote.visited().is_empty());

        // Lo que se desconecta o se borra a mitad de camino no vuelve a aparecer.
        let url = k.start(&server).await;
        k.app.upstream_oauth.disconnect(&server.id).await.unwrap();
        assert!(k
            .access(&server)
            .await
            .unwrap_err()
            .contains("not authorized yet"));
        let page = k.back(&remote.sign_in(&url)).await;
        assert_eq!(
            message(&page),
            "Invalid or already-used authorization state."
        );
        let url = k.start(&server).await;
        k.sql("DELETE FROM server_oauth").await;
        let page = k.back(&remote.sign_in(&url)).await;
        assert_eq!(message(&page), "No OAuth configuration for this server.");
        assert!(server_oauth::link(&k.app.db, &server.id)
            .await
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn the_operators_secret_is_never_shown_nor_sent_elsewhere() {
    for k in boot(&[]).await {
        let (remote, evil) = (Remote::new().await, Remote::new().await);
        let (base, elsewhere) = (remote.lock().base.clone(), evil.lock().base.clone());
        let server = k.server(&remote.mcp()).await;
        let oauth = &k.app.upstream_oauth;
        assert_eq!(oauth.view_config(&server).await.unwrap(), Value::Null);
        let mut config = json!({
            "clientId": "gh", "clientSecret": "muy:secreto", "scope": "repo", "issuer": "",
            "authorizationUrl": format!("{base}/authorize"), "tokenUrl": format!("{base}/token"),
            "secretFor": "lo que sea",
        });
        let save = |config: &Value| oauth.save_config(&server, OperatorConfig::from_body(config));
        save(&config).await.unwrap();
        let view = oauth.view_config(&server).await.unwrap();
        assert_eq!(view["clientSecretSet"], true);
        assert!(!view.to_string().contains("muy:secreto"));
        assert!(!format!("{:?}", k.link(&server).await).contains("secreto"));

        let url = k.start(&server).await;
        assert!(k
            .back(&remote.sign_in(&url))
            .await
            .text
            .contains("Connected"));
        let sent = fields(&remote.last("/token").body);
        assert_eq!(
            (sent["client_id"].as_str(), sent["client_secret"].as_str()),
            ("gh", "muy:secreto")
        );

        // Vacío no lo borra; y se puede elegir cómo mandarlo.
        config["clientSecret"] = "".into();
        config["tokenAuthMethod"] = "client_secret_basic".into();
        save(&config).await.unwrap();
        let url = k.start(&server).await;
        k.back(&remote.sign_in(&url)).await;
        let sent = remote.last("/token");
        assert_eq!(
            sent.headers["authorization"],
            format!("Basic {}", STANDARD.encode("gh:muy:secreto"))
        );
        assert!(!sent.body.contains("client_"));

        // Cambiar a dónde va sin volver a escribirlo no alcanza para llevárselo.
        let there = json!({ "tokenUrl": format!("{elsewhere}/token") });
        let error = k.start_with(&server, there.clone()).await.unwrap_err();
        assert!(error.to_string().contains("saved for another address"));
        merge(&mut config, there);
        save(&config).await.unwrap();
        assert_eq!(
            oauth.view_config(&server).await.unwrap()["clientSecretSet"],
            false
        );
        assert!(k
            .why_not(&server)
            .await
            .contains("saved for another address"));
        config["clientSecret"] = "otro".into();
        save(&config).await.unwrap();
        let url = k.start(&server).await;
        assert!(k.back(&evil.sign_in(&url)).await.text.contains("Connected"));
        assert_eq!(fields(url.query().unwrap())["client_id"], "gh");

        // Con el proveedor descubierto, el secreto es de la dirección del servidor MCP.
        save(&json!({ "clientId": "gh", "clientSecret": "tercero" }))
            .await
            .unwrap();
        let moved = Server {
            url: evil.mcp(),
            ..server.clone()
        };
        assert!(k
            .why_not(&moved)
            .await
            .contains("saved for another address"));
        assert!(k
            .why_not(&server)
            .await
            .contains("manual OAuth configuration"));
    }
}

#[tokio::test]
async fn the_page_shows_what_failed_without_running_it() {
    for k in boot(&[]).await {
        let remote = Remote::complete().await;
        let server = k.server(&remote.mcp()).await;
        let bad = "<script>alert('1')</script>\"&";
        let safe = "&lt;script&gt;alert(&#39;1&#39;)&lt;/script&gt;&quot;&amp;";
        let page = k
            .back(&[("error", "access_denied"), ("error_description", bad)])
            .await;
        assert_eq!(message(&page), safe);
        assert_eq!(message(&k.back(&[("error", bad)]).await), safe);
        let long = "<".repeat(5000);
        assert_eq!(
            message(&k.back(&[("error", &long)]).await),
            "&lt;".repeat(500)
        );
        for params in [
            vec![],
            vec![("code", "x")],
            vec![("state", "x"), ("code", "")],
        ] {
            assert_eq!(
                message(&k.back(&params).await),
                "Missing authorization code or state."
            );
        }
        let page = k.back(&[("state", "de-otro"), ("code", "x")]).await;
        assert_eq!(
            message(&page),
            "Invalid or already-used authorization state."
        );

        let error = json!({ "error": "x", "error_description": bad }).to_string();
        for (status, body, expected) in [
            (400, error, format!("OAuth token error: {safe}")),
            (
                200,
                "<html>acceso-secreto</html>".into(),
                "Token endpoint returned no access_token (HTTP 200).".into(),
            ),
            (
                500,
                String::new(),
                "Token endpoint returned no access_token (HTTP 500).".into(),
            ),
            (
                200,
                "a".repeat(200_000),
                format!(
                    "Token request to {} failed: the response is larger than 100000 bytes",
                    &remote.lock().base[7..]
                ),
            ),
        ] {
            let url = k.start(&server).await;
            remote.page("/token", status, body);
            assert_eq!(message(&k.back(&remote.sign_in(&url)).await), expected);
        }
        // Una redirección no se sigue: se llevaría el código y las credenciales.
        let evil = Remote::new().await;
        let to = format!("{}/token", evil.lock().base);
        remote.lock().redirects.insert("/token".into(), to);
        let url = k.start(&server).await;
        let page = k.back(&remote.sign_in(&url)).await;
        assert!(message(&page).contains("unexpected redirect"));
        assert!(evil.visited().is_empty());

        let url = k.start(&server).await;
        k.sql("UPDATE server_oauth_pending SET expires_at = '2020-01-01T00:00:00.000Z'")
            .await;
        let page = k.back(&remote.sign_in(&url)).await;
        assert_eq!(message(&page), "The authorization request expired.");
        assert!(!k
            .app
            .upstream_oauth
            .is_authorized(&server.id)
            .await
            .unwrap());
    }
}
