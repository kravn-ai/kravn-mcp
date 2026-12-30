//! Los avisos de otros sistemas que disparan una automatización. Espejo de `routes/hooks.routes.ts`.
//!
//! Es pública. Lo que hace de sesión es la dirección, que no se puede adivinar, y si se quiere una clave o una firma.
//! La corrida se hace como el dueño de la automatización: un aviso puede empezar un trabajo, no ampliar lo que alcanza.

use crate::automations::{rules, runner};
use crate::crypto::{hex, same_secret};
use crate::db::automations::{self, Automation, NewDelivery};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::otel;
use crate::plugins::js;
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

/// No hay una sola forma de mandarlos: se aceptan las de los sistemas más comunes.
const SIGNATURES: [&str; 4] = [
    "x-hub-signature-256",
    "x-hub-signature",
    "x-signature-256",
    "x-kravn-signature",
];
const SECRETS: [&str; 3] = ["x-kravn-secret", "x-webhook-secret", "x-hook-secret"];
const DELIVERY_IDS: [&str; 6] = [
    "x-github-delivery",
    "x-atlassian-webhook-identifier",
    "x-gitlab-event-uuid",
    "x-idempotency-key",
    "x-request-id",
    "x-delivery-id",
];
/// Con identificador, un repetido es un repetido. Sin él se compara el cuerpo, y dos avisos distintos pueden traer el
/// mismo: solo se frena un reintento inmediato.
const SAME_ID: Duration = Duration::from_secs(3_600);
const SAME_BODY: Duration = Duration::from_secs(60);
/// En caracteres.
const MAX_KEPT: usize = 64 * 1024;

pub fn routes() -> Router<App> {
    Router::new().route("/api/hooks/{token}", post(receive))
}

fn first<'a>(headers: &'a HeaderMap, names: &[&str]) -> Option<&'a str> {
    let values = names.iter().filter_map(|n| headers.get(*n)?.to_str().ok());
    values.map(str::trim).find(|v| !v.is_empty())
}

/// La firma se calcula sobre los bytes que llegaron. Puede venir como `sha256=<hex>` o sola.
fn is_signed(raw: &[u8], secret: &str, given: &str) -> bool {
    let given = given.split_once('=').map_or(given, |(_, hex)| hex.trim());
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("acepta cualquier largo");
    mac.update(raw);
    let expected = hex(&mac.finalize().into_bytes());
    same_secret(&expected, &given.to_lowercase())
}

fn check(app: &App, to: &Automation, headers: &HeaderMap, raw: &[u8]) -> Result<(), ApiError> {
    let refuse = |message: &str| Err(ApiError::unauthorized("unauthorized", message));
    if to.config.event_auth == "none" {
        return Ok(());
    }
    let secret = app.encryptor.decrypt(&to.config.event_secret)?;
    if secret.is_empty() {
        return refuse("This automation requires a secret that is not configured.");
    }
    if to.config.event_auth == "hmac" {
        let given = first(headers, &SIGNATURES);
        if raw.is_empty() || !given.is_some_and(|given| is_signed(raw, &secret, given)) {
            return refuse("Invalid signature.");
        }
    } else if !first(headers, &SECRETS).is_some_and(|given| same_secret(&secret, given)) {
        return refuse("Invalid secret.");
    }
    Ok(())
}

/// Contesta enseguida, y el agente sigue por su cuenta: quien avisa corta a los pocos segundos. Lo que se descarta a
/// propósito es un 200: con un error lo mandarían de nuevo.
async fn receive(
    State(app): State<App>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Payload,
) -> Result<Response, ApiError> {
    let found = automations::by_event_token(&app.db, &token).await?;
    let Some(to) = found.filter(|a| a.config.kind == "event") else {
        return Err(ApiError::not_found("No automation is listening here."));
    };
    check(&app, &to, &headers, &body.raw)?;

    let (what, window) = match first(&headers, &DELIVERY_IDS) {
        Some(id) => (format!("id:{id}"), SAME_ID),
        None => {
            let raw = String::from_utf8_lossy(&body.raw);
            (format!("body:{raw}"), SAME_BODY)
        }
    };
    let key = format!("hookdup:{}:{}", to.id, hex(&Sha256::digest(what)));
    if app.shared.increment(&key, window).await.count != 1 {
        return Ok(dropped("duplicate"));
    }

    let payload = body.value.unwrap_or_else(|| json!({}));
    if !to.config.enabled {
        keep(&app, &to, &payload, "disabled", None).await;
        return Ok(dropped("disabled"));
    }
    if let Err(condition) = rules::matches(&to.config.event_filter, &payload) {
        keep(&app, &to, &payload, "filtered", Some(&condition)).await;
        let answer = json!({ "accepted": false, "reason": "filtered", "condition": condition });
        return Ok(Json(answer).into_response());
    }
    // El tope frena a un agente que le escribe al sistema que lo avisa, y se llama a sí mismo sin parar. Se cuenta al
    // final: solo gastan los avisos que hacen correr algo.
    let max = to.config.max_runs_per_hour;
    if max > 0 {
        let key = format!("hookrate:{}", to.id);
        let runs = app.shared.increment(&key, Duration::from_secs(3_600)).await;
        if runs.count > max as u64 {
            tracing::warn!(
                automation = to.id,
                count = runs.count,
                "automation hourly ceiling hit — delivery rejected"
            );
            let reason = format!("ceiling of {max} runs/hour");
            keep(&app, &to, &payload, "rate_limited", Some(&reason)).await;
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                format!("This automation has hit its {reason}."),
            ));
        }
    }
    keep(&app, &to, &payload, "accepted", None).await;
    let answer = Json(json!({ "accepted": true, "automation": to.config.name }));
    tokio::spawn(otel::inherit(async move {
        runner::run(&app, &to, "event", Some(&payload)).await;
    }));
    Ok((StatusCode::ACCEPTED, answer).into_response())
}

fn dropped(reason: &str) -> Response {
    Json(json!({ "accepted": false, "reason": reason })).into_response()
}

/// Guarda lo que llegó, haya corrido o no: es con lo que se arman el filtro y la plantilla. Si no se puede, el aviso
/// sigue su curso.
async fn keep(app: &App, to: &Automation, payload: &Value, outcome: &str, reason: Option<&str>) {
    let text = js::pretty(payload);
    let end = text.char_indices().nth(MAX_KEPT).map(|(end, _)| end);
    let new = NewDelivery {
        outcome,
        reason,
        payload: &text[..end.unwrap_or(text.len())],
        truncated: end.is_some(),
    };
    if let Err(error) = automations::record_delivery(&app.db, to, new).await {
        let error = format!("{error:#}");
        tracing::warn!(
            automation = to.id,
            error,
            "could not store the received delivery"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_is_over_the_exact_bytes() {
        // printf '{"a": 1}' | openssl dgst -sha256 -hmac secreto
        let good = "fac462cfe7d49cacae5dbf9b78f33b61b5a9ed06d5103fbb352be1cd75fc9162";
        let raw = br#"{"a": 1}"#;
        for (raw, secret, given, expected) in [
            (&raw[..], "secreto", good.to_owned(), true),
            (
                raw,
                "secreto",
                format!("sha256={}", good.to_uppercase()),
                true,
            ),
            (br#"{"a":1}"#, "secreto", good.to_owned(), false),
            (raw, "otro", good.to_owned(), false),
            (raw, "secreto", good[1..].to_owned(), false),
        ] {
            assert_eq!(is_signed(raw, secret, &given), expected, "{given}");
        }
    }
}
