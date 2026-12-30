//! El asistente de la primera vez. Espejo de `routes/setup.routes.ts`.

use crate::auth::service::{Client, SignedIn};
use crate::contracts::auth::{SetupRequest, SETUP};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;

pub fn routes() -> Router<App> {
    Router::new().route("/api/setup", post(setup))
}

async fn setup(
    State(app): State<App>,
    client: Client,
    body: Payload,
) -> Result<(StatusCode, Json<SignedIn>), ApiError> {
    let request: SetupRequest = body.parse(&SETUP)?;
    let user = app.auth.setup(&request).await?;
    let signed_in = app.auth.open_session(&user, &client).await?;
    Ok((StatusCode::CREATED, Json(signed_in)))
}
