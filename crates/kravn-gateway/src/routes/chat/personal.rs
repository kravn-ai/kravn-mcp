//! Las plantillas que cada uno guarda, y lo que quiere que el asistente recuerde siempre.

use crate::auth::guard::Session;
use crate::contracts::chat::{Memory, PromptFields, CREATE_PROMPT, MEMORY, UPDATE_PROMPT};
use crate::db::{memory, user_prompts};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/chat/prompts", get(list_prompts).post(create_prompt))
        .route(
            "/api/chat/prompts/{id}",
            put(update_prompt).delete(delete_prompt),
        )
        .route("/api/chat/memory", get(list_memory).post(create_memory))
        .route(
            "/api/chat/memory/{id}",
            put(update_memory).delete(delete_memory),
        )
}

async fn list_prompts(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let prompts = user_prompts::list(&app.db, &session.user.id).await?;
    Ok(Json(json!({ "prompts": prompts })))
}

async fn create_prompt(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request: PromptFields = body.parse(&CREATE_PROMPT)?;
    let name = request.name.unwrap_or_default();
    let content = request.content.unwrap_or_default();
    let prompt = user_prompts::create(&app.db, &session.user.id, name.trim(), &content).await?;
    Ok((StatusCode::CREATED, Json(json!({ "prompt": prompt }))))
}

async fn update_prompt(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    let request: PromptFields = body.parse(&UPDATE_PROMPT)?;
    let me = &session.user.id;
    user_prompts::update(&app.db, me, &id, request.name, request.content).await?;
    let prompt = user_prompts::by_id(&app.db, me, &id).await?;
    let prompt = prompt.ok_or_else(|| ApiError::not_found("Prompt not found."))?;
    Ok(Json(json!({ "prompt": prompt })))
}

async fn delete_prompt(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    user_prompts::delete(&app.db, &session.user.id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_memory(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let memory = memory::list(&app.db, &session.user.id).await?;
    Ok(Json(json!({ "memory": memory })))
}

async fn create_memory(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request: Memory = body.parse(&MEMORY)?;
    let item = memory::create(&app.db, &session.user.id, request.content.trim()).await?;
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

async fn update_memory(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    let request: Memory = body.parse(&MEMORY)?;
    let me = &session.user.id;
    memory::update(&app.db, me, &id, request.content.trim()).await?;
    let item = memory::by_id(&app.db, me, &id).await?;
    let item = item.ok_or_else(|| ApiError::not_found("Memory not found."))?;
    Ok(Json(json!({ "item": item })))
}

async fn delete_memory(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    memory::delete(&app.db, &session.user.id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}
