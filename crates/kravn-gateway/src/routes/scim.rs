//! SCIM 2.0: el directorio de la empresa (Entra, Okta) crea, cambia y da de baja las cuentas. Espejo de
//! `routes/scim.routes.ts`.
//!
//! No crea administradores ni les cambia el correo o el estado: quien tenga el token del directorio no puede
//! dejarlos afuera ni quedarse con una de esas cuentas.

use crate::auth::guard::{bearer, Session};
use crate::contracts::permissions::ROLES;
use crate::crypto::{hash_password, new_id};
use crate::db::is_duplicate;
use crate::db::users::{self, Changes, NewUser, User};
use crate::http::{base_url::BaseUrl, body::Payload, error::ApiError, query::Query, Json};
use crate::scim::Scim;
use crate::services::App;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::{header, request::Parts, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::Router;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const LIST_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/scim/v2/ServiceProviderConfig", get(provider_config))
        .route("/scim/v2/ResourceTypes", get(resource_types))
        .route("/scim/v2/Schemas", get(schemas))
        .route("/scim/v2/Users", get(list).post(create))
        .route(
            "/scim/v2/Users/{id}",
            get(one).put(replace).patch(change).delete(deactivate),
        )
        .route("/api/scim/config", get(status).put(configure))
        .route("/api/scim/token", delete(clear_token).post(rotate_token))
}

/// Una respuesta en el formato de SCIM.
struct Answer(StatusCode, Value);

impl IntoResponse for Answer {
    fn into_response(self) -> Response {
        let kind = [(header::CONTENT_TYPE, "application/scim+json; charset=utf-8")];
        (self.0, kind, self.1.to_string()).into_response()
    }
}

#[derive(Debug)]
struct Refused {
    status: StatusCode,
    detail: &'static str,
    kind: Option<&'static str>,
}

impl Refused {
    fn new(status: StatusCode, detail: &'static str, kind: Option<&'static str>) -> Self {
        Self {
            status,
            detail,
            kind,
        }
    }
    fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "User not found.", None)
    }
    fn taken() -> Self {
        let detail = "A user with this userName already exists.";
        Self::new(StatusCode::CONFLICT, detail, Some("uniqueness"))
    }
    fn no_email() -> Self {
        let detail = "userName (email) is required.";
        Self::new(StatusCode::BAD_REQUEST, detail, Some("invalidValue"))
    }
}

impl From<anyhow::Error> for Refused {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!(error = %format!("{error:#}"), "unhandled error");
        let status = StatusCode::INTERNAL_SERVER_ERROR;
        Self::new(status, "Internal server error.", None)
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let mut body = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
            "status": self.status.as_u16().to_string(),
            "detail": self.detail,
        });
        if let Some(kind) = self.kind {
            body["scimType"] = kind.into();
        }
        let mut res = Answer(self.status, body).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            let scheme = header::HeaderValue::from_static("Bearer");
            res.headers_mut().insert(header::WWW_AUTHENTICATE, scheme);
        }
        res
    }
}

/// Un pedido del directorio, con su token.
struct Directory {
    scim: Scim,
    base: String,
}

impl FromRequestParts<App> for Directory {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Refused> {
        let token = bearer(&parts.headers).unwrap_or_default().to_owned();
        let scim = Scim::load(&app.db).await?;
        if !scim.accepts(&token) {
            let detail = "Missing or invalid SCIM bearer token.";
            return Err(Refused::new(StatusCode::UNAUTHORIZED, detail, None));
        }
        let Ok(BaseUrl(base)) = BaseUrl::from_request_parts(parts, app).await;
        Ok(Self { scim, base })
    }
}

impl Directory {
    fn user(&self, user: &User) -> Value {
        let mut words = user.name.split_whitespace();
        let given = words.next().unwrap_or_default();
        let family = words.collect::<Vec<_>>().join(" ");
        let shown = if user.name.is_empty() {
            &user.email
        } else {
            &user.name
        };
        json!({
            "schemas": [USER_SCHEMA],
            "id": user.id,
            "userName": user.email,
            "name": { "formatted": user.name, "givenName": given, "familyName": family },
            "displayName": shown,
            "active": !user.disabled,
            "emails": [{ "value": user.email, "primary": true, "type": "work" }],
            "meta": {
                "resourceType": "User",
                "location": format!("{}/scim/v2/Users/{}", self.base, user.id),
            },
        })
    }
}

async fn provider_config(directory: Directory) -> Answer {
    let body = json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
        "documentationUri": directory.base,
        "patch": { "supported": true },
        "bulk": { "supported": false, "maxOperations": 0, "maxPayloadSize": 0 },
        "filter": { "supported": true, "maxResults": 200 },
        "changePassword": { "supported": false },
        "sort": { "supported": false },
        "etag": { "supported": false },
        "authenticationSchemes": [{
            "type": "oauthbearertoken",
            "name": "OAuth Bearer Token",
            "description": "Bearer token authentication.",
        }],
    });
    Answer(StatusCode::OK, body)
}

async fn resource_types(directory: Directory) -> Answer {
    let location = format!("{}/scim/v2/ResourceTypes/User", directory.base);
    let body = json!({
        "schemas": [LIST_SCHEMA],
        "totalResults": 1,
        "Resources": [{
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"],
            "id": "User",
            "name": "User",
            "endpoint": "/Users",
            "schema": USER_SCHEMA,
            "meta": { "resourceType": "ResourceType", "location": location },
        }],
    });
    Answer(StatusCode::OK, body)
}

async fn schemas(_: Directory) -> Answer {
    let body = json!({
        "schemas": [LIST_SCHEMA],
        "totalResults": 1,
        "Resources": [{ "id": USER_SCHEMA, "name": "User" }],
    });
    Answer(StatusCode::OK, body)
}

/// El único filtro que se entiende, y el que usan los directorios para saber si alguien ya tiene cuenta.
static BY_USER_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^(?i)\s*userName\s+eq\s+"([^"]*)"\s*$"#).unwrap());

async fn list(
    State(app): State<App>,
    directory: Directory,
    query: Query,
) -> Result<Answer, Refused> {
    let found = match query.text("filter") {
        None => users::list(&app.db).await?,
        // Contestar con todos a un filtro desconocido haría que el directorio confunda a una persona con otra.
        Some(filter) => match BY_USER_NAME.captures(filter) {
            Some(name) => users::by_email(&app.db, &name[1])
                .await?
                .into_iter()
                .collect(),
            None => {
                let detail = "Only the filter `userName eq \"…\"` is supported.";
                let kind = Some("invalidFilter");
                return Err(Refused::new(StatusCode::BAD_REQUEST, detail, kind));
            }
        },
    };
    let start = query.number("startIndex", 1, 1, u32::MAX.into()) as usize;
    let count = query.number("count", 200, 0, 200) as usize;
    let page: Vec<Value> = found
        .iter()
        .skip(start - 1)
        .take(count)
        .map(|user| directory.user(user))
        .collect();
    let body = json!({
        "schemas": [LIST_SCHEMA],
        "totalResults": found.len(),
        "startIndex": start,
        "itemsPerPage": page.len(),
        "Resources": page,
    });
    Ok(Answer(StatusCode::OK, body))
}

async fn find(app: &App, id: &str) -> Result<User, Refused> {
    let user = users::by_id(&app.db, id).await?;
    user.ok_or_else(Refused::not_found)
}

async fn one(
    State(app): State<App>,
    directory: Directory,
    Path(id): Path<String>,
) -> Result<Answer, Refused> {
    let user = find(&app, &id).await?;
    Ok(Answer(StatusCode::OK, directory.user(&user)))
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn name_from(body: &Value) -> String {
    let shown = text(&body["displayName"]);
    if !shown.is_empty() {
        return shown;
    }
    let name = &body["name"];
    let parts = [text(&name["givenName"]), text(&name["familyName"])];
    let full = parts.join(" ").trim().to_owned();
    if full.is_empty() {
        text(&name["formatted"])
    } else {
        full
    }
}

/// El correo: `userName`, y si no lo es, el principal de la lista.
fn email_from(body: &Value) -> String {
    let user_name = text(&body["userName"]);
    if user_name.contains('@') {
        return user_name.to_lowercase();
    }
    let emails = body["emails"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let primary = emails.iter().find(|e| e["primary"] == true);
    let email = primary.or(emails.first()).map(|e| text(&e["value"]));
    let email = email.filter(|e| !e.is_empty()).unwrap_or(user_name);
    email.to_lowercase()
}

/// Entra manda los valores de verdad como texto.
fn is_true(value: &Value) -> bool {
    *value == true || matches!(value.as_str(), Some("True" | "true"))
}

async fn create(
    State(app): State<App>,
    directory: Directory,
    body: Payload,
) -> Result<Answer, Refused> {
    let body = body.value.unwrap_or_default();
    let email = email_from(&body);
    if !email.contains('@') {
        return Err(Refused::no_email());
    }
    if users::by_email(&app.db, &email).await?.is_some() {
        return Err(Refused::taken());
    }
    let new = NewUser {
        email: &email,
        name: &name_from(&body),
        role: directory.scim.role(),
        // Entran por SSO: esta contraseña no la conoce nadie.
        password_hash: &hash_password(&(new_id() + &new_id())).await?,
    };
    let mut user = match users::create(&app.db, new).await {
        Err(e) if is_duplicate(&e) => return Err(Refused::taken()),
        other => other?,
    };
    if body.get("active").is_some_and(|active| !is_true(active)) {
        let changes = Changes {
            disabled: Some(true),
            ..Changes::default()
        };
        users::update(&app.db, &user.id, changes).await?;
        user.disabled = true;
    }
    Ok(Answer(StatusCode::CREATED, directory.user(&user)))
}

#[derive(Debug, Default, PartialEq)]
struct Wanted {
    email: Option<String>,
    name: Option<String>,
    active: Option<bool>,
}

/// Aplica lo que pide el directorio, menos el correo y el estado de un administrador: con el correo de una
/// de esas cuentas se entra por SSO como administrador.
async fn apply(app: &App, id: &str, wanted: Wanted) -> Result<User, Refused> {
    let _turn = app.admin_changes.lock().await;
    let user = find(app, id).await?;
    let is_admin = user.role == "admin";
    let email = wanted
        .email
        .filter(|email| !is_admin && *email != user.email);
    if let Some(email) = &email {
        if !email.contains('@') {
            return Err(Refused::no_email());
        }
        if users::by_email(&app.db, email).await?.is_some() {
            return Err(Refused::taken());
        }
    }
    let changes = Changes {
        name: wanted.name,
        email,
        disabled: wanted.active.filter(|_| !is_admin).map(|active| !active),
        ..Changes::default()
    };
    match users::update(&app.db, id, changes).await {
        Err(e) if is_duplicate(&e) => Err(Refused::taken()),
        Err(e) => Err(e.into()),
        Ok(()) => find(app, id).await,
    }
}

async fn replace(
    State(app): State<App>,
    directory: Directory,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Answer, Refused> {
    let body = body.value.unwrap_or_default();
    let wanted = Wanted {
        email: Some(email_from(&body)).filter(|e| !e.is_empty()),
        name: Some(name_from(&body)).filter(|n| !n.is_empty()),
        active: body.get("active").map(is_true),
    };
    let user = apply(&app, &id, wanted).await?;
    Ok(Answer(StatusCode::OK, directory.user(&user)))
}

fn operations(body: &Value) -> Wanted {
    let mut wanted = Wanted::default();
    let list = body.get("Operations").or_else(|| body.get("operations"));
    let list = list.and_then(Value::as_array).map(Vec::as_slice);
    let email = |value: &Value| Some(text(value).to_lowercase()).filter(|e| !e.is_empty());
    for operation in list.unwrap_or(&[]) {
        let value = &operation["value"];
        let path = text(&operation["path"]).to_lowercase();
        match path.as_str() {
            "active" => wanted.active = Some(is_true(value)),
            "displayname" | "name.formatted" => wanted.name = Some(text(value)),
            "username" | "emails[type eq \"work\"].value" => wanted.email = email(value),
            // Sin ruta, el valor es un objeto con los atributos.
            "" => {
                if let Some(active) = value.get("active") {
                    wanted.active = Some(is_true(active));
                }
                if value["displayName"].is_string() {
                    wanted.name = Some(text(&value["displayName"]));
                }
                if value["userName"].is_string() {
                    wanted.email = email(&value["userName"]);
                }
            }
            _ => {}
        }
    }
    wanted
}

async fn change(
    State(app): State<App>,
    directory: Directory,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Answer, Refused> {
    let wanted = operations(&body.value.unwrap_or_default());
    let user = apply(&app, &id, wanted).await?;
    Ok(Answer(StatusCode::OK, directory.user(&user)))
}

/// Dar de baja apaga la cuenta sin borrarla, para no perder su historia.
async fn deactivate(
    State(app): State<App>,
    _: Directory,
    Path(id): Path<String>,
) -> Result<StatusCode, Refused> {
    let wanted = Wanted {
        active: Some(false),
        ..Wanted::default()
    };
    apply(&app, &id, wanted).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn status(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("users.write")?;
    Ok(Json(Scim::load(&app.db).await?.status()))
}

async fn configure(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("users.write")?;
    let body = body.value.unwrap_or_default();
    let mut scim = Scim::load(&app.db).await?;
    if let Some(enabled) = body["enabled"].as_bool() {
        scim.enabled = enabled;
    }
    if let Some(role) = body.get("defaultRole") {
        let role = ROLES.iter().find(|r| role == *r);
        scim.set_role(
            role.ok_or_else(|| ApiError::bad_request("bad_role", "Invalid default role."))?,
        );
    }
    scim.save(&app.db).await?;
    Ok(Json(scim.status()))
}

async fn rotate_token(
    State(app): State<App>,
    session: Session,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("users.write")?;
    let mut scim = Scim::load(&app.db).await?;
    let token = scim.rotate_token();
    scim.save(&app.db).await?;
    let note = "Copy this now — it will not be shown again.";
    Ok((
        StatusCode::CREATED,
        Json(json!({ "token": token, "note": note })),
    ))
}

async fn clear_token(State(app): State<App>, session: Session) -> Result<StatusCode, ApiError> {
    session.require("users.write")?;
    let mut scim = Scim::load(&app.db).await?;
    scim.clear_token();
    scim.save(&app.db).await?;
    Ok(StatusCode::NO_CONTENT)
}
