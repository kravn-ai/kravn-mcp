//! La administración de los agentes de la organización. Espejo de `routes/agents.routes.ts`. Quien los usa los ve en
//! `/api/chat/agents`.

use crate::auth::guard::Session;
use crate::contracts::chat::{AgentFields, CREATE_AGENT, UPDATE_AGENT};
use crate::db::agents::{self, Agent};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/agents", get(list).post(create))
        .route("/api/agents/{id}", get(show).put(update).delete(remove))
}

async fn find(app: &App, id: &str) -> Result<Agent, ApiError> {
    let agent = agents::by_id(&app.db, id).await?;
    agent.ok_or_else(|| ApiError::not_found("Agent not found."))
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    Ok(Json(json!({ "agents": agents::list(&app.db).await? })))
}

async fn show(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    Ok(Json(json!({ "agent": find(&app, &id).await? })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("settings.write")?;
    let request: AgentFields = body.parse(&CREATE_AGENT)?;
    let agent = agents::create(&app.db, request).await?;
    Ok((StatusCode::CREATED, Json(json!({ "agent": agent }))))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let request: AgentFields = body.parse(&UPDATE_AGENT)?;
    agents::update(&app.db, &id, request).await?;
    Ok(Json(json!({ "agent": find(&app, &id).await? })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.require("settings.write")?;
    agents::delete(&app.db, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}
