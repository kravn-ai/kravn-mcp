//! Kravn como agente de otros agentes, con el protocolo A2A. Espejo de `a2a/a2a.service.ts`.
//!
//! Cada habilidad que publica es un agente de Kravn o un endpoint MCP. Un encargo corre como un turno de chat de quien
//! lo hizo: con su acceso y con los mismos controles.

use crate::audit::Event;
use crate::auth::AuthUser;
use crate::chat::access::can_use_agent;
use crate::chat::turn::{self, Turn};
use crate::contracts::a2a::{Push, Send, SetPush, TaskQuery, SEND, SET_PUSH, TASK_ID, TASK_QUERY};
use crate::contracts::schema::Issues;
use crate::crypto::new_id;
use crate::db::a2a::{self as store, Changes, NewTask, Task};
use crate::db::agents::{self, Agent};
use crate::db::conversations::{self, NewConversation};
use crate::db::endpoints::{self, Endpoint};
use crate::db::{llm as providers, now};
use crate::mcp::access::can_use;
use crate::mcp::registry::describe;
use crate::otel;
use crate::outbound::Route;
use crate::plugins::js;
use crate::services::App;
use crate::version::app_version;
use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

pub const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL: i64 = -32603;
const TASK_NOT_FOUND: i64 = -32001;
const NOT_CANCELABLE: i64 = -32002;

/// Cuánto se sigue una tarea ajena a este pedido, y cada cuánto se la mira.
const FOLLOW: Duration = Duration::from_secs(600);
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// Un error del protocolo.
#[derive(Debug)]
pub struct Failure {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl Failure {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn json(&self) -> Value {
        let mut error = json!({ "code": self.code, "message": self.message });
        if let Some(data) = &self.data {
            error["data"] = data.clone();
        }
        error
    }
}

impl From<Issues> for Failure {
    fn from(issues: Issues) -> Self {
        Self {
            data: Some(issues.details()),
            ..Self::new(INVALID_PARAMS, "Invalid A2A parameters.")
        }
    }
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::new(INTERNAL, describe(&error))
    }
}

type Reply<T = Value> = Result<T, Failure>;

/// Quién hace el encargo, y desde dónde.
#[derive(Clone)]
pub struct Caller {
    pub user: AuthUser,
    pub ip: Option<String>,
}

/// Quién pregunta qué hay publicado.
#[derive(Clone, Copy)]
pub enum Viewer<'a> {
    /// Cualquiera: solo lo que está abierto a todos.
    Anyone,
    Person(&'a AuthUser),
    /// El panel: todo lo que se publica.
    Operator,
}

pub fn is_enabled(app: &App) -> bool {
    app.settings.get().a2a.server_enabled
}

// ─── Lo que publica ──────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
enum Skill {
    Agent(Agent),
    Endpoint(Endpoint),
}

impl Skill {
    fn id(&self) -> String {
        match self {
            Self::Agent(agent) => agent.id.clone(),
            Self::Endpoint(endpoint) => format!("endpoint:{}", endpoint.slug),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Agent(_) => "agent",
            Self::Endpoint(_) => "endpoint",
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Agent(agent) => &agent.name,
            Self::Endpoint(endpoint) => &endpoint.name,
        }
    }

    fn json(&self) -> Value {
        let name = self.name();
        let (description, fallback, tag) = match self {
            Self::Agent(agent) => (&agent.description, name.to_owned(), "agent"),
            Self::Endpoint(endpoint) => (
                &endpoint.description,
                format!("Run a task against the \"{name}\" MCP endpoint."),
                "mcp-endpoint",
            ),
        };
        let description = if description.is_empty() {
            &fallback
        } else {
            description
        };
        json!({
            "id": self.id(), "name": name, "description": description, "tags": [tag],
            "inputModes": ["text/plain"], "outputModes": ["text/plain"],
        })
    }
}

async fn skills(app: &App, viewer: Viewer<'_>) -> Result<Vec<Skill>> {
    let config = app.settings.get().a2a.clone();
    let mut out = Vec::new();
    if config.expose_agents {
        let mut agents = agents::list(&app.db).await?;
        agents.retain(|agent| match viewer {
            Viewer::Anyone => agent.enabled && agent.access == "authenticated",
            Viewer::Person(user) => can_use_agent(agent, user),
            Viewer::Operator => agent.enabled,
        });
        out.extend(agents.into_iter().map(Skill::Agent));
    }
    if config.expose_endpoints {
        let mut endpoints = endpoints::list(&app.db).await?;
        endpoints.retain(|endpoint| {
            endpoint.enabled
                && match viewer {
                    Viewer::Anyone => {
                        matches!(endpoint.access.as_str(), "public" | "authenticated")
                    }
                    Viewer::Person(user) => can_use(endpoint, user),
                    Viewer::Operator => true,
                }
        });
        out.extend(endpoints.into_iter().map(Skill::Endpoint));
    }
    Ok(out)
}

/// La tarjeta con la que otros agentes descubren a este.
pub async fn card(app: &App, base_url: &str, viewer: Viewer<'_>) -> Result<Value> {
    let settings = app.settings.get();
    let name = match settings.general.instance_name.as_str() {
        "" => "Kravn",
        name => name,
    };
    let skills = skills(app, viewer).await?;
    let skills: Vec<_> = skills.iter().map(Skill::json).collect();
    Ok(json!({
        "protocolVersion": "0.3.0",
        "name": format!("{name} (via Kravn)"),
        "description": "Governed agent-to-agent gateway. Delegated tasks run under Kravn identity, team entitlements, model/DLP governance and a tamper-evident audit trail — nothing leaves your perimeter.",
        "url": format!("{base_url}/a2a"),
        "preferredTransport": "JSONRPC",
        "version": app_version(),
        "provider": { "organization": name, "url": base_url },
        "capabilities": { "streaming": true, "pushNotifications": true, "stateTransitionHistory": true },
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": skills,
        "securitySchemes": { "bearer": {
            "type": "http", "scheme": "bearer", "bearerFormat": "JWT",
            "description": "A Kravn access token, or an OAuth 2.1 mcp-scoped token issued by this instance.",
        } },
        "security": [{ "bearer": [] }],
    }))
}

/// La habilidad pedida, si quien pide llega a ella. Con una sola disponible no hace falta decir cuál.
async fn skill(app: &App, params: &Send, user: &AuthUser) -> Reply<Skill> {
    let named = [
        params.message.metadata.get("kravn/skillId"),
        params.metadata.get("kravn/skillId"),
        params.metadata.get("skillId"),
    ];
    let mut skills = skills(app, Viewer::Person(user)).await?;
    if let Some(id) = named.into_iter().flatten().find_map(Value::as_str) {
        let endpoint = format!("endpoint:{id}");
        let found = skills
            .into_iter()
            .find(|s| s.id() == id || s.id() == endpoint);
        return found.ok_or_else(|| {
            let message = format!("Skill \"{id}\" is unknown or you are not entitled to it.");
            Failure::new(INVALID_PARAMS, message)
        });
    }
    match skills.len() {
        1 => Ok(skills.remove(0)),
        0 => {
            let message = "No A2A skills are available to you.";
            Err(Failure::new(INVALID_PARAMS, message))
        }
        _ => {
            let ids: Vec<_> = skills.iter().map(Skill::id).collect();
            let message = format!(
                "Specify a skill via message.metadata['kravn/skillId']. Available: {}.",
                ids.join(", ")
            );
            Err(Failure::new(INVALID_PARAMS, message))
        }
    }
}

// ─── Los métodos ─────────────────────────────────────────────────────────────────────────────────

pub async fn call(app: &App, method: &str, params: &Value, caller: &Caller) -> Reply {
    let user = &caller.user;
    match method {
        "message/send" => {
            let (job, wait) = accept(app, params, caller).await?;
            let task = show(&job.task);
            let work = otel::inherit(run(app.clone(), job, None));
            if !wait {
                tokio::spawn(work);
                return Ok(task);
            }
            Ok(show(&work.await?))
        }
        "tasks/get" => {
            let query: TaskQuery = TASK_QUERY.parse_as(given(params))?;
            let mut task = own(app, &query.id, user).await?;
            if let Some(last) = query.history_length {
                let extra = task.history.len().saturating_sub(last);
                task.history.drain(..extra);
            }
            Ok(show(&task))
        }
        "tasks/cancel" => cancel(app, params, caller).await,
        "tasks/pushNotificationConfig/set" => {
            let set: SetPush = SET_PUSH.parse_as(given(params))?;
            let task = own(app, &set.task_id, user).await?;
            let push = &set.push_notification_config;
            let id = notify_to(app, &task.id, push).await?;
            Ok(target(&task.id, &id, &push.url))
        }
        "tasks/pushNotificationConfig/get" => {
            let task = own(app, &id_of(params), user).await?;
            let wanted = params["pushNotificationConfigId"].as_str();
            let mut targets = store::pushes(&app.db, &task.id).await?.into_iter();
            let found = targets.find(|t| wanted.is_none_or(|id| id == t.id));
            let found = found
                .ok_or_else(|| Failure::new(INVALID_PARAMS, "No such push notification config."))?;
            Ok(target(&task.id, &found.id, &found.url))
        }
        "tasks/pushNotificationConfig/list" => {
            let task = own(app, &task_id(params)?, user).await?;
            let targets = store::pushes(&app.db, &task.id).await?;
            let targets = targets.iter().map(|t| target(&task.id, &t.id, &t.url));
            Ok(targets.collect())
        }
        "tasks/pushNotificationConfig/delete" => {
            let task = own(app, &id_of(params), user).await?;
            if let Some(id) = params["pushNotificationConfigId"].as_str() {
                store::delete_push(&app.db, &task.id, id).await?;
            }
            Ok(Value::Null)
        }
        _ => {
            let message = format!("Unknown A2A method: {method}");
            Err(Failure::new(METHOD_NOT_FOUND, message))
        }
    }
}

/// A dónde va lo que se cuenta en vivo. Si del otro lado se fueron, no llega y no pasa nada.
pub type Live = UnboundedSender<Value>;

/// `message/stream`: hace el encargo y cuenta cada paso.
pub async fn stream(app: &App, params: &Value, caller: &Caller, live: &Live) -> Reply<()> {
    let (job, _) = accept(app, params, caller).await?;
    let _ = live.send(show(&job.task));
    run(app.clone(), job, Some(live)).await?;
    Ok(())
}

/// `tasks/resubscribe`: sigue una tarea que ya está en curso, quizás en otra réplica.
pub async fn follow(app: &App, params: &Value, caller: &Caller, live: &Live) -> Reply<()> {
    let mut task = own(app, &task_id(params)?, &caller.user).await?;
    let _ = live.send(show(&task));
    let until = tokio::time::Instant::now() + FOLLOW;
    let mut told = false;
    while !is_paused(&task.state) && !live.is_closed() && tokio::time::Instant::now() < until {
        tokio::select! {
            () = tokio::time::sleep(LOOK_EVERY) => {}
            () = app.stopping.cancelled() => break,
        }
        let fresh = own(app, &task.id, &caller.user).await?;
        let changed = fresh.state != task.state;
        task = fresh;
        if changed {
            told = is_over(&task.state);
            let _ = live.send(status_event(&task, told));
        }
    }
    if is_over(&task.state) && !told {
        let _ = live.send(status_event(&task, true));
    }
    Ok(())
}

fn is_over(state: &str) -> bool {
    matches!(state, "completed" | "canceled" | "failed" | "rejected")
}

/// No va a cambiar sola: terminó, o espera algo de quien la pidió.
fn is_paused(state: &str) -> bool {
    is_over(state) || matches!(state, "input-required" | "auth-required")
}

/// Los datos de un pedido, si los trajo.
fn given(params: &Value) -> Option<&Value> {
    Some(params).filter(|params| !params.is_null())
}

fn id_of(params: &Value) -> String {
    params["id"].as_str().unwrap_or_default().to_owned()
}

fn task_id(params: &Value) -> Reply<String> {
    let params = TASK_ID.parse(given(params))?;
    Ok(id_of(&params))
}

/// Una tarea de quien pregunta. La de otro no existe, tampoco para un administrador.
async fn own(app: &App, id: &str, user: &AuthUser) -> Reply<Task> {
    let task = store::by_id(&app.db, &user.id, id).await?;
    task.ok_or_else(|| Failure::new(TASK_NOT_FOUND, format!("Task {id} was not found.")))
}

async fn cancel(app: &App, params: &Value, caller: &Caller) -> Reply {
    let task = own(app, &task_id(params)?, &caller.user).await?;
    let message = message("Task canceled by the caller.");
    let changes = Changes {
        state: Some("canceled"),
        status_message: Some(&message),
        ..Changes::default()
    };
    let canceled = store::update(&app.db, &task.id, changes).await?;
    let task = own(app, &task.id, &caller.user).await?;
    if !canceled {
        let message = format!(
            "Task {} is already {} and cannot be canceled.",
            task.id, task.state
        );
        return Err(Failure::new(NOT_CANCELABLE, message));
    }
    audit(app, "a2a.task.cancel", caller, &task, false).await;
    let shown = show(&task);
    tokio::spawn(push(app.clone(), task));
    Ok(shown)
}

/// Registra a dónde avisar. La dirección la elige quien hace el encargo: nunca puede ser de la red interna.
async fn notify_to(app: &App, task_id: &str, to: &Push) -> Reply<String> {
    let url = app.outbound.check(&to.url, true)?;
    if !app.outbound.is_public(&url).await {
        let message = "The push notification URL must resolve to a public address.";
        return Err(Failure::new(INVALID_PARAMS, message));
    }
    let id = to.id.clone().filter(|id| !id.is_empty());
    let id = id.unwrap_or_else(new_id);
    let token = to.token.as_deref().filter(|t| !t.is_empty());
    let token = token.map(|t| app.encryptor.encrypt(t)).transpose()?;
    if !store::set_push(&app.db, task_id, &id, &to.url, token.as_deref()).await? {
        let message = "That push notification config id is already in use.";
        return Err(Failure::new(INVALID_PARAMS, message));
    }
    Ok(id)
}

// ─── Hacer el encargo ────────────────────────────────────────────────────────────────────────────

struct Job {
    task: Task,
    skill: Skill,
    text: String,
    caller: Caller,
}

/// Anota el encargo, y dice si quien lo hizo espera el resultado.
async fn accept(app: &App, params: &Value, caller: &Caller) -> Reply<(Job, bool)> {
    let params: Send = SEND.parse_as(given(params))?;
    let skill = skill(app, &params, &caller.user).await?;
    let id = new_id();
    let input = json!({
        "role": "user", "parts": params.message.parts, "messageId": id, "kind": "message",
    });
    let context = params.message.context_id.filter(|id| !id.is_empty());
    let context = context.unwrap_or_else(new_id);
    let new = NewTask {
        context_id: &context,
        skill_id: &skill.id(),
        skill_kind: skill.kind(),
        actor: (&caller.user.id, &caller.user.email),
        input_message: &input,
    };
    let task = store::create(&app.db, new).await?;
    if let Some(push) = &params.configuration.push_notification_config {
        if let Err(failure) = notify_to(app, &task.id, push).await {
            // Sin a dónde avisar no se hace: que no quede como si estuviera por empezar.
            let changes = Changes {
                state: Some("rejected"),
                error: Some(&failure.message),
                ..Changes::default()
            };
            store::update(&app.db, &task.id, changes).await?;
            return Err(failure);
        }
    }
    audit(app, "a2a.task.create", caller, &task, false).await;
    let job = Job {
        text: text_of(&params.message.parts),
        caller: caller.clone(),
        task,
        skill,
    };
    Ok((job, params.configuration.blocking != Some(false)))
}

/// Lo que se puede leer de un mensaje.
fn text_of(parts: &[Value]) -> String {
    let texts = parts.iter().map(|part| match part["kind"].as_str() {
        Some("text") => part["text"].as_str().unwrap_or_default().to_owned(),
        Some("data") if part["data"].is_null() => String::new(),
        Some("data") => js::stringify(&part["data"]),
        _ => String::new(),
    });
    let texts: Vec<_> = texts.filter(|t| !t.is_empty()).collect();
    texts.join("\n").trim().to_owned()
}

/// Devuelve la tarea como quedó. Si la cancelaron mientras corría, queda cancelada.
async fn run(app: App, job: Job, live: Option<&Live>) -> Result<Task> {
    let tell = |event| {
        if let Some(live) = live {
            let _ = live.send(event);
        }
    };
    let db = &app.db;
    let (id, user) = (&job.task.id, &job.caller.user);
    let working = Changes {
        state: Some("working"),
        ..Changes::default()
    };
    let wanted = store::update(db, id, working).await?;
    let current = || async {
        let task = store::by_id(db, &user.id, id).await?;
        task.context("the task is gone")
    };
    let task = current().await?;
    // La cancelaron antes de empezar.
    if !wanted {
        tell(status_event(&task, true));
        return Ok(task);
    }
    tell(status_event(&task, false));

    let mut conversation = None;
    let done = answer(&app, &job, &mut conversation).await;
    let (state, text) = match &done {
        Ok(text) => ("completed", text.clone()),
        Err(error) => ("failed", describe(error).chars().take(2000).collect()),
    };
    let message = message(&text);
    let artifact = json!({
        "artifactId": new_id(), "name": "result", "parts": [{ "kind": "text", "text": text }],
    });
    let artifacts = done.is_ok().then_some(std::slice::from_ref(&artifact));
    let changes = Changes {
        state: Some(state),
        status_message: Some(&message),
        artifacts,
        error: done.is_err().then_some(text.as_str()),
        conversation_id: conversation.as_deref(),
    };
    let finished = store::update(db, id, changes).await?;
    let task = current().await?;
    if finished {
        if artifacts.is_some() {
            tell(json!({
                "taskId": task.id, "contextId": task.context_id, "kind": "artifact-update",
                "artifact": artifact, "lastChunk": true,
            }));
        }
        let (action, failed) = match done {
            Ok(_) => ("a2a.task.complete", false),
            Err(error) => {
                tracing::warn!(task = id, error = %format!("{error:#}"), "a2a task failed");
                ("a2a.task.fail", true)
            }
        };
        audit(&app, action, &job.caller, &task, failed).await;
        tokio::spawn(push(app.clone(), task.clone()));
    }
    tell(status_event(&task, true));
    Ok(task)
}

async fn answer(app: &App, job: &Job, opened: &mut Option<String>) -> Result<String> {
    let mut new = NewConversation::default();
    match &job.skill {
        Skill::Agent(agent) => {
            new.agent_id = Some(agent.id.clone());
            if !agent.provider_id.is_empty() && !agent.model.is_empty() {
                new.provider_id = agent.provider_id.clone();
                new.model = agent.model.clone();
            }
        }
        Skill::Endpoint(endpoint) => new.vserver_slug = endpoint.slug.clone(),
    }
    if new.model.is_empty() {
        let default = default_model(app).await?;
        (new.provider_id, new.model) =
            default.context("No LLM provider/model is configured to run this A2A task.")?;
    }
    let stamp = now()[..16].replace('T', " ");
    new.title = format!("🤝 A2A · {} · {stamp}", job.skill.name());
    let user = &job.caller.user;
    let conversation = conversations::create(&app.db, &user.id, new).await?;
    let turn = Turn {
        conversation_id: opened.insert(conversation.id),
        content: &job.text,
        attachments: &[],
        automated: false,
        task: Some(&job.task.id),
    };
    Ok(turn::send(app, user, turn, &|_| {}).await?.content)
}

/// El del primer proveedor que esté habilitado.
async fn default_model(app: &App) -> Result<Option<(String, String)>> {
    let providers = providers::list(&app.db).await?;
    let Some(provider) = providers.into_iter().find(|p| p.enabled) else {
        return Ok(None);
    };
    let mut models = [provider.default_model].into_iter().chain(provider.models);
    let model = models.find(|m| !m.is_empty());
    Ok(model.map(|model| (provider.id, model)))
}

// ─── Lo que se cuenta ────────────────────────────────────────────────────────────────────────────

fn message(text: &str) -> Value {
    json!({
        "role": "agent", "parts": [{ "kind": "text", "text": text }],
        "messageId": new_id(), "kind": "message",
    })
}

fn status(task: &Task) -> Value {
    let mut status = Map::new();
    status.insert("state".into(), task.state.clone().into());
    status.insert("timestamp".into(), task.updated_at.clone().into());
    if let Some(message) = &task.status_message {
        status.insert("message".into(), message.clone());
    }
    status.into()
}

fn show(task: &Task) -> Value {
    json!({
        "id": task.id, "contextId": task.context_id, "status": status(task),
        "artifacts": task.artifacts, "history": task.history, "kind": "task",
    })
}

fn status_event(task: &Task, last: bool) -> Value {
    json!({
        "taskId": task.id, "contextId": task.context_id, "kind": "status-update",
        "status": status(task), "final": last,
    })
}

/// La clave del destino no se devuelve.
fn target(task_id: &str, id: &str, url: &str) -> Value {
    json!({ "taskId": task_id, "pushNotificationConfig": { "id": id, "url": url } })
}

/// Avisa cómo terminó. Quien lo reciba puede estar caído o ser hostil: no demora ni hace fallar nada.
async fn push(app: App, task: Task) {
    // El camino suele llevar un secreto, y el error de `reqwest` trae la dirección entera.
    let failed = |url: &str, error: &str| {
        let host = url::Url::parse(url).map(|u| u.origin().ascii_serialization());
        let host = host.unwrap_or_default();
        tracing::warn!(task = task.id, host, error, "a2a push notification failed");
    };
    let targets = match store::pushes(&app.db, &task.id).await {
        Ok(targets) => targets,
        Err(error) => return failed("", &format!("{error:#}")),
    };
    let route = Route {
        strict: true,
        ..Route::default()
    };
    let body = show(&task);
    for to in targets {
        let send = async {
            let mut request = app.outbound.post(&to.url, &route)?;
            if let Some(token) = &to.token {
                request = request.bearer_auth(app.encryptor.decrypt(token)?);
            }
            let request = request.json(&body).timeout(Duration::from_secs(10));
            let answer = request.send().await.map_err(reqwest::Error::without_url)?;
            answer
                .error_for_status()
                .map_err(reqwest::Error::without_url)?;
            anyhow::Ok(())
        };
        if let Err(error) = send.await {
            failed(&to.url, &format!("{error:#}"));
        }
    }
}

async fn audit(app: &App, action: &str, caller: &Caller, task: &Task, failed: bool) {
    let mut details = json!({
        "taskId": task.id, "contextId": task.context_id, "skillKind": task.skill_kind,
        "conversationId": task.conversation_id,
    });
    if let Some(error) = &task.error {
        details["error"] = error.clone().into();
    }
    app.audit
        .record(Event {
            category: "a2a",
            action: action.into(),
            actor: Some(&caller.user),
            resource_type: Some(format!("a2a_{}", task.skill_kind)),
            resource_id: Some(task.skill_id.clone()),
            failed,
            details,
            ip: caller.ip.clone(),
        })
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_can_be_read_is_sent_to_the_model() {
        let parts = json!([
            { "kind": "text", "text": " hola " }, { "kind": "file", "file": { "bytes": "x" } },
            { "kind": "data", "data": { "n": 1.0 } }, { "kind": "data" }, { "kind": "text" }, { "kind": "nuevo" },
        ]);
        assert_eq!(text_of(parts.as_array().unwrap()), "hola \n{\"n\":1}");
    }
}
