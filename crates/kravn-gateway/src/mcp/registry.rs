//! Los servidores conectados y lo que ofrecen. Espejo de `mcp/registry.service.ts`.
//!
//! La base guarda qué servidores hay y su catálogo; las conexiones son de este proceso. Cada servidor tiene
//! un turno: conectarse y guardar el catálogo se hace de a uno, y un pedido que llega sin conexión espera a
//! que termine el que ya está en eso.

use super::client::{connect, within, HttpError, Upstream};
use super::definition;
use crate::audit::{Audit, Event};
use crate::auth::upstream_oauth::UpstreamOAuth;
use crate::auth::AuthUser;
use crate::contracts::registry::ServerFields;
use crate::crypto::{new_id, Encryptor};
use crate::db::catalog::{
    self, stable_id, Catalog, NewPrompt, NewResource, NewTool, Prompt, Resource, Tool,
};
use crate::db::prompts::{self, LocalPrompt};
use crate::db::servers::{self, Secrets, Server};
use crate::db::{fingerprints, free_slug, is_duplicate, Param, Store};
use crate::events::{Change, Events};
use crate::logstore::{Level, LogStore};
use crate::metrics::Metrics;
use crate::otel;
use crate::outbound::{origin_of, Outbound, Tls};
use crate::plugins::hooks::{Context, Point};
use crate::plugins::manager::{default_id, Plugins};
use crate::plugins::sdk::{Actor, Args, Call, Config};
use crate::settings::Settings;
use crate::usage::Usage;
use anyhow::{bail, Context as _, Result};
use async_trait::async_trait;
use futures_util::{stream, StreamExt};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::Mutex as Turn;
use tokio::time::Instant;

const MAX_NAME: usize = 255;
const MAX_MIME: usize = 191;
const MAX_TEXT: usize = 60_000;
/// Lo que otra réplica cambió se ve, como mucho, con esta demora.
const FRESH: Duration = Duration::from_secs(10);
/// Cuántos servidores se conectan a la vez al arrancar.
const AT_ONCE: usize = 16;

/// Todo lo que se ofrece. No cambia: se reemplaza entero.
#[derive(Default)]
pub struct Listing {
    pub tools: Vec<Arc<Tool>>,
    pub resources: Vec<Arc<Resource>>,
    pub prompts: Vec<Arc<Prompt>>,
    /// Los que se escriben en Kravn. Solo los prendidos.
    pub local_prompts: Vec<Arc<LocalPrompt>>,
}

#[derive(Default)]
struct Cached {
    /// Sube con cada cambio: una lectura que empezó antes no se guarda.
    version: u64,
    listing: Option<(Instant, Arc<Listing>)>,
}

pub struct Registry {
    pub db: Store,
    pub crypto: Encryptor,
    pub settings: Arc<Settings>,
    pub outbound: Arc<Outbound>,
    pub logs: Arc<LogStore>,
    pub metrics: Arc<Metrics>,
    pub plugins: Arc<Plugins>,
    pub oauth: Arc<UpstreamOAuth>,
    pub events: Arc<Events>,
    pub audit: Arc<Audit>,
    pub usage: Arc<Usage>,
    pub allow_stdio: bool,
    pub state: State,
}

#[derive(Default)]
pub struct State {
    live: Mutex<HashMap<String, Arc<dyn Upstream>>>,
    /// El turno de cada servidor, con el momento en que terminó el último intento.
    turns: Mutex<HashMap<String, Arc<Turn<Option<Instant>>>>>,
    cached: Mutex<Cached>,
    reconciling: Turn<()>,
}

/// Lo que se le pide a un servidor.
enum Ask<'a> {
    Tool(&'a str, &'a Args, &'a Call),
    Resource(&'a str),
    Prompt(&'a str, &'a Args),
}

/// Una instancia de un plugin, usada como cualquier otro servidor. Lee su configuración en cada pedido: un
/// cambio vale desde el siguiente.
struct Instance {
    plugins: Arc<Plugins>,
    kind: String,
    server_id: String,
}

#[async_trait]
impl Upstream for Instance {
    async fn tools(&self) -> Result<Vec<Value>> {
        let (server, config) = self.plugins.instance(&self.kind, &self.server_id).await?;
        server.tools(&config).await
    }
    async fn resources(&self) -> Result<Vec<Value>> {
        let (server, config) = self.plugins.instance(&self.kind, &self.server_id).await?;
        server.resources(&config).await
    }
    async fn prompts(&self) -> Result<Vec<Value>> {
        let (server, config) = self.plugins.instance(&self.kind, &self.server_id).await?;
        server.prompts(&config).await
    }
    async fn call(&self, tool: &str, args: &Args, call: &Call) -> Result<Value> {
        let (server, config) = self.plugins.instance(&self.kind, &self.server_id).await?;
        let result = server.call(tool, args, &config, call).await?;
        Ok(serde_json::to_value(result)?)
    }
    async fn read(&self, uri: &str) -> Result<Value> {
        let (server, config) = self.plugins.instance(&self.kind, &self.server_id).await?;
        server.read(uri, &config).await
    }
    async fn prompt(&self, name: &str, args: &Args) -> Result<Value> {
        let (server, config) = self.plugins.instance(&self.kind, &self.server_id).await?;
        server.prompt(name, args, &config).await
    }
}

fn is_storage(error: &anyhow::Error) -> bool {
    error.chain().any(|e| e.is::<sqlx::Error>())
}

/// El error para quien usa Kravn. Uno de la base muestra consultas y columnas: ese queda en el log.
pub fn describe(error: &anyhow::Error) -> String {
    if is_storage(error) {
        tracing::error!(error = %format!("{error:#}"), "a database operation failed");
        return "Internal storage error. See server logs for the technical detail.".into();
    }
    format!("{error:#}")
}

fn session_expired(error: &anyhow::Error) -> bool {
    let http = error.downcast_ref::<HttpError>();
    http.is_some_and(HttpError::session_expired)
}

/// Lo que manda un servidor ajeno, sin lo que la base no acepta.
fn clean(value: &Value, max: usize) -> String {
    let text = value.as_str().unwrap_or_default();
    text.chars().filter(|c| *c != '\0').take(max).collect()
}

/// Uno que no entra se guarda vacío: mejor que cortado por la mitad.
fn fitting(value: &Value, empty: Value) -> Value {
    let right_kind = value.is_object() == empty.is_object() && value.is_array() == empty.is_array();
    if right_kind && value.to_string().len() <= MAX_TEXT {
        value.clone()
    } else {
        empty
    }
}

impl Registry {
    fn limit(&self) -> Duration {
        Duration::from_millis(self.settings.get().mcp.request_timeout_ms)
    }

    // ─── Lo que se ofrece ────────────────────────────────────────────────────────────────────────

    /// Algo cambió: lo guardado en memoria no sirve más, y las pantallas abiertas se enteran.
    pub fn changed(&self) {
        let cached = &self.state.cached;
        let mut cached = cached.lock().unwrap_or_else(PoisonError::into_inner);
        cached.version += 1;
        cached.listing = None;
        drop(cached);
        self.events.fire(Change::Registry);
    }

    pub async fn listing(&self) -> Result<Arc<Listing>> {
        let cached = || {
            let cached = &self.state.cached;
            cached.lock().unwrap_or_else(PoisonError::into_inner)
        };
        let version = {
            let cached = cached();
            if let Some((at, listing)) = &cached.listing {
                if at.elapsed() < FRESH {
                    return Ok(listing.clone());
                }
            }
            cached.version
        };
        let (tools, resources, prompts, local) = tokio::try_join!(
            catalog::tools(&self.db),
            catalog::resources(&self.db),
            catalog::prompts(&self.db),
            prompts::list(&self.db),
        )?;
        let shared = |tools: Vec<Tool>| tools.into_iter().map(Arc::new).collect();
        let listing = Arc::new(Listing {
            tools: shared(tools),
            resources: resources.into_iter().map(Arc::new).collect(),
            prompts: prompts.into_iter().map(Arc::new).collect(),
            local_prompts: local
                .into_iter()
                .filter(|p| p.enabled)
                .map(Arc::new)
                .collect(),
        });
        let mut cached = cached();
        if cached.version == version {
            cached.listing = Some((Instant::now(), listing.clone()));
        }
        Ok(listing)
    }

    // ─── Alta, cambio y baja ─────────────────────────────────────────────────────────────────────

    async fn slug(&self, name: &str, own: Option<&str>) -> Result<String> {
        free_slug(&self.db, "servers", name, own).await
    }

    async fn store(&self, mut server: Server, secrets: Secrets) -> Result<Server> {
        // Otro alta puede ganarle el nombre corto.
        for _ in 0..5 {
            server.slug = self.slug(&server.name, None).await?;
            match servers::create(&self.db, &server, &secrets).await {
                Err(error) if is_duplicate(&error) => {}
                done => return done,
            }
        }
        bail!("Could not find a free name for this server. Try again.")
    }

    fn seal(&self, secret: Option<&str>) -> Result<String> {
        match secret {
            None | Some("") => Ok(String::new()),
            Some(secret) => self.crypto.encrypt(secret),
        }
    }

    pub async fn create(self: &Arc<Self>, new: ServerFields) -> Result<Server> {
        let transport = new.transport.unwrap_or_default();
        if transport == "plugin" {
            bail!("Plugin-backed servers are managed from the Plugins page, not created here.");
        }
        let url = new.url.unwrap_or_default();
        if transport != "stdio" {
            self.outbound.check(&url, false)?;
        }
        let auth_type = new.auth_type.unwrap_or_default();
        let secrets = Secrets {
            auth_value: match auth_type.as_str() {
                "none" => String::new(),
                _ => self.seal(new.auth_value.as_deref())?,
            },
            tls_client_key: self.seal(new.tls_client_key.as_deref())?,
            plugin_config: String::new(),
        };
        let server = Server {
            id: new_id(),
            name: new.name.unwrap_or_default(),
            description: new.description.unwrap_or_default(),
            transport,
            url,
            command: new.command.unwrap_or_default(),
            args: new.args.unwrap_or_default(),
            env: new.env.unwrap_or_default(),
            headers: new.headers.unwrap_or_default(),
            auth_type,
            tls_ca: new.tls_ca.unwrap_or_default(),
            tls_client_cert: new.tls_client_cert.unwrap_or_default(),
            enabled: new.enabled.unwrap_or(true),
            ..Server::default()
        };
        let server = self.store(server, secrets).await?;
        let message = format!("Server \"{}\" registered", server.name);
        self.log(Level::Info, message, &server.id);
        self.changed();
        if server.enabled {
            self.sync_later(&server.id);
        }
        Ok(server)
    }

    /// Otra instancia de una integración incluida, con sus propias credenciales.
    pub async fn create_instance(
        self: &Arc<Self>,
        kind: &str,
        name: &str,
        config: Config,
    ) -> Result<Server> {
        if !self.plugins.server_types().contains(kind) {
            bail!("Unknown plugin type '{kind}'.");
        }
        let id = new_id();
        let secrets = Secrets {
            plugin_config: self.plugins.seal_instance(kind, &id, config).await?,
            ..Secrets::default()
        };
        let server = Server {
            name: name.to_owned(),
            ..instance(&id, kind)
        };
        let server = self.store(server, secrets).await?;
        let message = format!("Plugin instance \"{name}\" ({kind}) created");
        self.log(Level::Info, message, &id);
        self.changed();
        self.sync_later(&id);
        Ok(server)
    }

    async fn plugin_server(&self, id: &str) -> Result<Option<Server>> {
        let server = servers::by_id(&self.db, id).await?;
        Ok(server.filter(|s| s.transport == "plugin"))
    }

    pub async fn configure_instance(
        self: &Arc<Self>,
        id: &str,
        config: Config,
    ) -> Result<Option<Server>> {
        let Some(server) = self.plugin_server(id).await? else {
            return Ok(None);
        };
        let config = self.plugins.seal_instance(&server.command, id, config);
        let config = config.await?;
        let changes = vec![("plugin_config", config.into())];
        self.db.update("servers", id, changes).await?;
        self.sync_later(id);
        Ok(Some(server))
    }

    pub async fn show_instance(&self, id: &str) -> Result<Option<(Config, Map<String, Value>)>> {
        let Some(server) = self.plugin_server(id).await? else {
            return Ok(None);
        };
        let shown = self.plugins.show_instance(&server.command, id).await?;
        Ok(Some(shown))
    }

    pub async fn update(
        self: &Arc<Self>,
        id: &str,
        mut new: ServerFields,
    ) -> Result<Option<Server>> {
        let Some(before) = servers::by_id(&self.db, id).await? else {
            return Ok(None);
        };
        let transport = new.transport.as_deref().unwrap_or(&before.transport);
        if (transport == "plugin") != (before.transport == "plugin") {
            bail!("Plugin-backed servers are managed from the Plugins page, not created here.");
        }
        if let Some(url) = new.url.as_deref().filter(|url| !url.is_empty()) {
            if transport != "stdio" {
                self.outbound.check(url, false)?;
            }
        }
        if before.transport == "plugin" {
            // `command` es el tipo de la integración: con otro, sus secretos dejarían de serlo.
            let same = new.command.as_ref().is_none_or(|v| *v == before.command)
                && new.url.as_ref().is_none_or(|v| *v == before.url)
                && new.args.as_ref().is_none_or(|v| *v == before.args)
                && new.env.as_ref().is_none_or(|v| *v == before.env);
            if !same {
                bail!("A plugin-backed server has no command, args, env or url. Change it in its plugin configuration.");
            }
        }
        if let Some(env) = &mut new.env {
            servers::restore(env, &before.env)?;
        }
        let keeps_header = match &mut new.headers {
            Some(headers) => servers::restore(headers, &before.headers)?,
            None => servers::has_secrets(&before.headers),
        };
        let mut changes: Vec<(&'static str, Param)> = Vec::new();
        // Una credencial guardada no se manda a otro servidor: quien edita podría poner el suyo y llevársela.
        let moved = new.url.as_deref();
        let moved = moved.is_some_and(|url| origin_of(url) != origin_of(&before.url));
        let auth_type = new.auth_type.as_deref().unwrap_or(&before.auth_type);
        let in_use = matches!(auth_type, "bearer" | "basic");
        let auth_value = match (new.auth_type.as_deref(), &new.auth_value) {
            (Some("none"), _) => Some(String::new()),
            (_, Some(secret)) => Some(self.seal(Some(secret))?),
            _ if moved && !in_use => Some(String::new()),
            _ => None,
        };
        if moved && (keeps_header || before.auth_value_set && auth_value.is_none()) {
            bail!("This change points the server to a different address. Enter its credential again (authValue, and any hidden header) to save it.");
        }
        // La clave no se devuelve nunca: vacía quiere decir que sigue la que estaba.
        let tls_key = new.tls_client_key.as_deref().filter(|key| !key.is_empty());
        let tls_key = tls_key.map(|key| self.crypto.encrypt(key)).transpose()?;
        let texts = [
            ("description", new.description),
            ("transport", new.transport),
            ("url", new.url),
            ("command", new.command),
            ("args", new.args.map(|v| json!(v).to_string())),
            ("env", new.env.map(|v| json!(v).to_string())),
            ("headers", new.headers.map(|v| json!(v).to_string())),
            ("auth_type", new.auth_type),
            ("auth_value", auth_value),
            ("tls_ca", new.tls_ca),
            ("tls_client_cert", new.tls_client_cert),
            ("tls_client_key", tls_key),
        ];
        for (column, value) in texts {
            changes.extend(value.map(|value| (column, value.into())));
        }
        if let Some(enabled) = new.enabled {
            changes.push(("enabled", i64::from(enabled).into()));
        }
        if let Some(name) = &new.name {
            let slug = self.slug(name, Some(id)).await?;
            servers::rename(&self.db, id, name, &slug).await?;
        }
        self.db.update("servers", id, changes).await?;
        let Some(server) = servers::by_id(&self.db, id).await? else {
            return Ok(None);
        };
        if server.enabled {
            self.changed();
            self.sync_later(id);
            return Ok(Some(server));
        }
        self.disconnect(id).await;
        servers::set_status(&self.db, id, "disabled", "").await?;
        self.changed();
        servers::by_id(&self.db, id).await
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        // Primero la base: una sincronización en curso ve que ya no está, y limpia lo suyo.
        servers::delete(&self.db, id).await?;
        self.disconnect(id).await;
        let turns = &self.state.turns;
        let mut turns = turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.remove(id);
        drop(turns);
        self.log(Level::Info, "Server removed".into(), id);
        self.changed();
        Ok(())
    }

    fn log(&self, level: Level, message: String, server_id: &str) {
        self.logs
            .add(level, message, Some(json!({ "id": server_id })));
    }

    // ─── Conexión y catálogo ─────────────────────────────────────────────────────────────────────

    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<dyn Upstream>>> {
        let live = &self.state.live;
        live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// La conexión, si está y sirve.
    fn connected(&self, id: &str) -> Option<Arc<dyn Upstream>> {
        self.live().get(id).filter(|c| !c.closed()).cloned()
    }

    fn turn(&self, id: &str) -> Arc<Turn<Option<Instant>>> {
        let turns = &self.state.turns;
        let mut turns = turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.entry(id.to_owned()).or_default().clone()
    }

    fn count(&self) {
        let connected = self.live().len();
        self.metrics.upstream_connected.set(&[], connected as f64);
    }

    async fn disconnect(&self, id: &str) {
        let old = self.live().remove(id);
        self.count();
        if let Some(old) = old {
            old.close().await;
        }
    }

    pub async fn disconnect_all(&self) {
        let all: Vec<_> = self.live().drain().map(|(_, client)| client).collect();
        let all = all.iter().map(|client| client.close());
        futures_util::future::join_all(all).await;
    }

    /// Abre una conexión nueva y la deja en el lugar de la anterior.
    async fn open(&self, server: &Server) -> Result<Arc<dyn Upstream>> {
        let client: Arc<dyn Upstream> = if server.transport == "plugin" {
            Arc::new(Instance {
                plugins: self.plugins.clone(),
                kind: server.command.clone(),
                server_id: server.id.clone(),
            })
        } else {
            if server.transport == "stdio" && !self.allow_stdio {
                bail!("Local (stdio) MCP servers are disabled on this deployment.");
            }
            let secrets = servers::secrets(&self.db, &server.id).await?;
            let auth = match server.auth_type.as_str() {
                "oauth" => self.oauth.access_token(server).await?,
                _ => self.crypto.decrypt(&secrets.auth_value)?,
            };
            let some = |text: &str| Some(text.to_owned()).filter(|t| !t.is_empty());
            let tls = Tls {
                ca: some(&server.tls_ca),
                cert: some(&server.tls_client_cert),
                key: some(&self.crypto.decrypt(&secrets.tls_client_key)?),
            };
            connect(&self.outbound, server, &auth, tls, self.limit()).await?
        };
        tracing::info!(
            server = server.name,
            transport = server.transport,
            "connected to an upstream server"
        );
        let old = self.live().insert(server.id.clone(), client.clone());
        self.count();
        if let Some(old) = old {
            old.close().await;
        }
        Ok(client)
    }

    /// Sin esperar: el panel se entera por los avisos.
    pub fn sync_later(self: &Arc<Self>, id: &str) {
        let (registry, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            if let Err(error) = registry.sync(&id).await {
                tracing::error!(server = id, error = %format!("{error:#}"), "cannot sync a server");
            }
        });
    }

    /// Se conecta de nuevo y actualiza el catálogo. Lo que falle queda en el estado del servidor.
    pub async fn sync(&self, id: &str) -> Result<Option<Server>> {
        let turn = self.turn(id);
        let mut turn = turn.lock().await;
        let done = self.sync_now(id).await;
        *turn = Some(Instant::now());
        done
    }

    async fn sync_now(&self, id: &str) -> Result<Option<Server>> {
        let Some(server) = servers::by_id(&self.db, id).await? else {
            return Ok(None);
        };
        if !server.enabled {
            return Ok(Some(server));
        }
        servers::set_status(&self.db, id, "connecting", "").await?;
        let done = async {
            self.disconnect(id).await;
            let client = self.open(&server).await?;
            self.store_catalog(&server, client.as_ref()).await
        };
        let done = done.await;

        // Mientras tanto lo pudieron borrar o apagar.
        let Some(now) = servers::by_id(&self.db, id).await? else {
            self.disconnect(id).await;
            servers::delete(&self.db, id).await?;
            return Ok(None);
        };
        if !now.enabled {
            self.disconnect(id).await;
            return Ok(Some(now));
        }
        match done {
            Ok(()) => {
                servers::set_status(&self.db, id, "online", "").await?;
                let message = format!("Synced catalog from \"{}\"", server.name);
                self.log(Level::Info, message, id);
            }
            Err(error) => {
                let detail = format!("{error:#}");
                tracing::warn!(
                    server = server.name,
                    error = detail,
                    "upstream connect/sync failed"
                );
                let shown = if is_storage(&error) {
                    "Connected, but the server's catalog could not be stored (a catalog value exceeded a storage limit). See server logs for the technical detail.".into()
                } else {
                    detail
                };
                servers::set_status(&self.db, id, "error", &shown).await?;
                let message = format!("Failed to connect to \"{}\": {shown}", server.name);
                self.log(Level::Error, message, id);
            }
        }
        self.changed();
        servers::by_id(&self.db, id).await
    }

    async fn store_catalog(&self, server: &Server, client: &dyn Upstream) -> Result<()> {
        let limit = self.limit();
        let tools = within(limit, "listTools", client.tools()).await?;
        let resources = within(limit, "listResources", client.resources()).await;
        let prompts = within(limit, "listPrompts", client.prompts()).await;
        // Hay servidores que anuncian recursos o prompts y después no los saben listar.
        let optional = |kind: &str, listed: Result<Vec<Value>>| {
            listed.unwrap_or_else(|error| {
                let error = format!("{error:#}");
                tracing::warn!(server = server.name, kind, error, "cannot list; using none");
                Vec::new()
            })
        };
        let resources = optional("resources", resources);
        let prompts = optional("prompts", prompts);

        let mut skipped = 0;
        let mut seen = HashSet::new();
        // Lo que no tiene nombre no se puede pedir, y con el mismo nombre no se sabría cuál es.
        let mut key = |prefix: &str, value: &Value| -> Option<String> {
            let key = value.as_str().filter(|key| !key.is_empty());
            let id = key.map(|key| stable_id(prefix, &server.id, key));
            let id = id.filter(|id| seen.insert(id.clone()));
            skipped += usize::from(id.is_none());
            id
        };
        let mut catalog = Catalog {
            tools: Vec::new(),
            resources: Vec::new(),
            prompts: Vec::new(),
        };
        for tool in &tools {
            let Some(id) = key("tl", &tool["name"]) else {
                continue;
            };
            catalog.tools.push(NewTool {
                id,
                name: clean(&tool["name"], MAX_NAME),
                description: clean(&tool["description"], MAX_TEXT),
                input_schema: fitting(&tool["inputSchema"], json!({})),
            });
        }
        for resource in &resources {
            let Some(id) = key("rs", &resource["uri"]) else {
                continue;
            };
            catalog.resources.push(NewResource {
                id,
                uri: clean(&resource["uri"], MAX_TEXT),
                name: clean(&resource["name"], MAX_NAME),
                description: clean(&resource["description"], MAX_TEXT),
                mime_type: clean(&resource["mimeType"], MAX_MIME),
            });
        }
        for prompt in &prompts {
            let Some(id) = key("pr", &prompt["name"]) else {
                continue;
            };
            catalog.prompts.push(NewPrompt {
                id,
                name: clean(&prompt["name"], MAX_NAME),
                description: clean(&prompt["description"], MAX_TEXT),
                arguments: fitting(&prompt["arguments"], json!([])),
            });
        }
        if skipped > 0 {
            let name = &server.name;
            let message = format!("Synced \"{name}\" but {skipped} catalog item(s) had no name or a repeated one and were skipped");
            self.log(Level::Warn, message, &server.id);
        }
        self.pin(server, &mut catalog.tools).await?;
        catalog::replace(&self.db, &server.id, &catalog).await
    }

    // ─── Definiciones que cambian ────────────────────────────────────────────────────────────────

    /// Compara cada herramienta con la definición que se aprobó, y saca las que cambiaron si está puesto así.
    /// Es la defensa contra un servidor que se porta bien hasta que se lo aprueba.
    async fn pin(&self, server: &Server, tools: &mut Vec<NewTool>) -> Result<()> {
        let mode = self.settings.get().governance.tool_pinning.clone();
        if mode == "off" {
            return Ok(());
        }
        let enforce = mode == "enforce";
        let known = fingerprints::of_server(&self.db, &server.id).await?;
        // Por el identificador, que es lo que guardan los endpoints: con otro nombre que dé el mismo, sigue
        // siendo la que se aprobó.
        let known = known
            .iter()
            .filter_map(|f| Some((f.tool_id.as_deref()?, f)));
        let known: HashMap<_, _> = known.collect();
        let mut changed = HashSet::new();
        for tool in tools.iter() {
            let before = known.get(tool.id.as_str());
            let name = fingerprints::short_name(&tool.name);
            let approved_name = before.map_or(&name, |before| &before.tool_name);
            let (description, schema) = (&tool.description, &tool.input_schema);
            let hash = definition::hash_against(approved_name, &name, description, schema);
            let schema = schema.to_string();
            let now = fingerprints::Definition {
                tool: &name,
                hash: &hash,
                description,
                schema: &schema,
            };
            let Some(before) = before else {
                fingerprints::first_seen(&self.db, &tool.id, &server.id, &now).await?;
                continue;
            };
            let id = &before.id;
            if before.approved_hash == hash {
                if before.status == "changed" {
                    fingerprints::reverted(&self.db, id).await?;
                }
                if before.approved_schema.is_none() {
                    fingerprints::complete(&self.db, id, &now).await?;
                }
                continue;
            }
            changed.insert(tool.id.clone());
            let told = before.pending_hash.as_ref() == Some(&hash);
            if !told || before.pending_schema.is_none() {
                fingerprints::mark_changed(&self.db, before, &now).await?;
            }
            // Se avisa una vez por cada definición nueva.
            if told {
                continue;
            }
            self.audit
                .record(Event {
                    category: "system",
                    action: "mcp.tool.definition_changed".into(),
                    failed: true,
                    resource_type: Some("tool".into()),
                    resource_id: Some(id.clone()),
                    details: json!({
                        "server": server.name, "serverId": server.id, "tool": tool.name, "mode": mode,
                        "approvedBy": before.approved_by, "approvedAt": before.approved_at,
                        "oldHash": before.approved_hash, "newHash": hash, "quarantined": enforce,
                    }),
                    ..Event::default()
                })
                .await;
        }
        if enforce && !changed.is_empty() {
            tools.retain(|tool| !changed.contains(&tool.id));
            let message = format!(
                "Quarantined {} tool(s) on \"{}\" whose definition changed since approval — review under Tool changes.",
                changed.len(),
                server.name
            );
            self.log(Level::Warn, message, &server.id);
        }
        Ok(())
    }

    /// `seen` es el hash de la definición que tenía adelante quien aprueba.
    pub async fn approve_definition(
        &self,
        id: &str,
        seen: Option<&str>,
        user: &AuthUser,
    ) -> Result<()> {
        const AGAIN: &str =
            "The tool changed again while you were approving it. Review the new definition.";
        let pending = fingerprints::by_id(&self.db, id).await?;
        let pending = pending.filter(|f| f.status == "changed");
        let Some((change, hash)) = pending.and_then(|f| Some((f.clone(), f.pending_hash?))) else {
            bail!("No pending tool change to approve.");
        };
        if seen.is_some_and(|seen| seen != hash) {
            bail!(AGAIN);
        }
        if !fingerprints::approve(&self.db, id, &hash, &user.email).await? {
            bail!(AGAIN);
        }
        self.audit
            .record(Event {
                category: "config",
                action: "mcp.tool.definition_approved".into(),
                actor: Some(user),
                resource_type: Some("tool".into()),
                resource_id: Some(id.into()),
                details: json!({ "serverId": change.server_id, "tool": change.tool_name, "newHash": hash }),
                ..Event::default()
            })
            .await;
        self.sync(&change.server_id).await?;
        Ok(())
    }

    // ─── Uso ─────────────────────────────────────────────────────────────────────────────────────

    /// La conexión con un servidor. Si no hay, la abre: quienes esperan comparten ese intento.
    async fn client(&self, id: &str) -> Result<Arc<dyn Upstream>> {
        const DOWN: &str = "Upstream server is not reachable.";
        if let Some(client) = self.connected(id) {
            return Ok(client);
        }
        let asked = Instant::now();
        let turn = self.turn(id);
        let mut turn = turn.lock().await;
        if let Some(client) = self.connected(id) {
            return Ok(client);
        }
        if turn.is_some_and(|finished| finished > asked) {
            bail!(DOWN);
        }
        let done = self.sync_now(id).await;
        *turn = Some(Instant::now());
        done?;
        self.connected(id).context(DOWN)
    }

    /// El servidor ya no conoce nuestra sesión: hay que empezar otra. Los pedidos que fallan juntos comparten
    /// la conexión nueva.
    async fn renew(&self, id: &str, old: &Arc<dyn Upstream>) -> Result<Arc<dyn Upstream>> {
        let turn = self.turn(id);
        let mut turn = turn.lock().await;
        if let Some(client) = self.connected(id).filter(|now| !Arc::ptr_eq(now, old)) {
            return Ok(client);
        }
        let server = servers::by_id(&self.db, id).await?;
        let server = server.filter(|s| s.enabled);
        let server = server.context("Upstream server is not reachable.")?;
        let message = format!(
            "Upstream session for \"{}\" expired; reconnecting",
            server.name
        );
        self.log(Level::Warn, message, id);
        let client = self.open(&server).await;
        *turn = Some(Instant::now());
        client
    }

    async fn send(&self, client: &dyn Upstream, ask: &Ask<'_>) -> Result<Value> {
        let limit = self.limit();
        match *ask {
            Ask::Tool(tool, args, call) => {
                let label = format!("callTool {tool}");
                within(limit, &label, client.call(tool, args, call)).await
            }
            Ask::Resource(uri) => {
                let label = format!("readResource {uri}");
                within(limit, &label, client.read(uri)).await
            }
            Ask::Prompt(name, args) => {
                let label = format!("getPrompt {name}");
                within(limit, &label, client.prompt(name, args)).await
            }
        }
    }

    /// Repite el pedido una sola vez, y solo si es seguro que no se llegó a ejecutar: el servidor rechazó la
    /// sesión, o la conexión se cerró porque otro pedido la estaba renovando.
    async fn ask(&self, server_id: &str, client: Arc<dyn Upstream>, ask: Ask<'_>) -> Result<Value> {
        match self.send(client.as_ref(), &ask).await {
            Err(error) if session_expired(&error) => {
                let fresh = self.renew(server_id, &client).await?;
                self.send(fresh.as_ref(), &ask).await
            }
            done => done,
        }
    }

    pub async fn read(
        &self,
        server_id: &str,
        uri: &str,
        user: Option<&AuthUser>,
        endpoint: Option<&str>,
    ) -> Result<Value> {
        let client = self.client(server_id).await?;
        let actor = user.map(Actor::from);
        let mut context = Context {
            server: server_id,
            item: uri,
            actor: actor.as_ref(),
            endpoint,
        };
        let changed = self.plugins.run(Point::ResourceRead, uri.into(), &context);
        let changed = changed.await?;
        let uri = changed.as_str().unwrap_or(uri);
        let result = self.ask(server_id, client, Ask::Resource(uri)).await?;
        context.item = uri;
        self.plugins
            .run(Point::ResourceResult, result, &context)
            .await
    }

    pub async fn prompt(
        &self,
        server_id: &str,
        name: &str,
        args: Args,
        user: Option<&AuthUser>,
        endpoint: Option<&str>,
    ) -> Result<Value> {
        let client = self.client(server_id).await?;
        let actor = user.map(Actor::from);
        let context = Context {
            server: server_id,
            item: name,
            actor: actor.as_ref(),
            endpoint,
        };
        let args = self.plugins.run(Point::PromptGet, args.into(), &context);
        let args = object(args.await?)?;
        let result = self
            .ask(server_id, client, Ask::Prompt(name, &args))
            .await?;
        self.plugins
            .run(Point::PromptResult, result, &context)
            .await
    }

    /// Llama a una herramienta. `call.mcp_endpoint_id` tiene que venir siempre que se llegó por un endpoint:
    /// de ahí salen sus propios controles.
    pub async fn invoke(
        &self,
        tool_id: &str,
        args: Args,
        user: Option<&AuthUser>,
        mut call: Call,
    ) -> Result<Value> {
        let tool = catalog::tool_by_id(&self.db, tool_id).await?;
        let Some(tool) = tool.filter(|t| t.enabled) else {
            bail!("Tool not found or disabled.");
        };
        call.actor = user.map(Actor::from);
        let labels = [tool.server_id.as_str(), tool.name.as_str()];
        let context = json!({ "server": tool.server_id });
        let done = otel::span(
            || format!("mcp.tool {}", tool.name),
            || {
                let mut about = vec![
                    ("mcp.tool.name", tool.name.as_str().into()),
                    ("mcp.server.id", tool.server_id.as_str().into()),
                ];
                let endpoint = call.mcp_endpoint_id.as_deref();
                about.extend(endpoint.map(|id| ("mcp.endpoint.id", id.into())));
                about
            },
            self.run_tool(&tool, args.clone(), user, &call),
        )
        .await;
        let error = match &done {
            Ok(_) => {
                self.metrics.tool_calls.add(&labels, 1.0);
                let message = format!("Tool \"{}\" invoked", tool.name);
                self.logs.add(Level::Info, message, Some(context));
                None
            }
            Err(error) => {
                let error = describe(error);
                self.metrics.tool_errors.add(&labels, 1.0);
                let message = format!("Tool \"{}\" failed: {error}", tool.name);
                self.logs.add(Level::Error, message, Some(context));
                Some(error)
            }
        };
        let mut details = json!({ "server": tool.server_id });
        let mut add = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                details[key] = value;
            }
        };
        add("endpoint", call.mcp_endpoint_id.map(Value::from));
        add("model", call.model.map(Value::from));
        add("client", call.client_label.map(Value::from));
        add("args", Some(args.into()));
        add("error", error.clone().map(Value::from));
        self.audit
            .record(Event {
                category: "tool",
                action: "mcp.tool.call".into(),
                actor: user,
                resource_type: Some("tool".into()),
                resource_id: Some(tool.name),
                failed: error.is_some(),
                details,
                ..Event::default()
            })
            .await;
        done
    }

    async fn run_tool(
        &self,
        tool: &Tool,
        args: Args,
        user: Option<&AuthUser>,
        call: &Call,
    ) -> Result<Value> {
        let client = self.client(&tool.server_id).await?;
        self.usage.check_calls().await?;
        let context = Context {
            server: &tool.server_id,
            item: &tool.name,
            actor: call.actor.as_ref(),
            endpoint: call.mcp_endpoint_id.as_deref(),
        };
        let args = self.plugins.run(Point::ToolCall, args.into(), &context);
        let args = object(args.await?)?;
        let result = self
            .ask(&tool.server_id, client, Ask::Tool(&tool.name, &args, call))
            .await?;
        // Ya se usó, aunque un gancho después cambie la respuesta.
        self.usage.count_call(user, context.endpoint).await;
        self.plugins.run(Point::ToolResult, result, &context).await
    }

    // ─── Servidores de los plugins ───────────────────────────────────────────────────────────────

    /// Se prendió, se apagó o se instaló un plugin. Lo que se apagó ya no está cuando esto termina; lo que se prendió
    /// se conecta de fondo.
    pub async fn plugins_changed(self: &Arc<Self>) -> Result<()> {
        let dropped = self.drop_unwanted().await;
        self.changed();
        let registry = self.clone();
        tokio::spawn(async move {
            if let Err(error) = registry.reconcile().await {
                tracing::warn!(error = %format!("{error:#}"), "plugin-server sync failed");
            }
        });
        dropped
    }

    async fn drop_unwanted(&self) -> Result<()> {
        let types = self.plugins.server_types();
        let wanted = self.plugins.default_servers();
        for server in servers::list(&self.db).await? {
            let kind = &server.command;
            let own = server.id == default_id(kind);
            let unwanted = own && wanted.iter().all(|(id, _)| id != kind);
            if server.transport == "plugin" && (!types.contains(kind) || unwanted) {
                self.delete(&server.id).await?;
            }
        }
        Ok(())
    }

    /// Deja un servidor por cada integración prendida. Los que creó alguien se quedan mientras su tipo exista.
    async fn reconcile(&self) -> Result<()> {
        let _turn = self.state.reconciling.lock().await;
        self.drop_unwanted().await?;
        let wanted = self.plugins.default_servers();
        for (kind, name) in &wanted {
            let id = default_id(kind);
            let Some(before) = servers::by_id(&self.db, &id).await? else {
                let server = Server {
                    name: name.clone(),
                    slug: format!("plugin-{kind}"),
                    ..instance(&id, kind)
                };
                match servers::create(&self.db, &server, &Secrets::default()).await {
                    // Otra réplica lo creó recién.
                    Err(error) if is_duplicate(&error) => {}
                    done => drop(done?),
                }
                continue;
            };
            if before.name != *name {
                servers::rename(&self.db, &id, name, &before.slug).await?;
            }
            let changes = vec![("description", PROVIDED.into()), ("enabled", 1i64.into())];
            self.db.update("servers", &id, changes).await?;
        }
        let ids = wanted.iter().map(|(kind, _)| default_id(kind)).collect();
        self.sync_each(ids).await;
        Ok(())
    }

    async fn sync_each(&self, ids: Vec<String>) {
        stream::iter(ids)
            .for_each_concurrent(AT_ONCE, |id| async move {
                if let Err(error) = self.sync(&id).await {
                    tracing::warn!(server = id, error = %format!("{error:#}"), "cannot sync a server");
                }
            })
            .await;
    }

    /// Conecta todo lo que esté prendido, al arrancar.
    pub async fn sync_all(&self) -> Result<()> {
        self.reconcile().await?;
        let own: HashSet<_> = self.plugins.default_servers().into_iter().collect();
        let own: HashSet<_> = own.iter().map(|(kind, _)| default_id(kind)).collect();
        let rest = servers::list(&self.db).await?;
        let rest = rest
            .into_iter()
            .filter(|s| s.enabled && !own.contains(&s.id))
            .map(|s| s.id);
        self.sync_each(rest.collect()).await;
        Ok(())
    }
}

const PROVIDED: &str = "Provided by Kravn";

fn instance(id: &str, kind: &str) -> Server {
    Server {
        id: id.to_owned(),
        description: PROVIDED.into(),
        transport: "plugin".into(),
        command: kind.to_owned(),
        auth_type: "none".into(),
        enabled: true,
        ..Server::default()
    }
}

/// Los argumentos como los dejaron los ganchos.
pub fn object(args: Value) -> Result<Args> {
    match args {
        Value::Object(args) => Ok(args),
        _ => bail!("A plugin replaced the arguments with something that is not an object."),
    }
}
