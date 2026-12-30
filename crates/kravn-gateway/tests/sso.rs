//! El ingreso con el proveedor de la empresa, el aprovisionamiento y las métricas, de punta a punta: con un
//! proveedor OIDC de mentira en esta máquina, y respuestas SAML firmadas que genera `parity/vectors/saml.mjs`.

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use http_body_util::BodyExt;
use kravn_gateway::{app, config::Env, crypto::new_id, services::App, services::Services};
use rsa::pkcs1v15::SigningKey;
use rsa::signature::{SignatureEncoding, Signer};
use rsa::traits::PublicKeyParts;
use rsa::{Generate, PrivateKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{rustls, server::TlsStream, TlsAcceptor};
use tower::ServiceExt;
use url::Url;

// ── El proveedor de mentira ──

static KEYS: LazyLock<[PrivateKey; 2]> = LazyLock::new(|| [(); 2].map(|()| PrivateKey::generate()));

/// Lo que va a contestar en el próximo ingreso. Lo que no se cambia sale bien.
struct Idp {
    base: String,
    /// Con qué clave firma, y con qué nombre la publica.
    key: usize,
    header: Value,
    /// Se agregan a los datos del ID token. Un valor nulo saca ese dato.
    claims: Value,
    info: Value,
    metadata: Value,
    /// Reemplaza el ID token firmado.
    token: Option<fn(&str) -> String>,
    /// Con qué se pidió el ingreso.
    asked: HashMap<String, String>,
    calls: Vec<&'static str>,
}

type Shared = Arc<Mutex<Idp>>;

fn part(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(value.to_string())
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

fn merge(base: &mut Value, more: &Value) {
    for (name, value) in more.as_object().into_iter().flatten() {
        if value.is_null() {
            base.as_object_mut().unwrap().remove(name);
        } else {
            base[name] = value.clone();
        }
    }
}

async fn discovery(State(idp): State<Shared>) -> Json<Value> {
    let mut idp = idp.lock().unwrap();
    idp.calls.push("discovery");
    let base = &idp.base;
    let mut out = json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize?propio=1&state=viejo"),
        "token_endpoint": format!("{base}/token"),
        "userinfo_endpoint": format!("{base}/userinfo"),
        "jwks_uri": format!("{base}/jwks"),
    });
    merge(&mut out, &idp.metadata);
    Json(out)
}

async fn jwks(State(idp): State<Shared>) -> Json<Value> {
    let mut idp = idp.lock().unwrap();
    idp.calls.push("jwks");
    let key = &KEYS[idp.key];
    let number = |n: &rsa::BoxedUint| URL_SAFE_NO_PAD.encode(n.to_be_bytes_trimmed_vartime());
    Json(json!({ "keys": [
        { "kty": "oct", "k": "AAAA", "kid": "simetrica" },
        { "kty": "RSA", "use": "sig", "kid": format!("k{}", idp.key), "n": number(key.n()), "e": number(key.e()) },
    ]}))
}

async fn token(
    State(idp): State<Shared>,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, Json<Value>) {
    let mut idp = idp.lock().unwrap();
    idp.calls.push("token");
    let form: HashMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let given = headers[header::AUTHORIZATION].to_str().unwrap();
    let basic = STANDARD.encode("kravn-app:secreto%3Araro+%25");
    let proof = URL_SAFE_NO_PAD.encode(Sha256::digest(&form["code_verifier"]));
    let fits = given == format!("Basic {basic}")
        && form["code"] == "un código"
        && proof == idp.asked["code_challenge"]
        && form["redirect_uri"] == idp.asked["redirect_uri"];
    if !fits {
        let error = json!({ "error": "invalid_grant", "error_description": "No coincide" });
        return (StatusCode::BAD_REQUEST, Json(error));
    }
    let mut head = json!({ "alg": "RS256", "kid": format!("k{}", idp.key) });
    merge(&mut head, &idp.header);
    let mut claims = json!({
        "iss": idp.base, "sub": "u1", "aud": "kravn-app", "iat": now(), "exp": now() + 300,
        "nonce": idp.asked["nonce"],
    });
    merge(&mut claims, &idp.claims);
    let signed = format!("{}.{}", part(&head), part(&claims));
    let key = SigningKey::<rsa::sha2::Sha256>::new(KEYS[idp.key].clone());
    let signature = URL_SAFE_NO_PAD.encode(key.sign(signed.as_bytes()).to_bytes());
    let token = match idp.token {
        Some(forge) => forge(&signed),
        None => format!("{signed}.{signature}"),
    };
    let body = json!({ "token_type": "Bearer", "access_token": "acceso", "id_token": token });
    (StatusCode::OK, Json(body))
}

async fn userinfo(State(idp): State<Shared>, headers: HeaderMap) -> Json<Value> {
    assert_eq!(headers[header::AUTHORIZATION], "Bearer acceso");
    let mut info = json!({ "sub": "u1", "name": "Ana SSO", "email": "Ana.SSO@example.com" });
    merge(&mut info, &idp.lock().unwrap().info);
    Json(info)
}

struct Tls(TcpListener, TlsAcceptor);

impl axum::serve::Listener for Tls {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, SocketAddr) {
        loop {
            let (stream, peer) = self.0.accept().await.unwrap();
            if let Ok(stream) = self.1.accept(stream).await {
                return (stream, peer);
            }
        }
    }
    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

/// Atiende por HTTPS en `localhost.`, con un certificado que hay que agregar a los conocidos.
async fn identity_provider() -> (Shared, String) {
    let made = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    // Es el mismo motor que usa el gateway. Está marcado como viejo solo por no ser poscuántico.
    #[allow(deprecated)]
    let ring = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(ring)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let idp = Arc::new(Mutex::new(Idp {
        base: format!("https://localhost.:{port}"),
        key: 0,
        header: json!({}),
        claims: json!({}),
        info: json!({}),
        metadata: json!({}),
        token: None,
        asked: HashMap::new(),
        calls: Vec::new(),
    }));
    let routes = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/jwks", get(jwks))
        .route("/token", post(token))
        .route("/userinfo", get(userinfo))
        .with_state(idp.clone());
    let tls = Tls(listener, TlsAcceptor::from(Arc::new(config)));
    tokio::spawn(async move { axum::serve(tls, routes).await });
    (idp, made.cert.pem())
}

// ── Kravn ──

struct Kravn {
    app: App,
    routes: Router,
    admin: String,
    idp: Shared,
    _dir: tempfile::TempDir,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
    body: Value,
}

impl Answer {
    fn error(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or_default()
    }
    fn location(&self) -> &str {
        assert_eq!(self.status, StatusCode::FOUND, "{}", self.text);
        self.headers[header::LOCATION].to_str().unwrap()
    }
    /// El valor con el que se vuelve al panel, que tiene que ser el de la consola.
    fn back(&self, name: &str) -> String {
        let location = self.location();
        assert!(location.starts_with("/login?"), "{location}");
        let url = Url::parse("https://k.example")
            .unwrap()
            .join(location)
            .unwrap();
        let found = url.query_pairs().find(|(n, _)| n == name);
        found.unwrap_or_else(|| panic!("{location}")).1.into_owned()
    }
}

const PUBLIC: &str = "https://kravn.example";

/// Un gateway configurado por motor, con su proveedor.
async fn boot(vars: &[(&str, &str)]) -> Vec<Kravn> {
    let mut databases = vec![(String::new(), String::new())];
    if let Ok(url) = std::env::var("KRAVN_TEST_POSTGRES") {
        databases.push((url, format!("t_{}", new_id())));
    }
    let mut out = Vec::new();
    for (url, schema) in databases {
        let (idp, ca) = identity_provider().await;
        let dir = tempfile::tempdir().unwrap();
        let ca_file = dir.path().join("ca.pem");
        std::fs::write(&ca_file, ca).unwrap();
        let mut all: HashMap<String, String> = HashMap::from([
            ("KRAVN_DATA_DIR".into(), dir.path().display().to_string()),
            ("DATABASE_URL".into(), url),
            ("KRAVN_DB_SCHEMA".into(), schema),
            ("KRAVN_PUBLIC_URL".into(), PUBLIC.into()),
            ("NODE_EXTRA_CA_CERTS".into(), ca_file.display().to_string()),
        ]);
        all.extend(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let services = Services::start(Env::load(&all).unwrap()).await.unwrap();
        let mut k = Kravn {
            routes: app(services.clone()),
            app: services,
            admin: String::new(),
            idp,
            _dir: dir,
        };
        let body = json!({ "email": "root@b.co", "password": "12345678" });
        let made = k.call(Method::POST, "/api/setup", "", Some(body)).await;
        k.admin = made.body["token"].as_str().unwrap().to_owned();
        out.push(k);
    }
    out
}

impl Kravn {
    async fn request(&self, req: axum::http::request::Builder, body: Body) -> Answer {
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
    async fn call(&self, method: Method, path: &str, token: &str, body: Option<Value>) -> Answer {
        let mut req = Request::builder().method(method).uri(path);
        if !token.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        self.request(req, body).await
    }
    async fn get(&self, path: &str, token: &str) -> Answer {
        self.call(Method::GET, path, token, None).await
    }
    async fn admin(&self, method: Method, path: &str, body: Value) -> Answer {
        self.call(method, path, &self.admin, Some(body)).await
    }

    fn idp(&self) -> MutexGuard<'_, Idp> {
        self.idp.lock().unwrap()
    }
    fn oidc_config(&self) -> Value {
        json!({ "oauthProviders": [{
            "id": "empresa", "label": "Empresa", "clientId": "kravn-app", "clientSecret": "secreto:raro %",
            "discoveryUrl": format!("{}/.well-known/openid-configuration", self.idp().base),
        }]})
    }
    async fn configure(&self, config: Value) {
        let saved = self.admin(Method::PUT, "/api/auth/config", config).await;
        assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    }
    async fn with_oidc(&self, more: Value) {
        let mut config = self.oidc_config();
        merge(&mut config, &more);
        self.configure(config).await;
    }

    /// Empieza un ingreso y devuelve el estado con que vuelve el navegador.
    async fn start(&self, query: &str) -> String {
        let path = format!("/api/auth/sso/oauth/empresa/start{query}");
        let answer = self.get(&path, "").await;
        let url = Url::parse(answer.location()).unwrap();
        let asked: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.path(), "/authorize");
        assert_eq!(url.query_pairs().filter(|(n, _)| n == "state").count(), 1);
        assert_eq!(asked["propio"], "1");
        assert_eq!(asked["code_challenge_method"], "S256");
        let callback = format!("{PUBLIC}/api/auth/sso/oauth/empresa/callback");
        assert_eq!(asked["redirect_uri"], callback);
        let state = asked["state"].clone();
        self.idp().asked = asked;
        state
    }
    async fn finish(&self, state: &str) -> Answer {
        let query = format!("code=un%20c%C3%B3digo&state={state}");
        let path = format!("/api/auth/sso/oauth/empresa/callback?{query}");
        self.get(&path, "").await
    }
    async fn oidc(&self) -> Answer {
        let state = self.start("").await;
        self.finish(&state).await
    }
    async fn oidc_refused(&self, expected: &str) {
        let error = self.oidc().await.back("sso_error");
        assert!(
            error.contains(expected),
            "esperaba {expected:?}, dijo {error:?}"
        );
    }

    async fn with_saml(&self, more: Value) {
        let vectors = vectors();
        self.configure(json!({ "saml": {
            "enabled": true, "entryPoint": "https://idp.example/sso", "idpCert": vectors["certs"][0],
        }}))
        .await;
        let mut config =
            json!({ "saml": { "enabled": true, "entryPoint": "https://idp.example/sso" } });
        merge(&mut config, &more);
        self.configure(config).await;
    }
    async fn saml(&self, who: &str, relay: &str) -> Answer {
        let response = vectors()["live"][who].as_str().unwrap().to_owned();
        let form: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("SAMLResponse", &response)
            .append_pair("RelayState", relay)
            .finish();
        let req = Request::post("/api/auth/sso/saml/callback")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.request(req, Body::from(form)).await
    }

    async fn exchange(&self, code: &str) -> Answer {
        let body = json!({ "code": code });
        self.call(Method::POST, "/api/auth/exchange", "", Some(body))
            .await
    }
    /// Canjea el código con el que se volvió y devuelve la sesión.
    async fn session(&self, answer: &Answer) -> Value {
        let made = self.exchange(&answer.back("code")).await;
        assert_eq!(made.status, StatusCode::OK, "{}", made.text);
        made.body
    }
    async fn account(&self, email: &str, role: &str) -> (String, String) {
        let body = json!({ "email": email, "password": "12345678", "role": role });
        let made = self.admin(Method::POST, "/api/users", body.clone()).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text);
        let session = self
            .call(Method::POST, "/api/auth/login", "", Some(body))
            .await;
        (
            made.body["user"]["id"].as_str().unwrap().to_owned(),
            session.body["token"].as_str().unwrap().to_owned(),
        )
    }
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/saml.json")).unwrap()
}

// ── OIDC ──

#[tokio::test]
async fn someone_new_enters_with_openid_connect() {
    for k in boot(&[]).await {
        k.with_oidc(json!({ "defaultRole": "editor" })).await;
        let back = k.oidc().await;
        let session = k.session(&back).await;
        assert_eq!(session["user"]["email"], "ana.sso@example.com");
        assert_eq!(session["user"]["name"], "Ana SSO");
        assert_eq!(session["user"]["role"], "editor");
        // El código sirve una sola vez, y no es una sesión.
        let code = back.back("code");
        assert_eq!(k.exchange(&code).await.status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            k.get("/api/auth/me", &code).await.status,
            StatusCode::FORBIDDEN
        );
        // La segunda vez es la misma cuenta, y no se vuelve a preguntar lo que ya se sabe.
        let again = k.session(&k.oidc().await).await;
        assert_eq!(again["user"]["id"], session["user"]["id"]);
        let asked = |what| k.idp().calls.iter().filter(|c| **c == what).count();
        assert_eq!((asked("discovery"), asked("jwks")), (1, 1));
    }
}

#[tokio::test]
async fn a_login_ends_only_once_and_only_where_it_started() {
    for k in boot(&[]).await {
        let mut config = k.oidc_config();
        let mut other = config["oauthProviders"][0].clone();
        other["id"] = "otro".into();
        config["oauthProviders"].as_array_mut().unwrap().push(other);
        k.configure(config).await;

        let expired = "Login session expired, please retry.";
        assert_eq!(k.finish("inventado").await.back("sso_error"), expired);
        assert_eq!(k.finish("").await.back("sso_error"), expired);
        let state = k.start("").await;
        assert!(!k.finish(&state).await.back("code").is_empty());
        assert_eq!(k.finish(&state).await.back("sso_error"), expired);

        // Lo que empezó con un proveedor no puede terminar con otro.
        let state = k.start("").await;
        let path = format!("/api/auth/sso/oauth/otro/callback?code=x&state={state}");
        assert_eq!(k.get(&path, "").await.back("sso_error"), expired);
    }
}

#[tokio::test]
async fn a_token_that_is_not_for_this_login_is_refused() {
    for k in boot(&[]).await {
        k.with_oidc(json!({})).await;
        for (claims, expected) in [
            (json!({ "nonce": "de otro ingreso" }), "nonce mismatch"),
            (json!({ "nonce": null }), "nonce mismatch"),
            (json!({ "iss": "https://otro.example" }), "unexpected iss"),
            (json!({ "aud": "otra-app" }), "aud mismatch"),
            (json!({ "aud": ["otra-app"] }), "aud mismatch"),
            (json!({ "aud": ["kravn-app", "otra-app"] }), "azp"),
            (json!({ "azp": "otra-app" }), "azp mismatch"),
            (json!({ "exp": now() - 1 }), "JWT expired"),
            (json!({ "exp": null }), "exp claim"),
            (json!({ "iat": "ayer" }), "iat claim"),
            (json!({ "nbf": now() + 60 }), "not active yet"),
            (json!({ "sub": null }), "property sub"),
            (json!({ "sub": "otro" }), "sub mismatch"),
            (json!({ "at_hash": "x" }), "at_hash mismatch"),
        ] {
            k.idp().claims = claims;
            k.oidc_refused(expected).await;
        }
        k.idp().claims = json!({ "aud": ["kravn-app", "otra-app"], "azp": "kravn-app" });
        k.session(&k.oidc().await).await;
    }
}

#[tokio::test]
async fn only_the_providers_key_and_algorithm_sign_a_token() {
    for k in boot(&[]).await {
        k.with_oidc(json!({})).await;
        for alg in ["none", "HS256", "PS256", "rs256"] {
            k.idp().header = json!({ "alg": alg });
            k.oidc_refused("unexpected JWT alg").await;
        }
        k.idp().header = json!({ "crit": ["exp"] });
        k.oidc_refused("not supported").await;
        k.idp().header = json!({});

        let forgeries: [fn(&str) -> String; 4] = [
            // Sin firma.
            |signed| format!("{signed}."),
            // Con otra clave.
            |signed| {
                let key = SigningKey::<rsa::sha2::Sha256>::new(KEYS[1].clone());
                let signature = key.sign(signed.as_bytes()).to_bytes();
                format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
            },
            // Con la firma de otro contenido.
            |signed| {
                let key = SigningKey::<rsa::sha2::Sha256>::new(KEYS[0].clone());
                let signature = key.sign(b"otra cosa").to_bytes();
                format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
            },
            |_| "nada".into(),
        ];
        for forge in forgeries {
            k.idp().token = Some(forge);
            let error = k.oidc().await.back("sso_error");
            assert!(
                error.contains("JWT") || error.contains("signature"),
                "{error}"
            );
        }
    }
}

#[tokio::test]
async fn a_new_signing_key_is_picked_up_but_not_asked_for_nonstop() {
    for k in boot(&[]).await {
        k.with_oidc(json!({})).await;
        k.session(&k.oidc().await).await;
        // Recién cargadas: no se piden de nuevo hasta que pase un minuto, aunque la clave no se conozca.
        k.idp().key = 1;
        assert!(!k.oidc().await.back("sso_error").is_empty());
        assert_eq!(k.idp().calls.iter().filter(|c| **c == "jwks").count(), 1);
        // Al guardar la configuración se olvida lo sabido.
        k.with_oidc(json!({})).await;
        k.session(&k.oidc().await).await;
    }
}

#[tokio::test]
async fn an_email_counts_only_if_the_provider_vouches_for_it() {
    for k in boot(&[]).await {
        k.with_oidc(json!({ "adminEmails": ["jefa@example.com"] }))
            .await;
        let not_verified = "has not verified this email";
        for verified in [
            json!(false),
            json!("false"),
            json!("no"),
            json!(0),
            json!({}),
        ] {
            k.idp().info = json!({ "email": "jefa@example.com", "email_verified": verified });
            k.oidc_refused(not_verified).await;
        }
        k.idp().info = json!({ "email": null });
        k.oidc_refused("did not return an email").await;
        // K es el signo de kelvin, que en minúscula es una k común.
        k.idp().info = json!({ "email": "\u{212A}@example.com" });
        k.oidc_refused("imitate").await;
        k.idp().info = json!({ "sub": "otro" });
        k.oidc_refused("sub mismatch").await;
        for verified in [json!(true), json!("true"), Value::Null] {
            k.idp().info = json!({ "email_verified": verified });
            k.session(&k.oidc().await).await;
        }
    }
}

/// En Entra, el administrador de cualquier organización puede escribir el correo que quiera.
#[tokio::test]
async fn a_provider_open_to_any_organization_has_to_verify_the_email() {
    for k in boot(&[]).await {
        let base = k.idp().base.clone();
        k.idp().metadata = json!({ "issuer": format!("{base}/{{tenantid}}/v2.0") });
        k.with_oidc(json!({})).await;
        let ours = |more: Value| {
            let mut claims = json!({ "iss": format!("{base}/org-1/v2.0"), "tid": "org-1" });
            merge(&mut claims, &more);
            claims
        };
        k.idp().claims = ours(json!({}));
        k.oidc_refused("has not verified this email").await;
        k.idp().claims = ours(json!({ "tid": "org-2" }));
        k.oidc_refused("unexpected iss").await;
        k.idp().claims = ours(json!({ "xms_edov": true }));
        k.session(&k.oidc().await).await;
    }
}

#[tokio::test]
async fn the_providers_refusal_reaches_the_person() {
    for k in boot(&[("KRAVN_CLIENT_URL", "https://chat.example")]).await {
        k.with_oidc(json!({})).await;
        // Vuelve al panel del que salió, diga lo que diga la dirección.
        let state = k.start("?returnTo=client").await;
        let path = format!(
            "/api/auth/sso/oauth/empresa/callback?error=access_denied&error_description=No%20pod%C3%A9s&state={state}&returnTo=operator"
        );
        let answer = k.get(&path, "").await;
        assert_eq!(
            answer.location(),
            "https://chat.example/login?sso_error=access_denied%20(No%20pod%C3%A9s)"
        );
        // Y nunca a una dirección escrita en el pedido.
        let path = "/api/auth/sso/oauth/empresa/callback?returnTo=https://malo.example";
        assert!(!k.get(path, "").await.back("sso_error").is_empty());

        k.idp().metadata = json!({ "issuer": "https://otro.example" });
        k.with_oidc(json!({})).await;
        let state = k.start("").await;
        let path = format!(
            "/api/auth/sso/oauth/empresa/callback?code=x&state={state}&iss=https://malo.example"
        );
        assert!(k
            .get(&path, "")
            .await
            .back("sso_error")
            .contains("iss mismatch"));
    }
}

#[tokio::test]
async fn a_provider_is_reached_only_over_https_and_outside() {
    for k in boot(&[]).await {
        for (url, expected) in [
            ("http://idp.example/", "must be https"),
            ("https://localhost/", "not allowed"),
            ("https://idp.internal/", "not allowed"),
            ("https://10.0.0.1/", "not allowed"),
            ("https://169.254.169.254/", "not allowed"),
            ("https://[::1]/", "not allowed"),
        ] {
            let mut config = k.oidc_config();
            config["oauthProviders"][0]["discoveryUrl"] = url.into();
            k.configure(config).await;
            let answer = k.get("/api/auth/sso/oauth/empresa/start", "").await;
            let error = answer.back("sso_error");
            assert!(error.contains(expected), "{url}: {error}");
        }
        // Lo que publica el proveedor tampoco puede bajar a HTTP.
        for name in [
            "authorization_endpoint",
            "token_endpoint",
            "userinfo_endpoint",
            "jwks_uri",
        ] {
            k.idp().metadata = json!({ name: "http://127.0.0.1:1/" });
            k.with_oidc(json!({})).await;
            let start = k.get("/api/auth/sso/oauth/empresa/start", "").await;
            if start.location().starts_with("/login") {
                assert_eq!(name, "authorization_endpoint");
                continue;
            }
            assert!(k.oidc().await.back("sso_error").contains("https"), "{name}");
        }
    }
}

// ── Las cuentas ──

#[tokio::test]
async fn a_disabled_account_does_not_enter() {
    for k in boot(&[]).await {
        let (id, _) = k.account("ana.sso@example.com", "viewer").await;
        let off = json!({ "disabled": true });
        k.admin(Method::PATCH, &format!("/api/users/{id}"), off)
            .await;
        let more = json!({ "adminEmails": ["ana.sso@example.com"] });
        k.with_oidc(more.clone()).await;
        k.oidc_refused("disabled").await;
        k.with_saml(more).await;
        assert!(k
            .saml("ana", "")
            .await
            .back("sso_error")
            .contains("disabled"));
        let user = k.admin(Method::GET, "/api/users", Value::Null).await;
        let users = user.body["users"].as_array().unwrap();
        let user = users.iter().find(|u| u["id"] == *id).unwrap();
        assert_eq!(
            (&user["role"], &user["disabled"]),
            (&json!("viewer"), &json!(true))
        );
    }
}

#[tokio::test]
async fn without_auto_provisioning_only_the_listed_admins_get_an_account() {
    for k in boot(&[]).await {
        k.with_oidc(json!({ "autoProvision": false })).await;
        k.oidc_refused("auto-provisioning is off").await;
        let more = json!({ "autoProvision": false, "adminEmails": ["ANA.sso@example.com"] });
        k.with_oidc(more).await;
        let session = k.session(&k.oidc().await).await;
        assert_eq!(session["user"]["role"], "admin");
        assert_eq!(session["user"]["teams"], json!(["team_platform_admins"]));
        assert_eq!(session["user"]["permissions"], json!(["*"]));
    }
}

/// Alguien registró el correo de la jefa antes de que se la designara: al ingresar ella, él queda afuera.
#[tokio::test]
async fn becoming_an_admin_closes_what_was_open_before() {
    for k in boot(&[]).await {
        let (_, squatter) = k.account("ana.sso@example.com", "viewer").await;
        k.with_oidc(json!({ "adminEmails": ["ana.sso@example.com"] }))
            .await;
        let session = k.session(&k.oidc().await).await;
        assert_eq!(session["user"]["role"], "admin");
        assert_eq!(
            k.get("/api/auth/me", &squatter).await.status,
            StatusCode::UNAUTHORIZED
        );
        let old = json!({ "email": "ana.sso@example.com", "password": "12345678" });
        let login = k.call(Method::POST, "/api/auth/login", "", Some(old)).await;
        assert_eq!(login.status, StatusCode::UNAUTHORIZED);
        // La que ya es administradora no pierde sus sesiones al volver a ingresar.
        k.session(&k.oidc().await).await;
        let token = session["token"].as_str().unwrap();
        assert_eq!(k.get("/api/auth/me", token).await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn two_first_logins_at_once_make_one_account() {
    for k in boot(&[]).await {
        let mut config = k.oidc_config();
        config["saml"] = json!({
            "enabled": true, "entryPoint": "https://idp.example/sso", "idpCert": vectors()["certs"][0],
        });
        k.configure(config).await;
        // La misma persona, por los dos caminos.
        let state = k.start("").await;
        let (a, b) = tokio::join!(k.finish(&state), k.saml("ana", ""));
        let (a, b) = (k.session(&a).await, k.session(&b).await);
        assert_eq!(a["user"]["id"], b["user"]["id"]);
    }
}

// ── SAML ──

#[tokio::test]
async fn someone_enters_with_saml_and_the_answer_is_not_reusable() {
    for k in boot(&[("KRAVN_CLIENT_URL", "https://chat.example")]).await {
        k.with_saml(json!({ "adminEmails": ["jefa@example.com"] }))
            .await;
        let session = k.session(&k.saml("ana", "").await).await;
        assert_eq!(session["user"]["email"], "ana.sso@example.com");
        assert_eq!(session["user"]["name"], "ana");
        assert_eq!(session["user"]["role"], "viewer");
        let again = k.saml("ana", "").await.back("sso_error");
        assert_eq!(again, "This SAML response was already used.");

        let jefa = k.saml("jefa", "client").await;
        let location = jefa.location();
        assert!(
            location.starts_with("https://chat.example/login?code="),
            "{location}"
        );
        let beto = k.saml("beto", "https://malo.example").await;
        assert_eq!(k.session(&beto).await["user"]["role"], "viewer");
    }
}

#[tokio::test]
async fn saml_answers_are_read_only_when_it_is_on_and_well_signed() {
    for k in boot(&[]).await {
        assert_eq!(
            k.saml("ana", "").await.back("sso_error"),
            "SAML is not enabled."
        );
        let start = k.get("/api/auth/sso/saml/start", "").await;
        assert_eq!(start.back("sso_error"), "SAML is not enabled.");

        k.with_saml(json!({})).await;
        let start = k.get("/api/auth/sso/saml/start?returnTo=client", "").await;
        let url = Url::parse(start.location()).unwrap();
        assert_eq!(url.host_str(), Some("idp.example"));
        assert!(url
            .query_pairs()
            .any(|(n, v)| n == "RelayState" && v == "client"));

        let empty = k
            .call(Method::POST, "/api/auth/sso/saml/callback", "", None)
            .await;
        assert!(!empty.back("sso_error").is_empty());
        // Con el certificado de otro proveedor.
        let other = vectors()["certs"][1].clone();
        let more = json!({ "saml": {
            "enabled": true, "entryPoint": "https://idp.example/sso", "idpCert": other,
        }});
        k.configure(more).await;
        assert_eq!(
            k.saml("ana", "").await.back("sso_error"),
            "Invalid signature"
        );
    }
}

// ── La configuración ──

#[tokio::test]
async fn the_secrets_are_kept_and_never_shown() {
    for k in boot(&[]).await {
        let mut config = k.oidc_config();
        config["saml"] =
            json!({ "enabled": true, "entryPoint": "https://idp/", "idpCert": "QUJD" });
        config["adminEmails"] = json!(["Jefa@Example.com"]);
        k.configure(config.clone()).await;
        // Sin mandarlos de nuevo, siguen.
        config["oauthProviders"][0]
            .as_object_mut()
            .unwrap()
            .remove("clientSecret");
        config["saml"].as_object_mut().unwrap().remove("idpCert");
        k.configure(config).await;
        let shown = k.get("/api/auth/config", &k.admin).await;
        assert!(!shown.text.contains("secreto") && !shown.text.contains("QUJD"));
        assert!(!shown.text.contains("enc:v1"), "{}", shown.text);
        let config = &shown.body["config"];
        assert_eq!(
            config["oauthProviders"][0]["clientSecretSet"], true,
            "{config}"
        );
        assert_eq!(config["saml"]["idpCertSet"], true);
        assert_eq!(config["adminEmails"], json!(["jefa@example.com"]));
        let callback = format!("{PUBLIC}/api/auth/sso/saml/callback");
        assert_eq!(config["samlCallbackUrl"], callback);
        k.session(&k.oidc().await).await;

        let (_, viewer) = k.account("ana@b.co", "viewer").await;
        let seen = k.get("/api/auth/config", &viewer).await;
        assert_eq!(seen.status, StatusCode::FORBIDDEN);
        let config = Some(k.oidc_config());
        let changed = k
            .call(Method::PUT, "/api/auth/config", &viewer, config)
            .await;
        assert_eq!(changed.status, StatusCode::FORBIDDEN);
    }
}

/// Sin dirección configurada, vale la que usó quien pide, vista desde afuera del proxy.
#[tokio::test]
async fn the_callback_address_follows_the_proxy() {
    for k in boot(&[("KRAVN_PUBLIC_URL", "")]).await {
        for (headers, expected) in [
            (vec![("host", "k:8080")], "http://k:8080"),
            (
                vec![
                    ("host", "adentro"),
                    ("x-forwarded-host", "k.example, proxy"),
                    ("x-forwarded-proto", "https,http"),
                ],
                "https://k.example",
            ),
        ] {
            let mut req = Request::get("/api/auth/config")
                .header(header::AUTHORIZATION, format!("Bearer {}", k.admin));
            for (name, value) in headers {
                req = req.header(name, value);
            }
            let shown = k.request(req, Body::empty()).await;
            let callback = format!("{expected}/api/auth/sso/saml/callback");
            assert_eq!(shown.body["config"]["samlCallbackUrl"], callback);
        }
    }
}

#[tokio::test]
async fn the_last_way_in_cannot_be_turned_off() {
    for k in boot(&[]).await {
        let mut config = k.oidc_config();
        config["adminEmails"] = json!(["jefa@example.com"]);
        k.configure(config.clone()).await;
        let off = json!({ "auth": { "passwordLoginEnabled": false } });
        let saved = k.admin(Method::PUT, "/api/settings", off).await;
        assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
        for broken in [
            json!({ "adminEmails": [] }),
            json!({ "oauthProviders": [] }),
        ] {
            let mut next = config.clone();
            merge(&mut next, &broken);
            let saved = k.admin(Method::PUT, "/api/auth/config", next).await;
            assert_eq!(
                (saved.status, saved.error()),
                (StatusCode::BAD_REQUEST, "sso_lockout")
            );
        }
    }
}

#[tokio::test]
async fn the_identity_providers_metadata_is_imported() {
    for k in boot(&[]).await {
        let path = "/api/auth/sso/saml/import-metadata";
        let xml = r#"<md:EntityDescriptor xmlns:md="urn:md" xmlns:ds="urn:ds" entityID="https://idp/">
            <md:IDPSSODescriptor>
              <md:KeyDescriptor use="encryption"><ds:KeyInfo><ds:X509Data><ds:X509Certificate>NO</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>
              <md:KeyDescriptor use="signing"><ds:KeyInfo><ds:X509Data><ds:X509Certificate>QU
                JD</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>
              <md:KeyDescriptor><ds:KeyInfo><ds:X509Data><ds:X509Certificate>REVG</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>
              <md:SingleSignOnService Binding="urn:x:HTTP-POST" Location="https://idp/post"/>
              <md:SingleSignOnService Binding="urn:x:HTTP-Redirect" Location="https://idp/ir?a=1&amp;b=2"/>
            </md:IDPSSODescriptor></md:EntityDescriptor>"#;
        let read = k.admin(Method::POST, path, json!({ "xml": xml })).await;
        let expected = json!({ "metadata": {
            "entityId": "https://idp/", "entryPoint": "https://idp/ir?a=1&b=2", "idpCert": "QUJD\nREVG",
        }});
        assert_eq!(read.body, expected);
        for (body, code) in [
            (json!({}), "no_input"),
            (json!({ "xml": "hola" }), "parse_failed"),
            (json!({ "xml": "<a/>" }), "parse_failed"),
            (json!({ "xml": "<EntityDescriptor/>" }), "parse_failed"),
            (
                json!({ "xml": "<!DOCTYPE a [<!ENTITY b 'x'>]><a>&b;</a>" }),
                "parse_failed",
            ),
            (json!({ "url": "https://169.254.169.254/" }), "parse_failed"),
            (json!({ "url": "file:///etc/passwd" }), "parse_failed"),
            (
                json!({ "url": format!("{}/nada", k.idp().base) }),
                "fetch_failed",
            ),
        ] {
            let read = k.admin(Method::POST, path, body.clone()).await;
            assert_eq!(
                (read.status, read.error()),
                (StatusCode::BAD_REQUEST, code),
                "{body}"
            );
        }
        let (_, viewer) = k.account("ana@b.co", "viewer").await;
        let read = k
            .call(Method::POST, path, &viewer, Some(json!({ "xml": xml })))
            .await;
        assert_eq!(read.status, StatusCode::FORBIDDEN);
    }
}

// ── SCIM ──

impl Kravn {
    async fn scim_token(&self) -> String {
        let made = self
            .call(Method::POST, "/api/scim/token", &self.admin, None)
            .await;
        assert_eq!(made.status, StatusCode::CREATED);
        made.body["token"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn the_directory_creates_changes_and_turns_off_accounts() {
    for k in boot(&[]).await {
        let users = "/scim/v2/Users";
        assert_eq!(k.get(users, "").await.status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            k.get(users, &k.admin).await.status,
            StatusCode::UNAUTHORIZED
        );
        let token = k.scim_token().await;
        let body = json!({
            "userName": "Beto@Example.com", "name": { "givenName": "Beto", "familyName": "Pérez Gil" },
        });
        let made = k
            .call(Method::POST, users, &token, Some(body.clone()))
            .await;
        assert_eq!(made.status, StatusCode::CREATED);
        assert_eq!(
            made.headers[header::CONTENT_TYPE],
            "application/scim+json; charset=utf-8"
        );
        assert_eq!(made.body["userName"], "beto@example.com");
        assert_eq!(made.body["name"]["familyName"], "Pérez Gil");
        let path = format!("{users}/{}", made.body["id"].as_str().unwrap());
        assert_eq!(made.body["meta"]["location"], format!("{PUBLIC}{path}"));
        let again = k.call(Method::POST, users, &token, Some(body)).await;
        assert_eq!(
            (again.status, &again.body["scimType"]),
            (StatusCode::CONFLICT, &json!("uniqueness"))
        );

        let search = |filter: &str| {
            format!(
                "{users}?filter={}",
                filter.replace(' ', "%20").replace('"', "%22")
            )
        };
        let found = k
            .get(&search(r#"userName eq "BETO@example.com""#), &token)
            .await;
        assert_eq!(found.body["totalResults"], 1);
        let none = k
            .get(&search(r#"userName eq "otra@example.com""#), &token)
            .await;
        assert_eq!(none.body["totalResults"], 0);
        let strange = k.get(&search(r#"externalId eq "1""#), &token).await;
        assert_eq!(strange.body["scimType"], "invalidFilter");
        let page = k
            .get(&format!("{users}?startIndex=2&count=1"), &token)
            .await;
        assert_eq!(
            (&page.body["totalResults"], &page.body["itemsPerPage"]),
            (&json!(2), &json!(1))
        );
        assert_eq!(page.body["Resources"][0]["userName"], "beto@example.com");

        let patch = |ops: Value| {
            k.call(
                Method::PATCH,
                &path,
                &token,
                Some(json!({ "Operations": ops })),
            )
        };
        let off = patch(json!([{ "op": "Replace", "path": "active", "value": "False" }])).await;
        assert_eq!(
            (off.status, &off.body["active"]),
            (StatusCode::OK, &json!(false))
        );
        let on =
            patch(json!([{ "op": "replace", "value": { "active": true, "displayName": "B" } }]))
                .await;
        assert_eq!(
            (&on.body["active"], &on.body["displayName"]),
            (&json!(true), &json!("B"))
        );
        let taken = patch(json!([{ "path": "userName", "value": "root@b.co" }])).await;
        assert_eq!(taken.status, StatusCode::CONFLICT);
        let wrong = patch(json!([{ "path": "userName", "value": "sin arroba" }])).await;
        assert_eq!(wrong.status, StatusCode::BAD_REQUEST);

        let deleted = k.call(Method::DELETE, &path, &token, None).await;
        assert_eq!(deleted.status, StatusCode::NO_CONTENT);
        assert_eq!(k.get(&path, &token).await.body["active"], false);
        let missing = k.get("/scim/v2/Users/nadie", &token).await;
        assert_eq!(
            (missing.status, &missing.body["status"]),
            (StatusCode::NOT_FOUND, &json!("404"))
        );
    }
}

/// El token del directorio no puede volverse una cuenta de administrador, ni dejar afuera a las que hay.
#[tokio::test]
async fn the_directory_has_no_power_over_administrators() {
    for k in boot(&[]).await {
        let token = k.scim_token().await;
        let role = |role: &str| {
            k.admin(
                Method::PUT,
                "/api/scim/config",
                json!({ "defaultRole": role }),
            )
        };
        assert_eq!(role("jefe").await.error(), "bad_role");
        assert_eq!(role("admin").await.body["defaultRole"], "editor");
        let body =
            json!({ "userName": "x@b.co", "roles": [{ "value": "admin" }], "role": "admin" });
        let made = k
            .call(Method::POST, "/scim/v2/Users", &token, Some(body))
            .await;
        let users = k.get("/api/users", &k.admin).await;
        let users = users.body["users"].as_array().unwrap().clone();
        let find = |email: &str| users.iter().find(|u| u["email"] == email).unwrap();
        assert_eq!(find("x@b.co")["role"], "editor", "{}", made.text);

        let path = format!(
            "/scim/v2/Users/{}",
            find("root@b.co")["id"].as_str().unwrap()
        );
        let body =
            json!({ "userName": "malo@example.com", "active": false, "displayName": "Raíz" });
        let ops = json!({ "Operations": [{ "value": body }] });
        k.call(Method::PUT, &path, &token, Some(body.clone())).await;
        k.call(Method::PATCH, &path, &token, Some(ops)).await;
        k.call(Method::DELETE, &path, &token, None).await;
        let root = k.get(&path, &token).await.body;
        assert_eq!(root["userName"], "root@b.co");
        assert_eq!(root["active"], true);
        assert_eq!(root["displayName"], "Raíz");
    }
}

#[tokio::test]
async fn the_directorys_access_is_managed_by_whoever_manages_users() {
    for k in boot(&[]).await {
        let old = k.scim_token().await;
        let token = k.scim_token().await;
        assert_eq!(
            k.get("/scim/v2/Schemas", &old).await.status,
            StatusCode::UNAUTHORIZED
        );
        for path in ["Schemas", "ResourceTypes", "ServiceProviderConfig"] {
            let answer = k.get(&format!("/scim/v2/{path}"), &token).await;
            assert_eq!(answer.status, StatusCode::OK, "{path}");
        }
        let status = k.get("/api/scim/config", &k.admin).await;
        let expected = json!({ "enabled": true, "hasToken": true, "defaultRole": "viewer" });
        assert_eq!(status.body, expected);
        // El token es del directorio: no abre la API.
        assert_eq!(
            k.get("/api/users", &token).await.status,
            StatusCode::UNAUTHORIZED
        );
        let (_, viewer) = k.account("ana@b.co", "viewer").await;
        for (method, path) in [
            (Method::GET, "/api/scim/config"),
            (Method::PUT, "/api/scim/config"),
            (Method::POST, "/api/scim/token"),
            (Method::DELETE, "/api/scim/token"),
        ] {
            let answer = k.call(method, path, &viewer, Some(json!({}))).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path}");
        }
        let cleared = k
            .call(Method::DELETE, "/api/scim/token", &k.admin, None)
            .await;
        assert_eq!(cleared.status, StatusCode::NO_CONTENT);
        assert_eq!(
            k.get("/scim/v2/Users", &token).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
}

// ── Métricas ──

#[tokio::test]
async fn metrics_are_for_whoever_has_an_account() {
    for k in boot(&[]).await {
        assert_eq!(k.get("/metrics", "").await.error(), "unauthenticated");
        assert_eq!(k.get("/metrics", "x").await.error(), "unauthenticated");
        let (id, viewer) = k.account("ana@b.co", "viewer").await;
        k.get("/api/users/no-existe/nada", "").await;
        k.app.metrics.tool_calls.add(&["srv", "a\"b"], 2.0);
        let answer = k.get("/metrics", &viewer).await;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(
            answer.headers[header::CONTENT_TYPE],
            "text/plain; version=0.0.4; charset=utf-8"
        );
        for line in [
            r#"kravn_tool_calls_total{server="srv",tool="a\"b",app="kravn"} 2"#,
            r#"kravn_upstream_connected{app="kravn"} 0"#,
            r#"kravn_http_requests_total{method="POST",route="/api/users",status="201",app="kravn"} 1"#,
        ] {
            assert!(
                answer.text.lines().any(|l| l == line),
                "{line}\n{}",
                answer.text
            );
        }
        // Lo que escribe quien pide no llega a las etiquetas.
        assert!(!answer.text.contains("no-existe"));

        let off = json!({ "disabled": true });
        k.admin(Method::PATCH, &format!("/api/users/{id}"), off)
            .await;
        assert_eq!(k.get("/metrics", &viewer).await.error(), "unauthenticated");
        let off = json!({ "observability": { "metricsEnabled": false } });
        k.admin(Method::PUT, "/api/settings", off).await;
        assert_eq!(k.get("/metrics", &k.admin).await.error(), "disabled");
    }
    for k in boot(&[("KRAVN_METRICS_TOKEN", "de-prometheus")]).await {
        assert_eq!(
            k.get("/metrics", "de-prometheus").await.status,
            StatusCode::OK
        );
        assert_eq!(k.get("/metrics", &k.admin).await.error(), "unauthenticated");
    }
}
