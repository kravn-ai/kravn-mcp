//! Configuración e ingreso con el proveedor de la empresa. Espejo de `routes/sso.routes.ts`.

use crate::auth::guard::Session;
use crate::auth::sso::{self, metadata::parse_metadata, AuthConfig};
use crate::contracts::sso::{
    ImportMetadata, UpdateAuthConfig, IMPORT_METADATA, UPDATE_AUTH_CONFIG,
};
use crate::http::{base_url::BaseUrl, body::Payload, error::ApiError, query::Query, Json};
use crate::outbound::{read, reason, Route};
use crate::plugins::js::encode;
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use std::time::Duration;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/auth/config", get(config).put(update))
        .route("/api/auth/sso/saml/import-metadata", post(import_metadata))
        .route("/api/auth/sso/oauth/{id}/start", get(oauth_start))
        .route("/api/auth/sso/oauth/{id}/callback", get(oauth_callback))
        .route("/api/auth/sso/saml/start", get(saml_start))
        .route("/api/auth/sso/saml/callback", post(saml_callback))
}

async fn config(
    State(app): State<App>,
    session: Session,
    BaseUrl(base): BaseUrl,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    let config = AuthConfig::load(&app.db).await?;
    Ok(Json(json!({ "config": config.view(&base) })))
}

async fn update(
    State(app): State<App>,
    session: Session,
    BaseUrl(base): BaseUrl,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let input: UpdateAuthConfig = body.parse(&UPDATE_AUTH_CONFIG)?;
    let current = AuthConfig::load(&app.db).await?;
    let next = current.updated(input, &app.encryptor);
    let next = next.map_err(|e| ApiError::bad_request("validation_error", e.to_string()))?;
    let passwords_on = app.settings.get().auth.password_login_enabled;
    if !passwords_on && !next.has_reachable_admin() {
        return Err(ApiError::bad_request(
            "sso_lockout",
            "Local password login is disabled, so the SSO config must keep at least one enabled provider and one admin email — re-enable password login first to make this change.",
        ));
    }
    next.save(&app.db).await?;
    app.oidc.forget();
    Ok(Json(json!({ "config": next.view(&base) })))
}

const MAX_METADATA: usize = 5_000_000;

async fn import_metadata(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let input: ImportMetadata = body.parse(&IMPORT_METADATA)?;
    let unreadable = |message: String| ApiError::bad_request("parse_failed", message);
    let mut xml = input.xml.trim().to_owned();
    if xml.is_empty() {
        if input.url.is_empty() {
            return Err(ApiError::bad_request(
                "no_input",
                "Provide a metadata URL or paste the XML.",
            ));
        }
        let request = app.outbound.get(&input.url, &Route::default());
        let request = request.map_err(|e| unreadable(e.to_string()))?;
        let answer = request
            .header(
                header::ACCEPT,
                "application/samlmetadata+xml, application/xml, text/xml, */*",
            )
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| unreadable(format!("Could not fetch metadata: {}", reason(&e))))?;
        if !answer.status().is_success() {
            let status = answer.status().as_u16();
            return Err(ApiError::bad_request(
                "fetch_failed",
                format!("Could not fetch metadata (HTTP {status})."),
            ));
        }
        let bytes = read(answer, MAX_METADATA)
            .await
            .map_err(|_| ApiError::bad_request("too_large", "Metadata document is too large."))?;
        xml = String::from_utf8_lossy(&bytes).into_owned();
    }
    let metadata = parse_metadata(&xml).map_err(|e| unreadable(e.to_string()))?;
    Ok(Json(json!({ "metadata": metadata })))
}

/// A cuál de los dos paneles se vuelve. Nunca una dirección escrita por quien pide: el código de ingreso
/// terminaría en otro sitio.
fn return_to(raw: Option<&str>) -> &'static str {
    if raw == Some("client") {
        "client"
    } else {
        "operator"
    }
}

async fn oauth_start(
    State(app): State<App>,
    Path(id): Path<String>,
    BaseUrl(base): BaseUrl,
    query: Query,
) -> Response {
    let to = return_to(query.text("returnTo"));
    match sso::oauth_start(&app, &id, &base, to).await {
        Ok(url) => redirect(url),
        Err(error) => sign_in_failed(&app, to, error),
    }
}

async fn oauth_callback(State(app): State<App>, Path(id): Path<String>, query: Query) -> Response {
    let pending = match sso::oauth_pending(&app, &id, query.text("state")).await {
        Ok(pending) => pending,
        Err(error) => return sign_in_failed(&app, return_to(query.text("returnTo")), error),
    };
    let to = return_to(Some(&pending.return_to));
    let answer = |name: &str| query.text(name).map(str::to_owned);
    match sso::oauth_finish(&app, &pending, answer).await {
        Ok(code) => back(&app, to, "code", &code),
        Err(error) => sign_in_failed(&app, to, error),
    }
}

async fn saml_start(State(app): State<App>, BaseUrl(base): BaseUrl, query: Query) -> Response {
    let to = return_to(query.text("returnTo"));
    match sso::saml_start(&app, &base, to).await {
        Ok(url) => redirect(url),
        Err(error) => sign_in_failed(&app, to, error),
    }
}

/// Acá manda el navegador lo que firmó el proveedor.
async fn saml_callback(State(app): State<App>, BaseUrl(base): BaseUrl, body: Payload) -> Response {
    let body = body.value.unwrap_or_default();
    let to = return_to(body["RelayState"].as_str());
    let response = body["SAMLResponse"].as_str().unwrap_or_default();
    match sso::saml_finish(&app, &base, response).await {
        Ok(code) => back(&app, to, "code", &code),
        Err(error) => sign_in_failed(&app, to, error),
    }
}

fn redirect(url: String) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, url)]).into_response()
}

/// Vuelve a la pantalla de ingreso de un panel con un dato. A la consola se vuelve con una ruta relativa,
/// porque la sirve Kravn mismo; al chat, solo a la dirección configurada. Ninguna sale de los encabezados
/// del pedido.
fn back(app: &App, to: &str, name: &str, value: &str) -> Response {
    let query = format!("/login?{name}={}", encode(value));
    if to != "client" {
        return redirect(query);
    }
    if app.env.client_url.is_empty() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "text/plain")],
            "Client SSO return is not configured. Set KRAVN_CLIENT_URL.",
        )
            .into_response();
    }
    redirect(format!("{}{query}", app.env.client_url))
}

fn sign_in_failed(app: &App, to: &str, error: ApiError) -> Response {
    tracing::warn!(
        code = error.code(),
        error = error.message(),
        "SSO login error"
    );
    back(app, to, "sso_error", error.message())
}
