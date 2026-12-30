//! Los proyectos, sus documentos y con quién se comparten.

use super::{find_project, only_usable};
use crate::auth::guard::Session;
use crate::auth::AuthUser;
use crate::contracts::chat::{
    AddDocument, ProjectFields, ShareProject, ADD_DOCUMENT, CREATE_PROJECT, SHARE_PROJECT,
    UPDATE_PROJECT,
};
use crate::db::projects::{self, Project};
use crate::db::{conversations, users};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::Router;
use serde_json::{json, Value};

/// Cuántos caracteres pueden sumar los documentos de un proyecto: se leen todos en cada mensaje.
const MAX_DOCUMENTS: i64 = 5_000_000;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/chat/projects", get(list).post(create))
        .route(
            "/api/chat/projects/{id}",
            get(show).put(update).delete(remove),
        )
        .route("/api/chat/projects/{id}/share", post(share))
        .route("/api/chat/projects/{id}/share/{user}", delete(unshare))
        .route("/api/chat/projects/{id}/documents", post(add_document))
        .route(
            "/api/chat/projects/{id}/documents/{document}",
            delete(delete_document),
        )
}

async fn find_editable(app: &App, user: &AuthUser, id: &str) -> Result<Project, ApiError> {
    let project = find_project(app, user, id).await?;
    if project.access == "viewer" {
        let message = "You have read-only access to this project.";
        return Err(ApiError::forbidden("forbidden", message));
    }
    Ok(project)
}

async fn owns(app: &App, user: &AuthUser, id: &str) -> Result<bool, ApiError> {
    let project = projects::by_id(&app.db, &user.id, id).await?;
    Ok(project.is_some_and(|p| p.access == "owner"))
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let projects = projects::list(&app.db, &session.user.id).await?;
    Ok(Json(json!({ "projects": projects })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut request: ProjectFields = body.parse(&CREATE_PROJECT)?;
    if let Some(tools) = &mut request.tool_ids {
        only_usable(&app, &session.user, tools, &[]).await?;
    }
    let project = projects::create(&app.db, &session.user.id, request).await?;
    Ok((StatusCode::CREATED, Json(json!({ "project": project }))))
}

async fn show(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let me = &session.user;
    let project = find_project(&app, me, &id).await?;
    Ok(Json(json!({
        "project": project,
        "documents": projects::documents(&app.db, &me.id, &id).await?,
        "conversations": conversations::in_project(&app.db, &me.id, &id).await?,
        "members": projects::members(&app.db, &me.id, &id).await?,
    })))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    let mut request: ProjectFields = body.parse(&UPDATE_PROJECT)?;
    let current = find_editable(&app, &session.user, &id).await?;
    if let Some(tools) = &mut request.tool_ids {
        // Quien edita puede llegar a menos herramientas que el dueño, y no las ve para elegirlas: las que ya
        // estaban quedan.
        only_usable(&app, &session.user, tools, &current.tool_ids).await?;
    }
    projects::update(&app.db, &session.user.id, &id, request).await?;
    let project = find_project(&app, &session.user, &id).await?;
    Ok(Json(json!({ "project": project })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    projects::delete(&app.db, &session.user.id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn share(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request: ShareProject = body.parse(&SHARE_PROJECT)?;
    let me = &session.user;
    // Va antes de buscar a la otra persona: quien no es el dueño no averigua por acá qué cuentas existen.
    if !owns(&app, me, &id).await? {
        let message = "Only the project owner can share it.";
        return Err(ApiError::forbidden("forbidden", message));
    }
    let target = users::by_email(&app.db, &request.email).await?;
    let target = target.ok_or_else(|| ApiError::not_found("No Kravn user with that email."))?;
    if target.id == me.id {
        let message = "You already own this project.";
        return Err(ApiError::bad_request("bad_request", message));
    }
    projects::share(&app.db, &me.id, &id, &target.id, &request.role).await?;
    let members = projects::members(&app.db, &me.id, &id).await?;
    Ok((StatusCode::CREATED, Json(json!({ "members": members }))))
}

async fn unshare(
    State(app): State<App>,
    session: Session,
    Path((id, user)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    if !owns(&app, &session.user, &id).await? {
        let message = "Only the project owner can manage sharing.";
        return Err(ApiError::forbidden("forbidden", message));
    }
    projects::unshare(&app.db, &session.user.id, &id, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_document(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request: AddDocument = body.parse(&ADD_DOCUMENT)?;
    let me = &session.user;
    find_editable(&app, me, &id).await?;
    let kept = projects::documents(&app.db, &me.id, &id).await?;
    let used: i64 = kept.iter().map(|d| d.size).sum();
    if used + request.content.chars().count() as i64 > MAX_DOCUMENTS {
        let message = "This project already holds too many documents (max 5,000,000 characters). Delete one first.";
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            message,
        ));
    }
    let document =
        projects::add_document(&app.db, &me.id, &id, &request.name, &request.content).await?;
    let document = document.ok_or_else(|| ApiError::not_found("Project not found."))?;
    Ok((StatusCode::CREATED, Json(json!({ "document": document }))))
}

async fn delete_document(
    State(app): State<App>,
    session: Session,
    Path((id, document)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    find_editable(&app, &session.user, &id).await?;
    projects::delete_document(&app.db, &session.user.id, &id, &document).await?;
    Ok(StatusCode::NO_CONTENT)
}
