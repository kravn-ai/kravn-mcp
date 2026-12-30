//! La cola de pedidos que esperan aprobación. Espejo de `routes/approvals.routes.ts`.

use crate::auth::guard::Session;
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/approvals", get(pending))
        .route("/api/approvals/{id}/decision", post(decide))
}

async fn pending(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("servers.read")?;
    Ok(Json(json!({ "approvals": app.approvals.pending().await? })))
}

async fn decide(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.write")?;
    let body = body.value.unwrap_or_default();
    let approve = body["approve"]
        .as_bool()
        .ok_or_else(|| ApiError::bad_request("bad_request", "Provide { approve: boolean }."))?;
    let reason = body["reason"].as_str().unwrap_or_default();
    let reason: String = reason.chars().take(500).collect();
    let approval = app.approvals.decide(&id, approve, &session.user, &reason);
    Ok(Json(json!({ "approval": approval.await? })))
}
