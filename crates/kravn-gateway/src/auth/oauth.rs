//! El servidor de autorización OAuth 2.1 de los endpoints MCP. Espejo de `auth/oauth.service.ts`.
//!
//! Los clientes (Claude, Cursor…) se registran solos y no tienen secreto: lo que los protege es PKCE, una
//! `redirect_uri` idéntica a la registrada, y códigos y tokens de renovación que sirven una sola vez. Quién es
//! la persona lo resuelve el ingreso de siempre, y el permiso lo da en la pantalla de consentimiento.

use super::jwt::{Scope, Subject};
use crate::crypto::{new_id, same_secret};
use crate::db::oauth::{self as store, Client, Code, Pending, Refresh};
use crate::db::{timestamp, users};
use crate::http::query::Query;
use crate::plugins::js::text;
use crate::services::Services;
use axum::http::{HeaderValue, StatusCode};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use url::Url;

/// Cuánto tiene la persona para ingresar y dar el permiso.
pub const PENDING_FOR: Duration = Duration::minutes(10);
const CODE_FOR: Duration = Duration::minutes(2);
const REFRESH_FOR: Duration = Duration::days(30);
const MAX_CLIENTS: i64 = 50_000;

/// Un error como lo pide el estándar: `{"error","error_description"}`.
#[derive(Debug)]
pub struct OAuthError {
    pub status: StatusCode,
    pub error: &'static str,
    pub description: String,
}

impl OAuthError {
    fn new(error: &'static str, description: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            error,
            description: description.into(),
        }
    }
}

impl From<anyhow::Error> for OAuthError {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!(error = %format!("{error:#}"), "OAuth request failed");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            ..Self::new("server_error", "Unexpected error.")
        }
    }
}

pub(super) fn random() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

fn hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// El desafío de PKCE que corresponde a un verificador.
pub(super) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub(super) fn from_now(time: Duration) -> String {
    timestamp(OffsetDateTime::now_utc() + time)
}

fn is_past(date: &str) -> bool {
    *date < *from_now(Duration::ZERO)
}

/// `String(value ?? default).slice(0, max)`.
fn field(value: &Value, default: &str, max: usize) -> String {
    let value = if value.is_null() {
        default.to_owned()
    } else {
        text(value)
    };
    value.chars().take(max).collect()
}

/// Pone un parámetro en una dirección, en lugar de los que tengan ese nombre.
pub(super) fn set_query(url: &mut Url, name: &str, value: &str) {
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let first = pairs.iter().position(|(n, _)| n == name);
    let mut at = 0..;
    pairs.retain(|(n, _)| {
        let position = at.next();
        n != name || position == first
    });
    match first {
        Some(first) => pairs[first].1 = value.to_owned(),
        None => pairs.push((name.to_owned(), value.to_owned())),
    }
    url.query_pairs_mut().clear().extend_pairs(pairs);
}

// ─── Descubrimiento ───

pub fn server_metadata(base_url: &str) -> Value {
    json!({
        "issuer": base_url,
        "authorization_endpoint": format!("{base_url}/oauth/authorize"),
        "token_endpoint": format!("{base_url}/oauth/token"),
        "registration_endpoint": format!("{base_url}/oauth/register"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["mcp"],
    })
}

pub fn resource_metadata(base_url: &str) -> Value {
    json!({
        "resource": base_url,
        "authorization_servers": [base_url],
        "bearer_methods_supported": ["header"],
    })
}

/// Un texto que va entre comillas en un encabezado.
fn quoted(text: &str) -> String {
    let safe = |c: char| {
        if c.is_control() || matches!(c, '"' | '\\') {
            ' '
        } else {
            c
        }
    };
    text.chars().map(safe).collect::<String>().trim().to_owned()
}

fn bearer_challenge(params: String) -> HeaderValue {
    HeaderValue::from_str(&format!("Bearer {params}")).unwrap_or(HeaderValue::from_static("Bearer"))
}

/// El `WWW-Authenticate` de un 401 en un endpoint MCP: le dice al cliente dónde descubrir cómo ingresar.
pub fn sign_in_challenge(base_url: &str) -> HeaderValue {
    let base_url = quoted(base_url);
    bearer_challenge(format!(
        "resource_metadata=\"{base_url}/.well-known/oauth-protected-resource\""
    ))
}

/// El `WWW-Authenticate` de un 403 en un endpoint MCP: el token sirve, pero no alcanza. Sin esto el cliente
/// le pediría a la persona que revise sus credenciales.
pub fn scope_challenge(message: &str) -> HeaderValue {
    let message = quoted(message);
    bearer_challenge(format!(
        "error=\"insufficient_scope\", error_description=\"{message}\""
    ))
}

// ─── Registro de clientes ───

/// Ejecutan código o leen archivos de la máquina.
const DANGEROUS_SCHEMES: [&str; 10] = [
    "javascript",
    "data",
    "vbscript",
    "file",
    "blob",
    "about",
    "filesystem",
    "livescript",
    "mocha",
    "view-source",
];

/// HTTPS; HTTP solo hacia la propia máquina; o el esquema propio de una aplicación (`cursor://…`): si otra
/// aplicación se lo apropia, el código que intercepta no le sirve sin el verificador de PKCE.
fn valid_redirect_uri(uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        scheme => !DANGEROUS_SCHEMES.contains(&scheme),
    }
}

pub async fn register(app: &Services, body: &Value) -> Result<Value, OAuthError> {
    let invalid = |message: String| OAuthError::new("invalid_redirect_uri", message);
    let asked = body["redirect_uris"].as_array().filter(|u| !u.is_empty());
    let asked = asked.ok_or_else(|| invalid("redirect_uris is required.".into()))?;
    let mut redirect_uris = Vec::new();
    for uri in asked {
        match uri.as_str().filter(|uri| valid_redirect_uri(uri)) {
            Some(uri) => redirect_uris.push(uri.to_owned()),
            None => return Err(invalid(format!("Invalid redirect_uri: {}", text(uri)))),
        }
    }
    if redirect_uris.len() > 10 {
        return Err(invalid("Too many redirect_uris.".into()));
    }
    if redirect_uris.iter().any(|uri| uri.len() > 2048) {
        return Err(invalid("redirect_uri too long.".into()));
    }
    if store::count_clients(&app.db).await? >= MAX_CLIENTS {
        let message = "Client registration is temporarily unavailable.";
        return Err(OAuthError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            ..OAuthError::new("temporarily_unavailable", message)
        });
    }

    let known = ["authorization_code", "refresh_token"];
    let grants = body["grant_types"].as_array().into_iter().flatten();
    let mut grant_types: Vec<String> = grants
        .filter_map(Value::as_str)
        .filter(|grant| known.contains(grant))
        .map(str::to_owned)
        .collect();
    if grant_types.is_empty() {
        grant_types = known.map(str::to_owned).to_vec();
    }
    let client = Client {
        id: format!("mcp_{}", random()),
        name: field(&body["client_name"], "MCP client", 255),
        redirect_uris,
        grant_types,
        scope: field(&body["scope"], "mcp", 200),
    };
    store::create_client(&app.db, &client).await?;
    Ok(json!({
        "client_id": client.id,
        "client_id_issued_at": OffsetDateTime::now_utc().unix_timestamp(),
        "client_name": client.name,
        "redirect_uris": client.redirect_uris,
        "grant_types": client.grant_types,
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
        "scope": client.scope,
    }))
}

// ─── Autorización ───

pub enum Start {
    /// Falta que la persona ingrese y dé el permiso. `binding` va en una cookie de este navegador.
    Consent { id: String, binding: String },
    /// Un error que se le puede devolver al cliente.
    Redirect(String),
    /// Un error que solo se puede mostrar: no se sabe si la dirección de regreso es del cliente.
    Refused(&'static str),
}

/// La dirección del cliente con lo que se le contesta.
fn answer(redirect_uri: &str, params: &[(&str, &str)]) -> anyhow::Result<String> {
    let mut url = Url::parse(redirect_uri)?;
    for (name, value) in params.iter().filter(|(_, value)| !value.is_empty()) {
        set_query(&mut url, name, value);
    }
    Ok(url.into())
}

pub async fn authorize(app: &Services, query: &Query) -> anyhow::Result<Start> {
    let id = query.text("client_id").unwrap_or_default();
    let Some(client) = store::client(&app.db, id).await? else {
        return Ok(Start::Refused(
            "Unknown client_id. Reconnect the integration.",
        ));
    };
    let redirect_uri = query.text("redirect_uri").unwrap_or_default().to_owned();
    if !client.redirect_uris.contains(&redirect_uri) {
        return Ok(Start::Refused(
            "redirect_uri does not match the registered client.",
        ));
    }

    let state = query.raw("state").unwrap_or_default();
    let refuse = |error, description| {
        let params = [
            ("error", error),
            ("error_description", description),
            ("state", state),
        ];
        anyhow::Ok(Start::Redirect(answer(&redirect_uri, &params)?))
    };
    if query.raw("response_type") != Some("code") {
        return refuse("unsupported_response_type", "Only code is supported.");
    }
    let code_challenge = query.raw("code_challenge").unwrap_or_default();
    // Un SHA-256 en base64url: otra cosa no la podría cumplir ningún verificador.
    let is_hash = URL_SAFE_NO_PAD
        .decode(code_challenge)
        .is_ok_and(|hash| hash.len() == 32);
    if !is_hash || query.raw("code_challenge_method") != Some("S256") {
        return refuse("invalid_request", "PKCE with S256 is required.");
    }
    if !client.grant_types.iter().any(|g| g == "authorization_code") {
        return refuse(
            "unauthorized_client",
            "Client may not use authorization_code.",
        );
    }

    let binding = random();
    let cut = |text: &str, max| text.chars().take(max).collect();
    let pending = Pending {
        id: format!("pnd_{}", random()),
        client_id: client.id,
        code_challenge: code_challenge.to_owned(),
        scope: cut(query.raw("scope").unwrap_or(&client.scope), 200),
        state: state.to_owned(),
        resource: cut(query.raw("resource").unwrap_or_default(), 500),
        binding_hash: hash(&binding),
        expires_at: from_now(PENDING_FOR),
        redirect_uri,
    };
    store::create_pending(&app.db, &pending).await?;
    Ok(Start::Consent {
        id: pending.id,
        binding,
    })
}

/// El pedido, si sigue en pie y se empezó en este navegador. Sin eso último alguien podría empezar uno propio y
/// hacer que otra persona lo apruebe.
async fn pending(app: &Services, id: &str, binding: &str) -> Result<Pending, OAuthError> {
    let found = store::pending(&app.db, id).await?;
    let pending = found
        .filter(|pending| !is_past(&pending.expires_at))
        .ok_or_else(expired)?;
    if !same_secret(&hash(binding), &pending.binding_hash) {
        let message = "This authorization request was not started in this browser — reconnect from your client.";
        return Err(OAuthError {
            status: StatusCode::FORBIDDEN,
            ..OAuthError::new("access_denied", message)
        });
    }
    Ok(pending)
}

fn expired() -> OAuthError {
    OAuthError::new(
        "invalid_request",
        "This authorization request expired or was not found — start again from your client.",
    )
}

/// Lo que muestra la pantalla de consentimiento.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Consent {
    client_id: String,
    client_name: String,
    scope: String,
    redirect_host: String,
}

/// A dónde va el código, para que la persona lo vea. De una aplicación se muestra también el esquema: en
/// `malo://claude.ai` el nombre no dice nada de quién lo recibe.
fn destination(redirect_uri: &str) -> String {
    let Ok(url) = Url::parse(redirect_uri) else {
        return String::new();
    };
    let host = url.host_str().unwrap_or_default();
    let port = url.port().map_or(String::new(), |port| format!(":{port}"));
    match url.scheme() {
        "http" | "https" => format!("{host}{port}"),
        scheme if host.is_empty() => scheme.to_owned(),
        scheme => format!("{scheme}://{host}{port}"),
    }
}

pub async fn consent(app: &Services, id: &str, binding: &str) -> Result<Consent, OAuthError> {
    let pending = pending(app, id, binding).await?;
    let client = store::client(&app.db, &pending.client_id).await?;
    let name = client.map(|c| c.name).filter(|name| !name.is_empty());
    Ok(Consent {
        client_name: name.unwrap_or_else(|| pending.client_id.clone()),
        client_id: pending.client_id,
        scope: pending.scope,
        redirect_host: destination(&pending.redirect_uri),
    })
}

/// Lo que decidió la persona. Devuelve a dónde va el navegador, con el código si dijo que sí.
pub async fn decide(
    app: &Services,
    id: &str,
    binding: &str,
    user_id: &str,
    approved: bool,
) -> Result<String, OAuthError> {
    let pending = pending(app, id, binding).await?;
    if !store::close_pending(&app.db, id).await? {
        return Err(expired());
    }
    let state = ("state", pending.state.as_str());
    if !approved {
        let error = ("error", "access_denied");
        let description = ("error_description", "The user denied the request.");
        return Ok(answer(&pending.redirect_uri, &[error, description, state])?);
    }
    let code = Code {
        code: format!("cod_{}", random()),
        client_id: pending.client_id,
        user_id: user_id.to_owned(),
        code_challenge: pending.code_challenge,
        scope: pending.scope,
        resource: pending.resource,
        expires_at: from_now(CODE_FOR),
        redirect_uri: pending.redirect_uri,
    };
    store::create_code(&app.db, &code).await?;
    Ok(answer(&code.redirect_uri, &[("code", &code.code), state])?)
}

// ─── Tokens ───

#[derive(Debug, Serialize)]
pub struct Tokens {
    access_token: String,
    token_type: &'static str,
    expires_in: u64,
    refresh_token: String,
    scope: String,
}

pub async fn token(app: &Services, body: &Value) -> Result<Tokens, OAuthError> {
    match text(&body["grant_type"]).as_str() {
        "authorization_code" => exchange(app, body).await,
        "refresh_token" => refresh(app, body).await,
        other => {
            let other = if other.is_empty() { "(none)" } else { other };
            let message = format!("Unsupported grant_type: {other}");
            Err(OAuthError::new("unsupported_grant_type", message))
        }
    }
}

fn invalid_grant(message: &str) -> OAuthError {
    OAuthError::new("invalid_grant", message)
}

/// El cliente puede no decir quién es; si lo dice, tiene que ser el mismo.
fn check_client(body: &Value, expected: &str) -> Result<(), OAuthError> {
    let given = text(&body["client_id"]);
    if given.is_empty() || given == expected {
        Ok(())
    } else {
        Err(invalid_grant("client_id mismatch."))
    }
}

async fn exchange(app: &Services, body: &Value) -> Result<Tokens, OAuthError> {
    let (code, verifier) = (text(&body["code"]), text(&body["code_verifier"]));
    if code.is_empty() || verifier.is_empty() {
        return Err(OAuthError::new(
            "invalid_request",
            "code and code_verifier are required.",
        ));
    }
    // Se gasta aunque lo que sigue falle: nadie puede probar verificadores con un código robado.
    let code = store::take_code(&app.db, &code)
        .await?
        .ok_or_else(|| invalid_grant("Invalid or already-used authorization code."))?;
    if is_past(&code.expires_at) {
        return Err(invalid_grant("Authorization code expired."));
    }
    check_client(body, &code.client_id)?;
    if text(&body["redirect_uri"]) != code.redirect_uri {
        return Err(invalid_grant("redirect_uri mismatch."));
    }
    if !same_secret(&challenge(&verifier), &code.code_challenge) {
        return Err(invalid_grant("PKCE verification failed."));
    }
    issue(app, code.user_id, code.client_id, code.scope).await
}

async fn refresh(app: &Services, body: &Value) -> Result<Tokens, OAuthError> {
    let token = text(&body["refresh_token"]);
    if token.is_empty() {
        let message = "refresh_token is required.";
        return Err(OAuthError::new("invalid_request", message));
    }
    let stored = store::take_refresh(&app.db, &hash(&token))
        .await?
        .ok_or_else(|| invalid_grant("Invalid refresh token."))?;
    if is_past(&stored.expires_at) {
        return Err(invalid_grant("Refresh token expired."));
    }
    check_client(body, &stored.client_id)?;
    issue(app, stored.user_id, stored.client_id, stored.scope).await
}

/// La cuenta se lee de nuevo en cada entrega: una dada de baja, o con otro rol, vale desde la próxima.
async fn issue(
    app: &Services,
    user_id: String,
    client_id: String,
    scope: String,
) -> Result<Tokens, OAuthError> {
    let user = users::by_id(&app.db, &user_id)
        .await?
        .ok_or_else(|| invalid_grant("The account no longer exists."))?;
    if user.disabled {
        return Err(invalid_grant("The account is disabled."));
    }
    let minutes = app.settings.get().auth.session_ttl_minutes;
    let subject = Subject {
        user_id: &user.id,
        email: &user.email,
        role: &user.role,
    };
    let ttl = Duration::minutes(minutes as i64);
    let (access_token, _) = app.jwt.sign(subject, Some(Scope::Mcp), ttl)?;
    let refresh_token = format!("rt_{}", random());
    let refresh = Refresh {
        id: new_id(),
        token_hash: hash(&refresh_token),
        client_id,
        user_id,
        scope,
        expires_at: from_now(REFRESH_FOR),
    };
    store::create_refresh(&app.db, &refresh).await?;
    Ok(Tokens {
        access_token,
        token_type: "Bearer",
        expires_in: minutes * 60,
        refresh_token,
        scope: refresh.scope,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_only_goes_to_a_safe_kind_of_address() {
        for good in [
            "https://claude.ai/cb",
            "http://localhost:33418/",
            "http://127.0.0.1/cb",
            "http://[::1]:9/cb",
            "cursor://anysphere.cursor-mcp/cb",
            "com.example.app:/cb",
        ] {
            assert!(valid_redirect_uri(good), "{good}");
        }
        for bad in [
            "",
            "/cb",
            "http://claude.ai/cb",
            "http://localhost.malo.example/",
            "http://127.0.0.1@malo.example/",
            "JavaScript:alert(1)",
            " java\nscript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "view-source:https://a.co",
        ] {
            assert!(!valid_redirect_uri(bad), "{bad}");
        }
    }

    #[test]
    fn the_answer_replaces_what_the_address_already_had() {
        let url = "https://a.co/cb?x=1&code=viejo&code=otro&y=a+b";
        let got = answer(url, &[("code", "a&b"), ("state", "ñ "), ("error", "")]).unwrap();
        assert_eq!(got, "https://a.co/cb?x=1&code=a%26b&y=a+b&state=%C3%B1+");
        let app = answer("com.example.app:cb", &[("code", "1")]).unwrap();
        assert_eq!(app, "com.example.app:cb?code=1");
    }

    #[test]
    fn the_screen_shows_who_really_gets_the_code() {
        for (uri, shown) in [
            ("https://claude.ai/cb", "claude.ai"),
            ("https://claude.ai@malo.example/cb", "malo.example"),
            ("http://localhost:33418/", "localhost:33418"),
            ("malo://claude.ai/cb", "malo://claude.ai"),
            ("com.example.app:/cb", "com.example.app"),
        ] {
            assert_eq!(destination(uri), shown, "{uri}");
        }
    }

    #[test]
    fn nothing_can_break_out_of_the_header() {
        assert_eq!(
            sign_in_challenge("https://k.example"),
            r#"Bearer resource_metadata="https://k.example/.well-known/oauth-protected-resource""#
        );
        assert_eq!(
            scope_challenge("a \"b\"\r\nX: 1\\"),
            r#"Bearer error="insufficient_scope", error_description="a  b   X: 1""#
        );
    }
}
