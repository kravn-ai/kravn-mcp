//! El uso de hoy y sus topes. Espejo de `routes/usage.routes.ts`.

use crate::auth::guard::Session;
use crate::http::{error::ApiError, Json};
use crate::services::App;
use axum::extract::State;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new().route("/api/usage", get(report))
}

async fn report(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    let settings = app.settings.get();
    let limits = &settings.governance;
    Ok(Json(json!({
        "usage": app.usage.report().await?,
        "budgets": {
            "dailyTokenBudget": limits.daily_token_budget,
            "dailyCallBudget": limits.daily_call_budget,
            "budgetAction": limits.budget_action,
        },
    })))
}
