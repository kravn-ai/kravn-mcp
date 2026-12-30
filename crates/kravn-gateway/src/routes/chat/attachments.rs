//! Los archivos de una conversación: subirlos, con su texto para el modelo, y bajarlos.

use super::conversations;
use crate::auth::guard::Session;
use crate::db::attachments::{self, NewAttachment};
use crate::http::{error::ApiError, Json};
use crate::services::App;
use crate::text::extract::{extract, Extracted, Kind};
use anyhow::Context;
use axum::extract::multipart::{Multipart, MultipartError};
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use base64::{engine::general_purpose::STANDARD, Engine};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;
use std::time::Duration;

const MAX_FILE: usize = 10 * 1024 * 1024;
/// Hasta dónde se lee un archivo que ya se pasó, sin guardarlo. Si se cortara antes, quien lo sube vería que se cayó la
/// conexión, y no por qué.
const MAX_BODY: usize = 100 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(300);
const OCTETS: &str = "application/octet-stream";

static UNSAFE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^A-Za-z0-9_.\- ]+").expect("the pattern is fixed"));

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/chat/conversations/{id}/attachments",
            post(upload).layer(DefaultBodyLimit::max(MAX_BODY)),
        )
        .route("/api/chat/attachments/{id}/download", get(download))
}

struct Upload {
    name: String,
    mime: String,
    file: Vec<u8>,
}

fn too_large() -> ApiError {
    let message = "File is too large (max 10 MB).";
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message)
}

fn unreadable(error: MultipartError) -> ApiError {
    match error.status() {
        StatusCode::PAYLOAD_TOO_LARGE => too_large(),
        _ => no_file(),
    }
}

fn no_file() -> ApiError {
    ApiError::bad_request("no_file", "No file uploaded.")
}

/// El primer archivo del pedido.
async fn receive(req: Request) -> Result<Upload, ApiError> {
    let form = Multipart::from_request(req, &()).await;
    let mut form = form.map_err(|_| no_file())?;
    while let Some(mut field) = form.next_field().await.map_err(unreadable)? {
        let Some(name) = field.file_name() else {
            continue;
        };
        // Hay navegadores viejos que mandan la ruta entera.
        let name = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_owned();
        let mime = field.content_type().unwrap_or("text/plain");
        let mime = mime.split(';').next().unwrap_or_default().trim().to_owned();
        let (mut file, mut size) = (Vec::new(), 0);
        while let Some(part) = field.chunk().await.map_err(unreadable)? {
            size += part.len();
            if size <= MAX_FILE {
                file.extend_from_slice(&part);
            }
        }
        if size > MAX_FILE {
            return Err(too_large());
        }
        return Ok(Upload { name, mime, file });
    }
    Err(no_file())
}

async fn upload(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    req: Request,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let me = &session.user;
    // Va antes de leer nada: solo se recibe un archivo para una conversación propia.
    conversations::find(&app, me, &id).await?;
    let received = tokio::time::timeout(TIMEOUT, receive(req)).await;
    let Upload { name, mime, file } =
        received.map_err(|_| ApiError::malformed(StatusCode::REQUEST_TIMEOUT))??;

    let (size, b64) = (file.len(), STANDARD.encode(&file));
    let read = extract(&name, &mime, file).await.unwrap_or_else(|error| {
        tracing::warn!(error = %format!("{error:#}"), name, "attachment text extraction failed");
        Extracted {
            kind: Kind::Other,
            text: String::new(),
        }
    });
    // Los que hacen las herramientas también cuentan.
    let text = read.text.replace('\0', "");
    let used = attachments::total(&app.db, &me.id, &id).await?;
    if used + (size + text.len()) as i64 > attachments::MAX_TOTAL {
        let message = "This conversation already holds too many files (max 50 MB). Start a new chat to send more.";
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            message,
        ));
    }
    let new = NewAttachment {
        conversation_id: &id,
        name: &name,
        mime: &mime,
        size: size as i64,
        kind: read.kind.as_str(),
        // PostgreSQL no guarda ceros en un texto.
        text: &text,
        b64: &b64,
    };
    let stored = attachments::create(&app.db, &me.id, new).await;
    let stored = stored.map_err(|error| {
        tracing::error!(error = %format!("{error:#}"), name, size, "attachment store failed");
        let message =
            "Could not store the file (it may be too large for the database). Try a smaller file.";
        ApiError::bad_request("store_failed", message)
    })?;
    let attachment = stored.ok_or_else(|| ApiError::not_found("Conversation not found."))?;
    let body = Json(json!({ "attachment": attachment }));
    Ok((StatusCode::CREATED, body))
}

async fn download(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let found = attachments::download(&app.db, &session.user.id, &id).await?;
    let found = found.ok_or_else(|| ApiError::not_found("Attachment not found."))?;
    let file = STANDARD
        .decode(&found.b64)
        .context("the stored file is not valid base64")?;
    let mime = HeaderValue::from_str(&found.mime).ok();
    let mime = mime.filter(|m| !m.is_empty());
    let name = UNSAFE_NAME.replace_all(&found.name, "_");
    let headers = [
        (
            header::CONTENT_TYPE,
            mime.unwrap_or(HeaderValue::from_static(OCTETS)),
        ),
        (
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
                .context("the file name is not a valid header")?,
        ),
    ];
    Ok((headers, file).into_response())
}
