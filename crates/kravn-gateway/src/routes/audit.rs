//! Lectura y verificación de la auditoría. Espejo de `routes/audit.routes.ts`. No hay forma de escribirla ni
//! borrarla desde la API.

use crate::audit::Verification;
use crate::auth::guard::Session;
use crate::db::audit::{count, facets, search, Filter};
use crate::db::timestamp;
use crate::http::{body::Payload, error::ApiError, query::Query, Json};
use crate::services::App;
use axum::extract::State;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/audit", get(list))
        .route("/api/audit/facets", get(values))
        .route("/api/audit/verify", post(verify))
}

fn invalid(message: &str) -> ApiError {
    ApiError::bad_request("invalid_filter", message)
}

/// Un día (`2026-01-31`) o una hora completa, en UTC. `end` lleva un día hasta el comienzo del siguiente,
/// para que "hasta hoy" incluya a hoy.
fn bound(text: Option<&str>, end: bool) -> Result<Option<String>, ApiError> {
    let Some(text) = text else { return Ok(None) };
    let day = format_description!("[year]-[month]-[day]");
    let local = format_description!("[year]-[month]-[day]T[hour]:[minute][optional [:[second]]]");
    let at = if let Ok(date) = Date::parse(text, day) {
        let extra = if end { Duration::DAY } else { Duration::ZERO };
        date.midnight().assume_utc().checked_add(extra)
    } else if let Ok(at) = OffsetDateTime::parse(text, &Rfc3339) {
        Some(at)
    } else {
        PrimitiveDateTime::parse(text, local)
            .ok()
            .map(PrimitiveDateTime::assume_utc)
    };
    at.map(|at| Some(timestamp(at)))
        .ok_or_else(|| invalid("invalid date"))
}

fn one_of(value: Option<&str>, allowed: [&str; 2]) -> Result<Option<String>, ApiError> {
    match value {
        Some(value) if !allowed.contains(&value) => Err(invalid("invalid filter value")),
        other => Ok(other.map(str::to_owned)),
    }
}

async fn list(
    State(app): State<App>,
    session: Session,
    query: Query,
) -> Result<Json<Value>, ApiError> {
    session.require("audit.read")?;
    let text = |name: &str, max: usize| {
        let value = query.text(name)?;
        Some(value.chars().take(max).collect::<String>())
    };
    let actor_mode = one_of(query.text("actorMode"), ["user", "system"])?;
    let filter = Filter {
        category: text("category", 32),
        action: text("action", 191),
        actor: text("actor", 255),
        has_actor: actor_mode.map(|mode| mode == "user"),
        resource_type: text("resourceType", 64),
        resource: text("resource", 191),
        outcome: one_of(query.text("outcome"), ["success", "failure"])?,
        from: bound(query.text("from"), false)?,
        to: bound(query.text("to"), true)?,
    };
    let limit = query.number("limit", 100, 1, 500);
    let offset = query.number("offset", 0, 0, i64::MAX as u64);
    let events = search(&app.db, &filter, limit as u32, offset).await?;
    let total = count(&app.db, &filter).await?;
    Ok(Json(
        json!({ "events": events, "total": total, "limit": limit, "offset": offset }),
    ))
}

async fn values(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("audit.read")?;
    let (categories, resource_types) = facets(&app.db).await?;
    Ok(Json(
        json!({ "categories": categories, "resourceTypes": resource_types }),
    ))
}

async fn verify(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<Json<Verification>, ApiError> {
    session.require("audit.read")?;
    let limit = body.value.as_ref().and_then(|v| v["limit"].as_f64());
    let limit = limit.map_or(1000, |n| n as u32).clamp(1, 1000);
    Ok(Json(app.audit.verify(limit).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_covers_until_the_start_of_the_next() {
        let get = |text, end| bound(Some(text), end).unwrap().unwrap();
        assert_eq!(get("2026-01-31", false), "2026-01-31T00:00:00.000Z");
        assert_eq!(get("2026-01-31", true), "2026-02-01T00:00:00.000Z");
        assert_eq!(
            get("2026-01-31T10:00:00-03:00", true),
            "2026-01-31T13:00:00.000Z"
        );
        assert_eq!(bound(None, true).unwrap(), None);
        assert_eq!(get("2026-01-31T10:00", false), "2026-01-31T10:00:00.000Z");
        for bad in ["ayer", "2026-13-01", "2026-02-30"] {
            assert!(bound(Some(bad), true).is_err(), "{bad}");
        }
    }
}
