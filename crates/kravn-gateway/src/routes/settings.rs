//! La configuración de la aplicación. Espejo de `routes/settings.routes.ts`.

use crate::auth::{guard::Session, sso::AuthConfig};
use crate::contracts::settings::SETTINGS_UI;
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::State;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new().route("/api/settings", get(read).put(update))
}

async fn read(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    let settings = app.settings.get();
    Ok(Json(json!({ "settings": *settings, "ui": *SETTINGS_UI })))
}

async fn update(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let patch = body.value.unwrap_or_default();
    let passwords_off = patch["auth"]["passwordLoginEnabled"] == false;
    if passwords_off && !AuthConfig::load(&app.db).await?.has_reachable_admin() {
        return Err(ApiError::bad_request(
            "passwordless_lockout",
            "Cannot disable local password login: first enable an SSO provider AND designate at least one admin email (Authentication page), or you would lock everyone out.",
        ));
    }
    match app.settings.update(&patch).await? {
        Ok(settings) => Ok(Json(json!({ "settings": *settings }))),
        Err(issues) => Err(ApiError::bad_request(
            "invalid_settings",
            issues.to_string(),
        )),
    }
}
