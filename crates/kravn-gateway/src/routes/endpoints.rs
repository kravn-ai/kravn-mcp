//! Los endpoints MCP: qué ofrece cada uno y quién lo usa. Espejo de esa parte de `routes/registry.routes.ts`.

use crate::auth::guard::Session;
use crate::contracts::registry::{EndpointFields, CREATE_ENDPOINT, UPDATE_ENDPOINT};
use crate::db::endpoints::{self, Endpoint};
use crate::db::{free_slug, Param, Store};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/mcp-endpoints", get(list).post(create))
        .route("/api/mcp-endpoints/{id}", patch(update).delete(remove))
        .route("/api/mcp-endpoints/{id}/clone", post(duplicate))
}

async fn slug(db: &Store, name: &str, own: Option<&str>) -> anyhow::Result<String> {
    free_slug(db, "virtual_servers", name, own).await
}

fn created(endpoint: &Endpoint) -> (StatusCode, Json<Value>) {
    let body = json!({ "mcpEndpoint": endpoint });
    (StatusCode::CREATED, Json(body))
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("endpoints.read")?;
    let endpoints = endpoints::list(&app.db).await?;
    Ok(Json(json!({ "mcpEndpoints": endpoints })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("endpoints.write")?;
    let new: EndpointFields = body.parse(&CREATE_ENDPOINT)?;
    let name = new.name.unwrap_or_default();
    let endpoint = Endpoint {
        slug: slug(&app.db, &name, None).await?,
        name,
        description: new.description.unwrap_or_default(),
        tool_ids: new.tool_ids.unwrap_or_default(),
        resource_ids: new.resource_ids.unwrap_or_default(),
        prompt_ids: new.prompt_ids.unwrap_or_default(),
        access: new.access.unwrap_or_default(),
        allowed_roles: new.allowed_roles.unwrap_or_default(),
        allowed_teams: new.allowed_teams.unwrap_or_default(),
        enabled: new.enabled.unwrap_or(true),
        ..Endpoint::default()
    };
    Ok(created(&endpoints::create(&app.db, endpoint).await?))
}

/// La copia nace apagada: la usarían los mismos equipos antes de que alguien la ajuste.
async fn duplicate(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("endpoints.write")?;
    let source = endpoints::by_id(&app.db, &id).await?;
    let source = source.ok_or_else(|| ApiError::not_found("MCP endpoint not found."))?;
    let name = format!("{} (copy)", source.name);
    let slug = slug(&app.db, &name, None).await?;
    let copy = endpoints::duplicate(&app.db, &source, &name, &slug).await?;
    app.plugins.reload_chains().await?;
    Ok(created(&copy))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("endpoints.write")?;
    let new: EndpointFields = body.parse(&UPDATE_ENDPOINT)?;
    let missing = || ApiError::not_found("Virtual server not found.");
    endpoints::by_id(&app.db, &id).await?.ok_or_else(missing)?;
    let mut changes: Vec<(&'static str, Param)> = Vec::new();
    if let Some(name) = &new.name {
        changes.push(("slug", slug(&app.db, name, Some(&id)).await?.into()));
    }
    let list = |ids: Option<Vec<String>>| ids.map(|ids| json!(ids).to_string());
    let texts = [
        ("name", new.name),
        ("description", new.description),
        ("tool_ids", list(new.tool_ids)),
        ("resource_ids", list(new.resource_ids)),
        ("prompt_ids", list(new.prompt_ids)),
        ("access", new.access),
        ("allowed_roles", list(new.allowed_roles)),
        ("allowed_teams", list(new.allowed_teams)),
    ];
    for (column, value) in texts {
        changes.extend(value.map(|value| (column, value.into())));
    }
    if let Some(enabled) = new.enabled {
        changes.push(("enabled", i64::from(enabled).into()));
    }
    endpoints::update(&app.db, &id, changes).await?;
    let endpoint = endpoints::by_id(&app.db, &id).await?.ok_or_else(missing)?;
    Ok(Json(json!({ "mcpEndpoint": endpoint })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.require("endpoints.delete")?;
    endpoints::delete(&app.db, &id).await?;
    app.plugins.reload_chains().await?;
    Ok(StatusCode::NO_CONTENT)
}
