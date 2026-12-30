//! El resumen de la portada del panel. Espejo de `routes/overview.routes.ts`.

use crate::auth::guard::Session;
use crate::db::{catalog, endpoints, servers};
use crate::http::{error::ApiError, Json};
use crate::services::App;
use crate::version::app_version;
use axum::extract::State;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new().route("/api/overview", get(overview))
}

async fn overview(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("servers.read")?;
    let db = &app.db;
    let found = tokio::try_join!(
        servers::list(db),
        endpoints::list(db),
        catalog::tools(db),
        catalog::resources(db),
        catalog::prompts(db),
    );
    let connected = found.is_ok();
    let (servers, endpoints, tools, resources, prompts) = found.unwrap_or_else(|error| {
        tracing::warn!(error = %format!("{error:#}"), "overview: database query failed");
        Default::default()
    });
    let online = servers.iter().filter(|s| s.status == "online").count();
    let active = endpoints.iter().filter(|e| e.enabled).count();
    let count = |total: usize, enabled: usize| json!({ "total": total, "enabled": enabled });
    Ok(Json(json!({
        "instanceName": app.settings.get().general.instance_name,
        "version": app_version(),
        "mcpEndpoints": { "total": endpoints.len(), "active": active },
        "plugins": app.plugins.summary(),
        "servers": { "total": servers.len(), "online": online },
        "tools": count(tools.len(), tools.iter().filter(|t| t.enabled).count()),
        "prompts": count(prompts.len(), prompts.iter().filter(|p| p.enabled).count()),
        "resources": count(resources.len(), resources.iter().filter(|r| r.enabled).count()),
        "database": { "kind": db.engine(), "connected": connected },
    })))
}
