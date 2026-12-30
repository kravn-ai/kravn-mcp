//! Los proveedores de modelos: alta, cambios, prueba y lista de modelos. Espejo de `routes/llm.routes.ts`.

use crate::auth::guard::Session;
use crate::contracts::llm::{
    CreateProvider, DiscoverModels, TestProvider, UpdateProvider, CREATE_PROVIDER, DISCOVER_MODELS,
    TEST_PROVIDER, UPDATE_PROVIDER,
};
use crate::contracts::schema::Schema;
use crate::db::llm::{self, Changes, NewProvider, Provider};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::Router;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/llm/providers", get(list).post(create))
        .route("/api/llm/providers/{id}", patch(update).delete(remove))
        .route("/api/llm/providers/{id}/test", post(test))
        .route("/api/llm/discover", post(discover))
}

/// En estas rutas, un pedido sin cuerpo vale por uno vacío.
fn optional<T: DeserializeOwned>(body: &Payload, schema: &Schema) -> Result<T, ApiError> {
    let value = body.value.as_ref().filter(|v| !v.is_null());
    Ok(schema.parse_as(Some(value.unwrap_or(&json!({}))))?)
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    Ok(Json(json!({ "providers": llm::list(&app.db).await? })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("settings.write")?;
    let request: CreateProvider = body.parse(&CREATE_PROVIDER)?;
    let new = NewProvider {
        name: request.name,
        kind: request.kind,
        base_url: request.base_url,
        api_key: app.encryptor.encrypt(&request.api_key)?,
        default_model: request.default_model,
        models: request.models,
        enabled: request.enabled,
    };
    let provider = llm::create(&app.db, new).await?;
    Ok((StatusCode::CREATED, Json(json!({ "provider": provider }))))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let request: UpdateProvider = body.parse(&UPDATE_PROVIDER)?;
    let api_key = match request.api_key.filter(|key| !key.is_empty()) {
        Some(key) => Some(app.encryptor.encrypt(&key)?),
        None => None,
    };
    let changes = Changes {
        name: request.name,
        base_url: request.base_url,
        api_key,
        default_model: request.default_model,
        models: request.models,
        enabled: request.enabled,
    };
    llm::update(&app.db, &id, changes).await?;
    let provider = llm::by_id(&app.db, &id).await?;
    let provider = provider.ok_or_else(|| ApiError::not_found("Provider not found."))?;
    Ok(Json(json!({ "provider": provider })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.require("settings.write")?;
    llm::delete(&app.db, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stored(app: &App, id: &str, code: &'static str) -> Result<Provider, ApiError> {
    let provider = llm::by_id(&app.db, id).await?;
    provider.ok_or_else(|| ApiError::bad_request(code, "Provider not found."))
}

async fn test(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let request: TestProvider = optional(&body, &TEST_PROVIDER)?;
    let provider = stored(&app, &id, "test_failed").await?;
    let result = app.models.test(&provider, &request.model).await;
    let result = result.map_err(|e| ApiError::bad_request("test_failed", e.to_string()))?;
    let outcome = if result.ok {
        Ok(())
    } else {
        Err(result.message.as_str())
    };
    llm::record_test(&app.db, &id, outcome).await?;
    Ok(Json(json!({ "result": result })))
}

/// Los modelos de un proveedor. La clave guardada se usa solo con la dirección guardada: si se pudiera elegir otra,
/// cualquiera que edite la configuración podría mandársela a su propio servidor.
async fn discover(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.write")?;
    let request: DiscoverModels = optional(&body, &DISCOVER_MODELS)?;
    let code = "discover_failed";
    let base_url = request.base_url.unwrap_or_default();
    let api_key = request.api_key.unwrap_or_default();
    let result = match request.provider_id.filter(|id| !id.is_empty()) {
        Some(id) => {
            let provider = stored(&app, &id, code).await?;
            if api_key.is_empty() {
                let found = app.models.discover(&provider).await;
                found.map_err(|e| ApiError::bad_request(code, e.to_string()))?
            } else {
                let base_url = match base_url.as_str() {
                    "" => &provider.base_url,
                    own => own,
                };
                app.models
                    .discover_with(provider.kind, base_url, &api_key)
                    .await
            }
        }
        None => {
            let kind = request.kind.ok_or_else(|| {
                ApiError::bad_request(code, "Provider type is required to discover models.")
            })?;
            app.models.discover_with(kind, &base_url, &api_key).await
        }
    };
    Ok(Json(json!({ "result": result })))
}
