//! Los plugins y las cadenas en las que corren. Espejo de `routes/plugins.routes.ts` y
//! `routes/pipeline.routes.ts`.

use crate::auth::guard::Session;
use crate::contracts::registry::{
    ImportPlugin, Steps, Trace, UpdatePlugin, IMPORT_PLUGIN, TRACE, UPDATE_CHAIN, UPDATE_PLUGIN,
};
use crate::http::{body::Payload, error::ApiError, query::Query, Json};
use crate::mcp::registry::describe;
use crate::plugins::manager::GLOBAL;
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post, put};
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/plugins", get(list))
        .route("/api/plugins/rescan", post(rescan))
        .route("/api/plugins/import", post(import))
        .route("/api/plugins/{id}", patch(update).delete(remove))
        .route("/api/pipeline", get(chains))
        .route("/api/pipeline/{scope}/{point}", put(set_chain))
        .route("/api/pipeline/{scope}/{point}/trace", post(trace))
}

fn failed(code: &'static str) -> impl Fn(anyhow::Error) -> ApiError {
    move |error| ApiError::bad_request(code, describe(&error))
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    Ok(Json(app.plugins.list()))
}

async fn rescan(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    app.plugins.scan().await?;
    app.registry.plugins_changed().await?;
    Ok(Json(app.plugins.list()))
}

async fn import(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("settings.write")?;
    let request: ImportPlugin = body.parse(&IMPORT_PLUGIN)?;
    let plugin = app.plugins.import(&request.source).await;
    let plugin = plugin.map_err(failed("import_failed"))?;
    app.registry.plugins_changed().await?;
    Ok((StatusCode::CREATED, Json(json!({ "plugin": plugin }))))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let request: UpdatePlugin = body.parse(&UPDATE_PLUGIN)?;
    let failed = failed("update_failed");
    if let Some(config) = request.config {
        app.plugins.configure(&id, config).await.map_err(&failed)?;
    }
    if let Some(enabled) = request.enabled {
        app.plugins.enable(&id, enabled).await.map_err(&failed)?;
    }
    app.registry.plugins_changed().await?;
    Ok(Json(app.plugins.list()))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.require("settings.write")?;
    let done = app.plugins.remove(&id).await;
    done.map_err(failed("remove_failed"))?;
    app.registry.plugins_changed().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn chains(
    State(app): State<App>,
    session: Session,
    query: Query,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    let scope = query.text("scope").filter(|scope| !scope.is_empty());
    Ok(Json(app.plugins.chains(scope.unwrap_or(GLOBAL))))
}

async fn set_chain(
    State(app): State<App>,
    session: Session,
    Path((scope, point)): Path<(String, String)>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let request: Steps = body.parse(&UPDATE_CHAIN)?;
    let steps = request.steps.into_iter().map(|s| (s.plugin_id, s.enabled));
    let done = app.plugins.set_chain(&scope, &point, steps.collect()).await;
    done.map_err(failed("pipeline_update_failed"))?;
    Ok(Json(app.plugins.chains(&scope)))
}

async fn trace(
    State(app): State<App>,
    session: Session,
    Path((scope, point)): Path<(String, String)>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let Trace {
        payload,
        server,
        tool,
    } = body.parse(&TRACE)?;
    let trace = app.plugins.trace(&scope, &point, payload, server, tool);
    let trace = trace.await.map_err(failed("pipeline_trace_failed"))?;
    Ok(Json(trace))
}
