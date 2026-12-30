//! Pedidos HTTP a una API, con la respuesta en pocos tokens: el JSON sale como TOML y el HTML como Markdown.
//! Espejo de `plugins/http.ts`.
//!
//! En el modo abierto el destino lo elige un agente: cada pedido y cada redirección van con `strict`, que nunca
//! llega a la red interna. En los otros dos lo eligió quien administra, que puede haber permitido esa red; pero
//! de ese servidor no se sale, ni por una redirección.

use crate::plugins::api::{climbs, Host, Redirect, Reply, Request};
use crate::plugins::js::{self, arg, entries};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use crate::text::html;
use anyhow::{bail, Result};
use async_trait::async_trait;
use regex::Regex;
use reqwest::StatusCode;
use serde_json::{Map, Value};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use url::Url;

const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const MAX_OUTPUT: usize = 14_000;
/// Un JSON hostil puede ocupar miles de veces más como TOML, repitiendo una clave larga en cada tabla.
const MAX_TOML: usize = 8 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(20);
const METHODS: [&str; 6] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/// Los maneja la conexión. Un agente que los elige puede confundir al servidor sobre dónde termina el pedido, o
/// llegar a otro sitio de la misma dirección.
const OF_THE_CONNECTION: [&str; 9] = [
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "accept-encoding",
];

/// Lo que un pedido no le lleva a otro servidor cuando lo redirigen.
const CREDENTIALS: [&str; 3] = ["authorization", "cookie", "proxy-authorization"];

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("http.json")));

pub struct Http(pub Arc<dyn Host>);

#[async_trait]
impl Server for Http {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        if tool != "http_request" {
            return Ok(ToolResult::error(format!("Unknown tool: {tool}")));
        }
        Ok(match prepare(args, &Settings::read(config)) {
            Ok(sent) => self.send(sent).await,
            Err(refused) => ToolResult::error(refused.to_string()),
        })
    }
}

#[derive(PartialEq)]
enum Mode {
    /// Un solo pedido, siempre igual.
    Pinned,
    /// Cualquier ruta debajo de una dirección.
    Scoped,
    /// Cualquier dirección pública.
    Open,
    Unconfigured,
}

struct Settings {
    mode: Mode,
    target: String,
    method: &'static str,
    body: Option<String>,
    headers: Headers,
    read_only: bool,
}

impl Settings {
    fn read(config: &Config) -> Self {
        let target = arg(config, "baseUrl").trim_end_matches('/').to_owned();
        let headers = match config.get("defaultHeaders") {
            Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_default(),
            Some(value) => value.clone(),
            None => Value::Null,
        };
        let flag = |name| config.get(name) == Some(&Value::Bool(true));
        Self {
            mode: match &*arg(config, "mode").to_lowercase() {
                "pinned" => Mode::Pinned,
                "scoped" => Mode::Scoped,
                "open" => Mode::Open,
                // Las instancias de antes de que hubiera modos.
                _ if flag("allowAnyHost") => Mode::Open,
                _ if !target.is_empty() => Mode::Scoped,
                _ => Mode::Unconfigured,
            },
            target,
            method: method(&arg(config, "method")).unwrap_or("GET"),
            body: config
                .get("body")
                .and_then(Value::as_str)
                .map(str::to_owned),
            headers: Headers::read(&headers),
            read_only: flag("readOnly"),
        }
    }
}

fn method(text: &str) -> Option<&'static str> {
    METHODS.into_iter().find(|m| m.eq_ignore_ascii_case(text))
}

/// Encabezados sin repetir: uno que se agrega reemplaza al anterior del mismo nombre.
#[derive(Default, Clone)]
struct Headers(Vec<(String, String)>);

impl Headers {
    fn read(value: &Value) -> Self {
        let mut out = Self::default();
        for (name, value) in value.as_object().into_iter().flatten() {
            if value.is_string() || value.is_number() {
                out.set(name, js::text(value));
            }
        }
        out
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
    }

    fn set(&mut self, name: &str, value: String) {
        self.remove(&[name]);
        self.0.push((name.to_owned(), value));
    }

    fn remove(&mut self, names: &[&str]) {
        let gone = |name: &str| names.iter().any(|n| n.eq_ignore_ascii_case(name));
        self.0.retain(|(name, _)| !gone(name));
    }
}

/// Un pedido listo para salir.
struct Sent {
    method: &'static str,
    url: String,
    headers: Headers,
    body: Option<String>,
    /// No puede salir del servidor configurado.
    locked: bool,
}

/// Qué se va a pedir, según el modo. El error es para el modelo.
fn prepare(args: &Args, settings: &Settings) -> Result<Sent> {
    match settings.mode {
        Mode::Unconfigured => bail!(
            "This HTTP Request connector is not configured. An admin must choose a **mode** in the instance \
             configuration: **Pinned** (one exact request), **Scoped** (a base URL the client calls paths under), or \
             **Open** (any public URL)."
        ),
        Mode::Pinned => return pinned(settings),
        Mode::Scoped | Mode::Open => {}
    }
    let asked = js::text_or(args.get("method").unwrap_or(&Value::Null), "GET");
    let Some(method) = method(asked.trim()) else {
        bail!("Error: method must be one of {}.", METHODS.join(", "));
    };
    if settings.read_only && !matches!(method, "GET" | "HEAD") {
        bail!("Error: this HTTP connector is read-only — only GET and HEAD are allowed.");
    }
    let asked = arg(args, "url");
    let mut extra = Headers::read(args.get("headers").unwrap_or(&Value::Null));
    extra.remove(&OF_THE_CONNECTION);
    let locked = settings.mode == Mode::Scoped;
    let (url, headers) = if locked {
        if settings.target.is_empty() {
            bail!("Error: this connector has no base URL configured.");
        }
        let mut headers = settings.headers.clone();
        for (name, value) in extra.0 {
            headers.set(&name, value);
        }
        (under(&settings.target, &path_of(&asked))?, headers)
    } else {
        // La credencial guardada no va: el servidor lo elige el modelo, y se la estaría llevando.
        if !is_http(&asked) {
            bail!("Error: `url` must be an absolute http(s) URL.");
        }
        (asked, extra)
    };
    match Url::parse(&url) {
        Err(_) => bail!("Error: could not build a valid URL from the given path and Base URL."),
        Ok(url) if !matches!(url.scheme(), "http" | "https") => {
            bail!("Error: only http(s) URLs are supported.")
        }
        Ok(_) => {}
    }
    Ok(Sent {
        method,
        url,
        headers,
        body: args.get("body").map(|body| match body {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        }),
        locked,
    })
}

/// El pedido fijo. Lo que mande el modelo no cuenta: solo puede dispararlo.
fn pinned(settings: &Settings) -> Result<Sent> {
    if settings.target.is_empty() {
        bail!("Error: this pinned connector has no request URL configured.");
    }
    let Ok(url) = Url::parse(&settings.target) else {
        bail!("Error: the configured request URL is not a valid http(s) URL.");
    };
    if !matches!(url.scheme(), "http" | "https") {
        bail!("Error: only http(s) URLs are supported.");
    }
    let body = settings.body.clone().filter(|b| !b.trim().is_empty());
    Ok(Sent {
        method: settings.method,
        url: url.into(),
        headers: settings.headers.clone(),
        body: body.filter(|_| !matches!(settings.method, "GET" | "HEAD")),
        locked: true,
    })
}

fn is_http(text: &str) -> bool {
    static HTTP: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^https?://").unwrap());
    HTTP.is_match(text)
}

/// La ruta y la consulta de lo que mandó el modelo, con una sola barra adelante. Si nombra un servidor, se
/// ignora.
fn path_of(asked: &str) -> String {
    if is_http(asked) {
        return Url::parse(asked).map_or("/".into(), |url| {
            let query = url.query().filter(|q| !q.is_empty());
            let query = query.map_or(String::new(), |q| format!("?{q}"));
            format!("{}{query}", url.path())
        });
    }
    format!("/{}", asked.trim_start_matches('/'))
}

/// Una ruta debajo de la dirección configurada, que puede traer su propia consulta. Se revisa la dirección ya
/// normalizada: así no importa cómo se haya escrito un `..`.
fn under(base: &str, asked: &str) -> Result<String> {
    // Sin ruta, la dirección configurada tal cual, sin barra de más.
    if asked == "/" {
        return Ok(base.to_owned());
    }
    let Ok(mut url) = Url::parse(base) else {
        bail!("Invalid URL");
    };
    let root = url.path().trim_end_matches('/').to_owned();
    let (path, query) = asked.split_once('?').unwrap_or((asked, ""));
    url.set_path(&format!("{root}{path}"));
    if !query.is_empty() {
        let own = url.query().filter(|q| !q.is_empty());
        let query = own.map_or(query.to_owned(), |own| format!("{own}&{query}"));
        url.set_query(Some(&query));
    }
    let inside = url.path().strip_prefix(&*root);
    let inside = inside.filter(|rest| rest.is_empty() || rest.starts_with('/'));
    if inside.is_none_or(climbs) {
        bail!("Error: that path escapes the connector's configured base path.");
    }
    Ok(url.into())
}

/// El servidor de una dirección, con su puerto si no es el de siempre.
fn host_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

impl Http {
    async fn send(&self, mut sent: Sent) -> ToolResult {
        if sent.body.is_some() && !sent.headers.has("content-type") {
            sent.headers.set("content-type", "application/json".into());
        }
        if !sent.headers.has("accept") {
            let any = "application/json, text/*;q=0.9, */*;q=0.8";
            sent.headers.set("accept", any.into());
        }
        // El tiempo es uno solo para todas las redirecciones.
        let done = tokio::time::timeout(TIMEOUT, self.follow(&sent)).await;
        let done = done.unwrap_or_else(|_| bail!("the request timed out"));
        done.map_or_else(
            |e| {
                ToolResult::error(format!(
                    "Error: the request to {} failed ({e}). The host may be unreachable, private/internal, or \
                     blocked by egress policy.",
                    shown(&sent)
                ))
            },
            |reply| render(sent.method, &reply),
        )
    }

    /// Manda el pedido y sigue sus redirecciones, revisando cada una.
    async fn follow(&self, sent: &Sent) -> Result<Reply> {
        let start = Url::parse(&sent.url)?;
        let mut url = sent.url.clone();
        let (mut method, mut body) = (sent.method, sent.body.as_ref());
        let mut headers = sent.headers.clone();
        for _ in 0..=MAX_REDIRECTS {
            let current = Url::parse(&url)?;
            if !current.username().is_empty() || current.password().is_some() {
                bail!("a URL that includes credentials is not allowed");
            }
            let mut request = Request::new(method, &url);
            request.redirect = Redirect::Manual;
            request.strict = !sent.locked;
            request.timeout = TIMEOUT;
            request.max_bytes = MAX_RESPONSE;
            request.truncate = true;
            for (name, value) in &headers.0 {
                request = request.header(name.clone(), value);
            }
            if let Some(body) = body.filter(|_| !matches!(method, "GET" | "HEAD")) {
                request = request.body(body.clone());
            }
            let reply = self.0.send(request).await?;
            let to = reply.header("location");
            if !matches!(reply.status, 301 | 302 | 303 | 307 | 308) || to.is_empty() {
                return Ok(reply);
            }
            let Ok(next) = current.join(to) else {
                bail!("Invalid URL");
            };
            let other = host_of(&next) != host_of(&start);
            // El mismo servidor sin cifrar también es otro: la credencial iría a la vista.
            let exposed = start.scheme() == "https" && next.scheme() == "http";
            if sent.locked && (other || exposed) {
                let to = if other {
                    format!("a cross-host redirect to {}", host_of(&next))
                } else {
                    "a redirect to plain http".into()
                };
                bail!(
                    "refused {to} — this connector is locked to {}",
                    host_of(&start)
                );
            }
            if other || exposed {
                headers.remove(&CREDENTIALS);
            }
            url = next.into();
            if matches!(reply.status, 301..=303) {
                (method, body) = ("GET", None);
            }
        }
        bail!("too many redirects")
    }
}

/// La dirección, para un mensaje. La de la configuración va sin su consulta, que puede llevar una clave.
fn shown(sent: &Sent) -> String {
    match Url::parse(&sent.url) {
        Ok(mut url) if sent.locked && (url.query().is_some() || sent.url.contains('@')) => {
            url.set_query(None);
            url.set_fragment(None);
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.into()
        }
        _ => sent.url.clone(),
    }
}

fn render(method: &str, reply: &Reply) -> ToolResult {
    let reason = StatusCode::from_u16(reply.status).ok();
    let reason = reason.and_then(|s| s.canonical_reason()).unwrap_or("");
    let status = format!("{} {reason}", reply.status);
    let status = status.trim_end();
    if method == "HEAD" || reply.status == 204 {
        return ToolResult::text(format!("HTTP {status} — no body."));
    }
    let kind = reply.header("content-type").to_lowercase();
    let body = reply.text();
    let body = body.strip_prefix('\u{feff}').unwrap_or(&body);
    let looks_json = kind.is_empty() && body.trim_start().starts_with(['[', '{']);
    let (text, format) = if kind.contains("json") || looks_json {
        match serde_json::from_str(body).ok().and_then(|v| toml(&v)) {
            Some(toml) => (toml, "JSON → TOML"),
            None => (body.to_owned(), "raw (JSON parse failed)"),
        }
    } else if kind.contains("html") || html::looks_html(body) {
        let end = body.char_indices().nth(html::MAX_HTML);
        let body = end.map_or(body, |(end, _)| &body[..end]);
        (html::to_markdown(body), "HTML → Markdown")
    } else {
        let kind = if kind.is_empty() { "text" } else { &*kind };
        (body.trim().to_owned(), kind)
    };
    let failed = if reply.ok() {
        ""
    } else {
        " — request returned an error"
    };
    let text = match text.char_indices().nth(MAX_OUTPUT) {
        Some((end, _)) => {
            let left = text[end..].chars().count();
            format!("{}\n\n…[truncated {left} chars]", &text[..end])
        }
        None if text.is_empty() => "[empty body]".into(),
        None => text,
    };
    let text = format!("HTTP {status}{failed} ({format})\n\n{text}");
    if reply.ok() {
        ToolResult::text(text)
    } else {
        ToolResult::error(text)
    }
}

/// Un JSON como TOML: legible y corto, no estricto. `None` si queda demasiado grande.
fn toml(value: &Value) -> Option<String> {
    let mut out = String::new();
    match value {
        Value::Object(object) => table(object, "", &mut out)?,
        other => {
            let root = Map::from_iter([("result".to_owned(), other.clone())]);
            table(&root, "", &mut out)?;
        }
    }
    Some(out.trim().to_owned())
}

/// Las filas de una lista que tiene solo objetos.
fn rows(value: &Value) -> Option<Vec<&Map<String, Value>>> {
    let rows: Option<Vec<_>> = value.as_array()?.iter().map(Value::as_object).collect();
    rows.filter(|rows| !rows.is_empty())
}

fn table(object: &Map<String, Value>, path: &str, out: &mut String) -> Option<()> {
    let entries = entries(object);
    // Los valores sueltos van antes que las tablas: si no, serían de la última.
    for (name, value) in &entries {
        if !value.is_object() && rows(value).is_none() {
            out.push_str(&format!("{} = ", key(name)));
            inline(value, out);
            out.push('\n');
        }
    }
    for (name, value) in entries {
        let (open, close, tables) = match value.as_object() {
            Some(object) => ("[", "]", vec![object]),
            None => ("[[", "]]", rows(value).unwrap_or_default()),
        };
        if tables.is_empty() {
            continue;
        }
        let dot = if path.is_empty() { "" } else { "." };
        let path = format!("{path}{dot}{}", key(name));
        for object in tables {
            out.push_str(&format!("\n{open}{path}{close}\n"));
            table(object, &path, out)?;
            if out.len() > MAX_TOML {
                return None;
            }
        }
    }
    Some(())
}

fn inline(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("\"\""),
        Value::Array(items) => {
            out.push_str("[ ");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                inline(item, out);
            }
            out.push_str(" ]");
        }
        Value::Object(object) => {
            out.push_str("{ ");
            for (i, (name, value)) in entries(object).into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format!("{} = ", key(name)));
                inline(value, out);
            }
            out.push_str(" }");
        }
        // Un texto de JSON también es un texto de TOML.
        Value::String(_) => out.push_str(&value.to_string()),
        other => out.push_str(&js::text(other)),
    }
}

fn key(name: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if !name.is_empty() && name.chars().all(plain) {
        name.to_owned()
    } else {
        Value::from(name).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use crate::outbound::Outbound;
    use crate::plugins::api::Live;
    use crate::plugins::replay;
    use crate::settings::Settings as Stored;
    use serde_json::json;
    use std::sync::Mutex;
    use time::OffsetDateTime;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/http.json");
        replay::check(recorded, |host| Box::new(Http(host))).await;
    }

    #[test]
    fn a_path_cannot_leave_the_base_however_it_is_written() {
        let base = "https://api.example/v1/publico";
        for path in [
            "/x/../../admin",
            "/x/%2e%2e/%2E%2E/admin",
            "/x/..%2f..%2fadmin",
            "/x/..%5c..%5cadmin",
            "/x/%2e%2e%2f%2e%2e%2fadmin",
            "/x/..%252f..%252fadmin",
            "/x/%25252e%25252e%25252fadmin",
            "/..%2fadmin",
            "/x%2f..",
            "/x/..;/..;/admin",
            "/x/..%3b/admin",
        ] {
            let refused = under(base, path).unwrap_err().to_string();
            assert!(refused.contains("escapes"), "{path}: {refused}");
        }
        for path in [
            "/projects/grupo%2Fproyecto/files/src%2Fmain..rs",
            "/a..b/...",
            "/100%25",
            "/%ff",
            "/x;v=1",
        ] {
            assert_eq!(under(base, path).unwrap(), format!("{base}{path}"));
        }
        // En la consulta no molesta.
        assert!(under(base, "/x?q=../..%2f").is_ok());
    }

    /// Contesta a cada dirección lo que diga la lista. Lo que no está sale por las conexiones de verdad.
    struct Fake {
        replies: Vec<(&'static str, u16, &'static str)>,
        live: Live,
        sent: Mutex<Vec<Request>>,
    }

    #[async_trait]
    impl Host for Fake {
        async fn send(&self, request: Request) -> Result<Reply> {
            self.sent.lock().unwrap().push(request.clone());
            let found = self.replies.iter().find(|(url, ..)| *url == request.url);
            let Some((_, status, to)) = found else {
                return self.live.send(request).await;
            };
            let mut reply = Reply {
                status: *status,
                ..Reply::default()
            };
            if !to.is_empty() {
                reply.headers.insert("location", to.parse().unwrap());
            }
            Ok(reply)
        }

        fn now(&self) -> OffsetDateTime {
            self.live.now()
        }

        fn random(&self, bytes: usize) -> Vec<u8> {
            self.live.random(bytes)
        }
    }

    /// Hace el pedido con la red interna permitida para el resto de Kravn.
    async fn ask(
        replies: &[(&'static str, u16, &'static str)],
        config: Value,
        args: Value,
    ) -> (String, Vec<Request>) {
        let settings = Stored::load(stores().await.remove(0)).await.unwrap();
        let open = json!({ "security": { "ssrfAllowPrivateNetworks": true } });
        settings.update(&open).await.unwrap().unwrap();
        let host = Arc::new(Fake {
            replies: replies.to_vec(),
            live: Live(Arc::new(Outbound::new(Arc::new(settings)))),
            sent: Mutex::default(),
        });
        let object = |v: Value| v.as_object().unwrap().clone();
        let done = Http(host.clone())
            .call(
                "http_request",
                &object(args),
                &object(config),
                &Call::default(),
            )
            .await
            .unwrap();
        let sent = std::mem::take(&mut *host.sent.lock().unwrap());
        (js::text(&done.content[0]["text"]), sent)
    }

    fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
        let found = request
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name));
        found.map(|(_, v)| v.as_str())
    }

    #[tokio::test]
    async fn an_agent_never_chooses_the_internal_network() {
        // Nadie escucha: lo que importa es si el pedido se rechaza antes de salir.
        let local = "http://127.0.0.1:1";
        for (config, blocked) in [
            (json!({ "mode": "open" }), true),
            (json!({ "mode": "scoped", "baseUrl": local }), false),
            (json!({ "mode": "pinned", "baseUrl": local }), false),
        ] {
            let (text, _) = ask(&[], config.clone(), json!({ "url": local })).await;
            let refused = text.contains("private, reserved or metadata");
            assert_eq!(refused, blocked, "{config} {text}");
        }
        // Un sitio público que manda adentro: el segundo pedido también se revisa.
        for to in [
            "http://169.254.169.254/latest",
            "http://[::1]/",
            "http://localhost:1/",
        ] {
            let replies = [("https://a.com/", 302, to)];
            let args = json!({ "url": "https://a.com/" });
            let (text, sent) = ask(&replies, json!({ "mode": "open" }), args).await;
            assert!(text.starts_with("Error: the request to"), "{to} {text}");
            assert_eq!(sent.len(), 2);
            assert!(sent
                .iter()
                .all(|r| r.strict && r.redirect == Redirect::Manual));
        }
    }

    #[tokio::test]
    async fn a_credential_stays_with_its_server() {
        let config = json!({
            "mode": "scoped", "baseUrl": "https://api.com/v1?apikey=clave", "defaultHeaders": "{\"Authorization\":\"x\"}",
        });
        for (to, reason) in [
            ("https://otro.com/", "a cross-host redirect to otro.com"),
            (
                "https://api.com:8443/",
                "a cross-host redirect to api.com:8443",
            ),
            ("http://api.com/v1", "a redirect to plain http"),
        ] {
            let replies = [("https://api.com/v1/a?apikey=clave", 307, to)];
            let (text, sent) = ask(&replies, config.clone(), json!({ "url": "/a" })).await;
            assert!(text.contains(reason), "{text}");
            assert!(!text.contains("clave"), "{text}");
            assert_eq!(sent.len(), 1);
        }
        // En modo abierto la credencial es del modelo, y tampoco se la lleva otro.
        let replies = [
            ("https://a.com/", 302, "/b"),
            ("https://a.com/b", 302, "https://b.com/"),
            ("https://b.com/", 200, ""),
        ];
        let args = json!({ "url": "https://a.com/", "headers": { "AUTHORIZATION": "x", "cookie": "y", "x-a": "z" } });
        let (_, sent) = ask(&replies, json!({ "mode": "open" }), args).await;
        assert_eq!(header(&sent[1], "authorization"), Some("x"));
        assert_eq!(header(&sent[2], "authorization"), None);
        assert_eq!(header(&sent[2], "cookie"), None);
        assert_eq!(header(&sent[2], "x-a"), Some("z"));
    }

    #[tokio::test]
    async fn the_model_cannot_change_the_connection_or_repeat_a_header() {
        let config = json!({ "baseUrl": "https://api.com", "defaultHeaders": { "X-Key": "suya", "Host": "v.api.com" } });
        let args = json!({ "headers": {
            "host": "otro.com", "Content-Length": 3, "transfer-encoding": "chunked", "x-key": "mía", "n": 5, "o": {},
        } });
        let (_, sent) = ask(&[("https://api.com", 200, "")], config, args).await;
        let mut names: Vec<_> = sent[0].headers.iter().map(|(n, _)| n.to_string()).collect();
        names.sort();
        assert_eq!(names, ["Host", "accept", "n", "x-key"]);
        assert_eq!(header(&sent[0], "host"), Some("v.api.com"));
        assert_eq!(header(&sent[0], "x-key"), Some("mía"));
        let url = "https://ana:clave@a.com/";
        let (text, sent) = ask(&[(url, 200, "")], json!({ "baseUrl": url }), json!({})).await;
        assert!(
            text.contains("includes credentials") && !text.contains("clave"),
            "{text}"
        );
        assert!(sent.is_empty());
    }

    #[test]
    fn a_hostile_json_does_not_fill_the_memory() {
        let tables: Map<_, _> = (0..100_000).map(|i| (i.to_string(), json!({}))).collect();
        let hostile = json!({ "k".repeat(1_000_000): tables });
        assert_eq!(toml(&hostile), None);
    }
}
