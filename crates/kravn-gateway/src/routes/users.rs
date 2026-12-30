//! Cuentas. Espejo de `routes/users.routes.ts`.
//!
//! Los cambios que pueden dejar a Kravn sin administradores se hacen de a uno, para que dos a la vez no se
//! salteen el control.

use crate::auth::guard::Session;
use crate::contracts::permissions::PLATFORM_ADMIN_TEAM_ID;
use crate::contracts::users::{CreateUser, UpdateUser, CREATE_USER, UPDATE_USER};
use crate::crypto::hash_password;
use crate::db::users::{self, Changes, NewUser};
use crate::db::{is_duplicate, teams};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/users", get(list).post(create))
        .route("/api/users/{id}", patch(update).delete(remove))
}

fn email_taken() -> ApiError {
    ApiError::conflict("email_taken", "That email is already registered.")
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("users.read")?;
    Ok(Json(json!({ "users": users::list(&app.db).await? })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("users.write")?;
    let request: CreateUser = body.parse(&CREATE_USER)?;
    if users::by_email(&app.db, &request.email).await?.is_some() {
        return Err(email_taken());
    }
    let new = NewUser {
        email: &request.email,
        name: &request.name,
        role: &request.role,
        password_hash: &hash_password(&request.password).await?,
    };
    let user = match users::create(&app.db, new).await {
        Err(e) if is_duplicate(&e) => return Err(email_taken()),
        other => other?,
    };
    if user.role == "admin" {
        teams::ensure_admin_membership(&app.db, &user.id).await?;
    }
    Ok((StatusCode::CREATED, Json(json!({ "user": user }))))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("users.write")?;
    let request: UpdateUser = body.parse(&UPDATE_USER)?;
    let db = &app.db;
    let _turn = app.admin_changes.lock().await;
    let not_found = || ApiError::not_found("User not found.");
    let target = users::by_id(db, &id).await?.ok_or_else(not_found)?;

    let was_admin = target.role == "admin";
    let demoted = was_admin && request.role.as_ref().is_some_and(|r| r != "admin");
    let disabled = request.disabled == Some(true);
    if (demoted || (was_admin && disabled)) && !users::another_admin_can_enter(db, &id).await? {
        return Err(ApiError::bad_request(
            "last_admin",
            "Cannot remove or disable the last admin. Promote or enable another admin first.",
        ));
    }
    if disabled && id == session.user.id {
        return Err(ApiError::bad_request(
            "self_disable",
            "You cannot disable your own account.",
        ));
    }
    if let Some(email) = &request.email {
        if users::by_email(db, email)
            .await?
            .is_some_and(|u| u.id != id)
        {
            return Err(email_taken());
        }
    }
    let password_hash = match &request.password {
        Some(password) => Some(hash_password(password).await?),
        None => None,
    };
    let promoted = request.role.as_deref() == Some("admin");
    let changes = Changes {
        name: request.name,
        email: request.email,
        role: request.role,
        disabled: request.disabled,
        password_hash,
    };
    let new_password = changes.password_hash.is_some();
    // Antes que el rol: si esto falla, no cambió nada y se puede repetir.
    if demoted {
        teams::remove_member(db, PLATFORM_ADMIN_TEAM_ID, &id).await?;
    }
    match users::update(db, &id, changes).await {
        Err(e) if is_duplicate(&e) => return Err(email_taken()),
        other => other?,
    }
    if promoted {
        teams::ensure_admin_membership(db, &id).await?;
    }
    // Una contraseña nueva echa a quien haya entrado con la anterior. Menos a quien la está cambiando.
    if new_password {
        let own = (id == session.user.id).then_some(session.jti.as_str());
        app.auth.sign_out_everywhere(&id, own).await?;
    }
    let user = users::by_id(db, &id).await?.ok_or_else(not_found)?;
    Ok(Json(json!({ "user": user })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.require("users.write")?;
    if session.user.id == id {
        return Err(ApiError::bad_request(
            "self_delete",
            "You cannot delete your own account.",
        ));
    }
    let _turn = app.admin_changes.lock().await;
    if let Some(target) = users::by_id(&app.db, &id).await? {
        if target.role == "admin" && !users::another_admin_can_enter(&app.db, &id).await? {
            return Err(ApiError::bad_request(
                "last_admin",
                "Cannot delete the last admin. Grant admin to another account first.",
            ));
        }
        users::delete(&app.db, &id).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
