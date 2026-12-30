//! Sondas de salud y estado inicial. Espejo de `routes/system.routes.ts`.

use crate::auth::sso::{AuthConfig, Method};
use crate::contracts::settings::Branding;
use crate::http::error::ApiError;
use crate::http::Json;
use crate::services::App;
use crate::version::app_version;
use axum::extract::State;
use axum::routing::get;
use axum::Router;
use serde::Serialize;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/healthz", get(ok))
        .route("/readyz", get(ok))
        .route("/api/bootstrap", get(bootstrap))
}

async fn ok() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    instance_name: String,
    version: String,
    setup_required: bool,
    public_registration: bool,
    password_login_enabled: bool,
    sso_methods: Vec<Method>,
    branding: Branding,
    locale: String,
}

/// Lo que el panel necesita antes de ingresar: si hay que hacer el alta, cómo se entra y con qué marca.
async fn bootstrap(State(app): State<App>) -> Result<Json<Bootstrap>, ApiError> {
    let settings = app.settings.get();
    // Sin los botones de SSO todavía se puede ingresar con contraseña, y arreglarlo.
    let sso = AuthConfig::load(&app.db).await.unwrap_or_else(|error| {
        tracing::error!(error = %format!("{error:#}"), "SSO sign-in is not available");
        AuthConfig::default()
    });
    Ok(Json(Bootstrap {
        instance_name: settings.general.instance_name.clone(),
        version: app_version(),
        setup_required: app.auth.setup_required().await?,
        public_registration: settings.auth.public_registration_enabled,
        password_login_enabled: settings.auth.password_login_enabled,
        sso_methods: sso.methods(),
        branding: settings.branding.clone(),
        locale: settings.general.locale.clone(),
    }))
}
