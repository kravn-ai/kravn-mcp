//! La configuración de las automatizaciones y su historial. Correrlas va aparte.

use super::{check_choices, only_usable};
use crate::auth::guard::Session;
use crate::auth::AuthUser;
use crate::automations::next_run;
use crate::contracts::chat::{AutomationFields, CREATE_AUTOMATION, UPDATE_AUTOMATION};
use crate::db::automations::{self, Automation, Config};
use crate::db::conversations;
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::Router;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jiff::Timestamp;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/chat/automations", get(list).post(create))
        .route("/api/chat/automations/{id}", put(update).delete(remove))
        .route("/api/chat/automations/{id}/deliveries", get(deliveries))
        .route("/api/chat/automations/{id}/runs", get(runs))
}

async fn find(app: &App, user: &AuthUser, id: &str) -> Result<Automation, ApiError> {
    let automation = automations::by_id(&app.db, &user.id, id).await?;
    automation.ok_or_else(|| ApiError::not_found("Automation not found."))
}

/// Deja en `target` lo que vino, si vino.
fn set<T>(target: &mut T, value: Option<T>) {
    if let Some(value) = value {
        *target = value;
    }
}

/// Aplica lo que se pidió sobre lo que había, y comprueba que lo que queda se pueda correr.
async fn apply(
    app: &App,
    user: &AuthUser,
    mut config: Config,
    request: AutomationFields,
) -> Result<Config, ApiError> {
    let (project, agent) = (request.project_id, request.agent_id);
    check_choices(app, user, project.as_deref(), agent.as_deref()).await?;
    let chosen = |id: String| Some(id).filter(|id| !id.is_empty());
    set(&mut config.project_id, project.map(chosen));
    set(&mut config.agent_id, agent.map(chosen));
    if let Some(mut tools) = request.tool_ids {
        only_usable(app, user, &mut tools, &[]).await?;
        config.tool_ids = tools;
    }
    if let Some(secret) = request.event_secret {
        config.event_secret = match secret.trim() {
            "" => String::new(),
            _ => app.encryptor.encrypt(&secret)?,
        };
    }
    set(&mut config.name, request.name);
    set(&mut config.prompt, request.prompt);
    set(&mut config.provider_id, request.provider_id);
    set(&mut config.model, request.model);
    set(&mut config.vserver_slug, request.vserver_slug);
    set(&mut config.kind, request.kind);
    set(&mut config.cron, request.cron);
    set(&mut config.run_at, request.run_at);
    set(&mut config.timezone, request.timezone);
    set(&mut config.enabled, request.enabled);
    set(&mut config.event_auth, request.event_auth);
    set(&mut config.payload_template, request.payload_template);
    set(&mut config.event_filter, request.event_filter);
    set(&mut config.max_runs_per_hour, request.max_runs_per_hour);
    set(&mut config.history_limit, request.history_limit);
    set(&mut config.memory_enabled, request.memory_enabled);
    if config.timezone.is_empty() {
        config.timezone = "UTC".into();
    }
    // Todas tienen el suyo, también las que hoy no reciben avisos: así cambiarlas a `event` no pide otro paso. Si no
    // piden un secreto, es lo único que separa a la automatización de internet.
    if config.event_token.is_empty() || request.rotate_token == Some(true) {
        config.event_token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>());
    }

    let bad = |message| Err(ApiError::bad_request("bad_request", message));
    match config.kind.as_str() {
        "cron" if config.cron.trim().is_empty() => return bad("A cron expression is required."),
        "once" if config.run_at.trim().is_empty() => return bad("A date/time is required."),
        "event" if config.event_auth != "none" && config.event_secret.is_empty() => {
            return bad("A secret is required for this authentication mode.")
        }
        _ => {}
    }
    config.next_run_at = None;
    if config.enabled {
        let (kind, cron, at) = (&config.kind, &config.cron, &config.run_at);
        match next_run(kind, cron, at, &config.timezone, Timestamp::now()) {
            Ok(next) => config.next_run_at = next,
            Err(message) => return bad(message),
        }
    }
    Ok(config)
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let automations = automations::list(&app.db, &session.user.id).await?;
    Ok(Json(json!({ "automations": automations })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request = body.parse(&CREATE_AUTOMATION)?;
    let defaults = Config {
        enabled: true,
        event_auth: "none".into(),
        max_runs_per_hour: 60,
        history_limit: 10,
        ..Config::default()
    };
    let config = apply(&app, &session.user, defaults, request).await?;
    let automation = automations::create(&app.db, &session.user.id, config).await?;
    let body = Json(json!({ "automation": automation }));
    Ok((StatusCode::CREATED, body))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    let request = body.parse(&UPDATE_AUTOMATION)?;
    let current = find(&app, &session.user, &id).await?;
    let config = apply(&app, &session.user, current.config, request).await?;
    automations::update(&app.db, &session.user.id, &id, config).await?;
    let automation = find(&app, &session.user, &id).await?;
    Ok(Json(json!({ "automation": automation })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    automations::delete(&app.db, &session.user.id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Los avisos que le llegaron, también los que no arrancaron nada: con uno a la vista se arman el filtro y la
/// plantilla.
async fn deliveries(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    find(&app, &session.user, &id).await?;
    let deliveries = automations::deliveries(&app.db, &session.user.id, &id).await?;
    Ok(Json(json!({ "deliveries": deliveries })))
}

/// Las corridas y las conversaciones que abrieron, que no aparecen entre los chats de la persona.
async fn runs(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    find(&app, &session.user, &id).await?;
    let me = &session.user.id;
    Ok(Json(json!({
        "runs": automations::runs(&app.db, me, &id).await?,
        "conversations": conversations::of_automation(&app.db, me, &id).await?,
    })))
}
