//! La vuelta de una autorización con un servidor MCP. Espejo de `routes/server-oauth.routes.ts`.
//!
//! Es pública: el navegador vuelve sin la sesión de Kravn, y lo que la valida es el `state`. Contesta una página
//! sin código, con todo lo que vino de afuera escapado.

use crate::auth::upstream_oauth::{Answer, Failure};
use crate::http::query::Query;
use crate::services::App;
use axum::extract::State;
use axum::http::{header, HeaderName};
use axum::routing::get;
use axum::Router;

type Page = ([(HeaderName, &'static str); 1], String);

pub fn routes() -> Router<App> {
    Router::new().route("/oauth/upstream/callback", get(callback))
}

async fn callback(State(app): State<App>, query: Query) -> Page {
    let given = |name: &str| query.raw(name).filter(|v| !v.is_empty());
    if let Some(error) = given("error") {
        return page(Err(given("error_description").unwrap_or(error)));
    }
    let (Some(code), Some(state)) = (given("code"), given("state")) else {
        return page(Err("Missing authorization code or state."));
    };
    let iss = query.raw("iss");
    match app.upstream_oauth.finish(Answer { state, code, iss }).await {
        Ok(server_id) => {
            // Sin nadie escuchando no es un error: el token ya quedó guardado.
            let _ = app.upstream_oauth.authorized.send(server_id);
            page(Ok(()))
        }
        Err(Failure::Internal) => page(Err("Authorization failed.")),
        Err(failure) => page(Err(&failure.to_string())),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn page(result: Result<(), &str>) -> Page {
    let (title, mark, detail) = match result {
        Ok(()) => (
            "Connected",
            "🐦‍⬛",
            "Kravn is now authorized for this MCP server. You can close this window and return to the console.".into(),
        ),
        Err(message) => {
            let message: String = message.chars().take(500).collect();
            ("Authorization failed", "⚠️", escape(&message))
        }
    };
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title} · Kravn</title>\
         <style>body{{font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:#0f1115;color:#e6e6e6;\
         display:flex;min-height:100vh;margin:0;align-items:center;justify-content:center}}\
         .card{{max-width:420px;padding:32px;text-align:center}}h1{{font-size:1.25rem;margin:0 0 8px}}\
         .mark{{font-size:2.5rem}}p{{color:#9aa0aa;line-height:1.5}}</style></head><body><div class=\"card\">\
         <div class=\"mark\">{mark}</div><h1>{title}</h1><p>{detail}</p></div></body></html>"
    );
    ([(header::CONTENT_TYPE, "text/html")], html)
}
