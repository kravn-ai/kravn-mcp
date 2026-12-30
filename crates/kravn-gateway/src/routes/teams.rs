//! Equipos, su gente y qué endpoints MCP usa cada uno. Espejo de `routes/teams.routes.ts`.

use crate::auth::guard::Session;
use crate::contracts::permissions::PLATFORM_ADMIN_TEAM_ID;
use crate::contracts::users::{
    AddMember, CreateTeam, TeamAccess, UpdateTeam, ADD_MEMBER, CREATE_TEAM, TEAM_ACCESS,
    UPDATE_TEAM,
};
use crate::crypto::slugify;
use crate::db::catalog::{self, ToolName};
use crate::db::endpoints::{self, Endpoint};
use crate::db::teams::{self, Team};
use crate::db::{users, Store};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, patch, put};
use axum::Router;
use serde::Serialize;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/teams", get(list).post(create))
        .route("/api/teams/{id}", patch(update).delete(remove))
        .route("/api/teams/{id}/members", get(members).post(add_member))
        .route("/api/teams/{id}/members/{user}", delete(remove_member))
        .route("/api/teams/{id}/servers", get(access))
        .route("/api/teams/{id}/servers/{endpoint}", put(set_access))
}

async fn find(db: &Store, id: &str) -> Result<Team, ApiError> {
    let team = teams::by_id(db, id).await?;
    team.ok_or_else(|| ApiError::not_found("Team not found."))
}

/// `datos`, `datos-2`, `datos-3`… hasta uno libre.
async fn free_slug(db: &Store, name: &str, own_id: Option<&str>) -> anyhow::Result<String> {
    let base = slugify(name);
    let mut slug = base.clone();
    let mut n = 1;
    while let Some(taken) = teams::by_slug(db, &slug).await? {
        if Some(taken.id.as_str()) == own_id {
            break;
        }
        n += 1;
        slug = format!("{base}-{n}");
    }
    Ok(slug)
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("teams.read")?;
    Ok(Json(json!({ "teams": teams::list(&app.db).await? })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("teams.write")?;
    let request: CreateTeam = body.parse(&CREATE_TEAM)?;
    let slug = free_slug(&app.db, &request.name, None).await?;
    let team = teams::create(&app.db, &request.name, &slug, &request.description).await?;
    Ok((StatusCode::CREATED, Json(json!({ "team": team }))))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("teams.write")?;
    let request: UpdateTeam = body.parse(&UPDATE_TEAM)?;
    let slug = match &request.name {
        Some(name) => Some(free_slug(&app.db, name, Some(&id)).await?),
        None => None,
    };
    teams::update(&app.db, &id, request.name, slug, request.description).await?;
    Ok(Json(json!({ "team": find(&app.db, &id).await? })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.require("teams.write")?;
    if id == PLATFORM_ADMIN_TEAM_ID {
        return Err(ApiError::bad_request(
            "protected_team",
            "The Platform Administrator Team cannot be deleted; it gates console access.",
        ));
    }
    // Primero se le quita el acceso: que no quede ninguno a nombre de un equipo que ya no existe.
    for endpoint in endpoints::list(&app.db).await? {
        if endpoint.allowed_teams.contains(&id) {
            endpoints::set_team_access(&app.db, &endpoint.id, &id, None).await?;
        }
    }
    teams::delete(&app.db, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Quien no es administrador solo ve la gente de sus propios equipos.
async fn members(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.require("teams.read")?;
    find(&app.db, &id).await?;
    if session.user.role != "admin" && !session.user.teams.contains(&id) {
        return Err(ApiError::forbidden(
            "forbidden",
            "You are not a member of this team.",
        ));
    }
    Ok(Json(
        json!({ "members": teams::members(&app.db, &id).await? }),
    ))
}

async fn add_member(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("teams.write")?;
    let request: AddMember = body.parse(&ADD_MEMBER)?;
    find(&app.db, &id).await?;
    if users::by_id(&app.db, &request.user_id).await?.is_none() {
        return Err(ApiError::bad_request("no_user", "No such user."));
    }
    teams::add_member(&app.db, &id, &request.user_id, &request.role).await?;
    Ok(Json(
        json!({ "members": teams::members(&app.db, &id).await? }),
    ))
}

async fn remove_member(
    State(app): State<App>,
    session: Session,
    Path((id, user_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    session.require("teams.write")?;
    if id == PLATFORM_ADMIN_TEAM_ID && user_id == session.user.id {
        return Err(ApiError::bad_request(
            "self_lockout",
            "You cannot remove yourself from the Platform Administrator Team.",
        ));
    }
    teams::remove_member(&app.db, &id, &user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Un endpoint MCP visto desde un equipo: si lo usa, y si usa todas sus herramientas o algunas.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Access {
    id: String,
    name: String,
    slug: String,
    access: String,
    enabled: bool,
    granted: bool,
    all_tools: bool,
    tool_ids: Vec<String>,
    tools: Vec<ToolName>,
}

async fn describe(
    db: &Store,
    team_id: &str,
    endpoint: Endpoint,
    tools: &[ToolName],
) -> anyhow::Result<Access> {
    let subset = teams::tool_subset(db, team_id, &endpoint.id).await?;
    let own = tools.iter().filter(|t| endpoint.tool_ids.contains(&t.id));
    Ok(Access {
        granted: endpoint.allowed_teams.iter().any(|t| t == team_id),
        all_tools: subset.is_empty(),
        tool_ids: subset,
        tools: own.cloned().collect(),
        id: endpoint.id,
        name: endpoint.name,
        slug: endpoint.slug,
        access: endpoint.access,
        enabled: endpoint.enabled,
    })
}

async fn access(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.require("teams.write")?;
    find(&app.db, &id).await?;
    let tools = catalog::tool_names(&app.db).await?;
    let mut servers = Vec::new();
    for endpoint in endpoints::list(&app.db).await? {
        servers.push(describe(&app.db, &id, endpoint, &tools).await?);
    }
    Ok(Json(json!({ "servers": servers })))
}

async fn set_access(
    State(app): State<App>,
    session: Session,
    Path((id, endpoint_id)): Path<(String, String)>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("teams.write")?;
    let request: TeamAccess = body.parse(&TEAM_ACCESS)?;
    let db = &app.db;
    find(db, &id).await?;
    let not_found = || ApiError::not_found("Virtual server not found.");
    let endpoint = endpoints::by_id(db, &endpoint_id)
        .await?
        .ok_or_else(not_found)?;

    let mut subset = request.tool_ids.unwrap_or_default();
    let asked = !subset.is_empty();
    subset.retain(|t| endpoint.tool_ids.contains(t));
    if request.granted && asked && subset.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_tools",
            "None of the selected tools belong to this MCP endpoint.",
        ));
    }
    let grant = request.granted.then_some(&subset[..]);
    endpoints::set_team_access(db, &endpoint.id, &id, grant)
        .await?
        .ok_or_else(not_found)?;

    let updated = endpoints::by_id(db, &endpoint.id)
        .await?
        .ok_or_else(not_found)?;
    let tools = catalog::tool_names(db).await?;
    let server = describe(db, &id, updated, &tools).await?;
    Ok(Json(json!({ "server": server })))
}
