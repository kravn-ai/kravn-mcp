//! Los prompts que se escriben en Kravn. Espejo de `routes/local-prompts.routes.ts`.

use crate::auth::guard::Session;
use crate::contracts::registry::{Preview, CREATE_PROMPT, PREVIEW, UPDATE_PROMPT};
use crate::db::prompts::{self, Fields};
use crate::db::{is_duplicate, Store};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use crate::template::render;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::Router;
use serde_json::{json, Map, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/local-prompts", get(list).post(create))
        .route("/api/local-prompts/preview", post(preview))
        .route("/api/local-prompts/{id}", patch(update).delete(remove))
}

fn name_taken() -> ApiError {
    ApiError::conflict("name_taken", "A prompt with that name already exists.")
}

/// Un nombre repetido, o cualquier otra falla de la base.
fn stored(error: anyhow::Error) -> ApiError {
    if is_duplicate(&error) {
        name_taken()
    } else {
        error.into()
    }
}

async fn check(db: &Store, new: &Fields, own: Option<&str>) -> Result<(), ApiError> {
    if let Some(name) = &new.name {
        let taken = prompts::by_name(db, name).await?;
        if taken.is_some_and(|p| Some(p.id.as_str()) != own) {
            return Err(name_taken());
        }
    }
    if let Some(template) = &new.template {
        let compiled = render(template, &Map::new()).await;
        compiled.map_err(|e| ApiError::bad_request("invalid_template", e.to_string()))?;
    }
    Ok(())
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("registry.read")?;
    let prompts = prompts::list(&app.db).await?;
    Ok(Json(json!({ "localPrompts": prompts })))
}

async fn preview(session: Session, body: Payload) -> Result<Json<Value>, ApiError> {
    session.require("registry.read")?;
    let request: Preview = body.parse(&PREVIEW)?;
    let rendered = render(&request.template, &request.values).await;
    let rendered = rendered.map_err(|e| ApiError::bad_request("render_error", e.to_string()))?;
    Ok(Json(json!({ "rendered": rendered })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("registry.write")?;
    let new: Fields = body.parse(&CREATE_PROMPT)?;
    check(&app.db, &new, None).await?;
    let prompt = prompts::create(&app.db, new).await.map_err(stored)?;
    app.registry.changed();
    let body = json!({ "localPrompt": prompt });
    Ok((StatusCode::CREATED, Json(body)))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("registry.write")?;
    let new: Fields = body.parse(&UPDATE_PROMPT)?;
    check(&app.db, &new, Some(&id)).await?;
    prompts::update(&app.db, &id, new).await.map_err(stored)?;
    app.registry.changed();
    let prompt = prompts::by_id(&app.db, &id).await?;
    let prompt = prompt.ok_or_else(|| ApiError::not_found("Prompt not found."))?;
    Ok(Json(json!({ "localPrompt": prompt })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.require("registry.write")?;
    prompts::delete(&app.db, &id).await?;
    app.registry.changed();
    Ok(StatusCode::NO_CONTENT)
}
