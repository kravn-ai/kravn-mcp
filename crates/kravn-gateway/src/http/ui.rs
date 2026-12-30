//! El panel del operador (una SPA) y las rutas que no existen.

use super::error::ApiError;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tower::ServiceExt;
use tower_http::services::ServeDir;

/// Rutas del servidor: dentro de ellas lo desconocido es un 404 en JSON. `/oauth` no está a propósito,
/// porque `/oauth/consent` es una pantalla de la SPA.
const API_PREFIXES: &[&str] = &[
    "/api",
    "/mcp",
    "/scim",
    "/metrics",
    "/healthz",
    "/readyz",
    "/.well-known",
];

/// Compara por segmento: `/mcp/x` es de la API, `/mcp-endpoints` es una pantalla.
fn is_api(path: &str) -> bool {
    API_PREFIXES.iter().any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// Dónde está el panel compilado. Sin ninguno, el gateway sirve solo la API.
#[derive(Clone)]
pub struct Ui(Option<Arc<PathBuf>>);

impl Ui {
    pub fn none() -> Self {
        Self(None)
    }

    /// El que indica `KRAVN_STATIC_DIR` o, si no, la carpeta `public` que acompaña al ejecutable.
    pub fn locate(configured: Option<&Path>) -> Self {
        let beside = || {
            let dir = std::env::current_exe().ok()?.parent()?.join("public");
            dir.is_dir().then_some(dir)
        };
        let dir = configured.map(Path::to_path_buf).or_else(beside);
        if dir.is_none() {
            tracing::warn!("admin UI static directory not found; API-only mode");
        }
        Self(dir.map(Arc::new))
    }
}

/// Todo lo que ninguna ruta atendió: un archivo del panel, una de sus pantallas o un 404.
pub async fn fallback(State(ui): State<Ui>, req: Request) -> Response {
    let not_found = || ApiError::not_found("Not found.").into_response();
    let Some(dir) = ui.0 else { return not_found() };
    if is_api(req.uri().path()) {
        return not_found();
    }
    if matches!(*req.method(), Method::GET | Method::HEAD) {
        if let Some(file) = asset(&dir, req).await {
            return file;
        }
    }
    // Las pantallas las resuelve la SPA en el navegador.
    match tokio::fs::read(dir.join("index.html")).await {
        Ok(html) => ([(header::CONTENT_TYPE, "text/html")], html).into_response(),
        Err(_) => {
            ApiError::new(StatusCode::NOT_FOUND, "no_ui", "Admin UI not built.").into_response()
        }
    }
}

async fn asset(dir: &Path, req: Request) -> Option<Response> {
    let (mut parts, _) = req.into_parts();
    if parts.uri.path() == "/" {
        parts.uri = Uri::from_static("/index.html");
    }
    let extension = Path::new(parts.uri.path())
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let req = Request::from_parts(parts, Body::empty());
    let files = ServeDir::new(dir).append_index_html_on_directories(false);
    let res = files.oneshot(req).await.ok()?;
    if res.status() == StatusCode::NOT_FOUND {
        return None;
    }
    let mut res = res.map(Body::new);
    let headers = res.headers_mut();
    let cache = HeaderValue::from_static("public, max-age=0");
    headers.insert(header::CACHE_CONTROL, cache);
    let kind = match extension.as_deref() {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "application/javascript; charset=utf-8",
        _ => return Some(res),
    };
    if headers.contains_key(header::CONTENT_TYPE) {
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    }
    Some(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    fn site() -> (tempfile::TempDir, Ui) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("assets")).unwrap();
        std::fs::write(dir.path().join("index.html"), "<panel>").unwrap();
        std::fs::write(dir.path().join("assets/a.js"), "codigo").unwrap();
        let ui = Ui::locate(Some(dir.path()));
        (dir, ui)
    }

    async fn get(ui: &Ui, path: &str) -> (StatusCode, String, String) {
        let req = Request::get(path).body(Body::empty()).unwrap();
        let res = fallback(State(ui.clone()), req).await;
        let kind = res.headers()[header::CONTENT_TYPE].to_str().unwrap().into();
        let (status, body) = (res.status(), res.into_body());
        let body = body.collect().await.unwrap().to_bytes();
        (status, kind, String::from_utf8_lossy(&body).into())
    }

    #[test]
    fn api_prefixes_match_whole_path_segments() {
        for path in [
            "/api",
            "/api/x",
            "/mcp/abc",
            "/.well-known/x",
            "/scim/v2/Users",
        ] {
            assert!(is_api(path), "{path}");
        }
        for path in ["/", "/mcp-endpoints", "/apis", "/oauth/consent", "/x/api"] {
            assert!(!is_api(path), "{path}");
        }
    }

    #[tokio::test]
    async fn files_are_served_and_screens_get_the_panel() {
        let (_dir, ui) = site();
        let js = get(&ui, "/assets/a.js").await;
        assert_eq!(js.1, "application/javascript; charset=utf-8");
        assert_eq!(js.2, "codigo");
        assert_eq!(get(&ui, "/").await.1, "text/html; charset=utf-8");
        for screen in ["/mcp-endpoints", "/assets", "/assets/", "/assets/no.js"] {
            let got = get(&ui, screen).await;
            assert_eq!(
                got,
                (StatusCode::OK, "text/html".into(), "<panel>".into()),
                "{screen}"
            );
        }
    }

    #[tokio::test]
    async fn an_unknown_api_route_is_json_even_with_a_panel() {
        let (_dir, ui) = site();
        let (status, kind, body) = get(&ui, "/api/no-existe").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(kind, "application/json; charset=utf-8");
        assert_eq!(
            body,
            r#"{"error":{"code":"not_found","message":"Not found."}}"#
        );
    }

    #[tokio::test]
    async fn nothing_outside_the_folder_is_served() {
        let (dir, ui) = site();
        let secret = dir.path().parent().unwrap().join("kravn-secreto.txt");
        std::fs::write(&secret, "secreto").unwrap();
        for path in [
            "/../kravn-secreto.txt",
            "/%2e%2e/kravn-secreto.txt",
            "/..%2fkravn-secreto.txt",
        ] {
            assert!(!get(&ui, path).await.2.contains("secreto"), "{path}");
        }
        std::fs::remove_file(secret).unwrap();
    }

    #[tokio::test]
    async fn without_a_built_panel_it_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Ui::locate(Some(dir.path()));
        assert!(get(&ui, "/x").await.2.contains("no_ui"));
        assert!(get(&Ui::none(), "/x").await.2.contains("not_found"));
    }
}
