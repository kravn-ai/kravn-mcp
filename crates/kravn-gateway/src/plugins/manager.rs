//! Los plugins instalados: los encuentra, los carga y los corre. Espejo de `plugins/manager.ts`.
//!
//! La base manda. El código de un plugin importado vive ahí, así que sobrevive a un reinicio y lo ven todas
//! las réplicas. Los incluidos en Kravn están en el código, y la base solo guarda si están prendidos y su
//! configuración. Un plugin corre solo donde un administrador lo agregó: en la cadena global, que vale para
//! todo, o en la de un endpoint, que corre después.

use super::config::{mask, open, seal};
use super::hooks::{withheld, Context, Hook, Kind, Point, Unchecked, Verdict};
use super::sdk::{Actor, Config, Manifest, Server};
use crate::crypto::Encryptor;
use crate::db::plugins::{self as store, Plugin};
use crate::db::{endpoints, pipeline, servers, Store};
use crate::logstore::{Level, LogStore};
use anyhow::{anyhow, bail, Context as _, Result};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use tokio::sync::Mutex;

/// La cadena que corre para todo el tráfico.
pub const GLOBAL: &str = "global";

/// Un plugin listo para correr.
#[derive(Clone)]
pub enum Code {
    Server(Arc<dyn Server>),
    Hook(Arc<dyn Hook>),
}

impl Code {
    pub fn manifest(&self) -> &Manifest {
        match self {
            Self::Server(server) => &server.definition().manifest,
            Self::Hook(hook) => hook.manifest(),
        }
    }
}

/// Cómo se carga un plugin a partir de su código.
#[async_trait]
pub trait Loader: Send + Sync {
    async fn load(&self, source: &str) -> Result<Code>;
}

/// Un gancho frenó el pedido. El texto es para quien lo hizo.
#[derive(Debug)]
pub struct Denied {
    pub plugin: String,
    pub reason: String,
}

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Denied {}

#[derive(Debug, Clone, Serialize)]
pub struct LoadError {
    pub source: String,
    pub error: String,
}

/// Cómo está todo ahora. No cambia: se reemplaza entero, y lo que está en curso sigue con el que tenía.
#[derive(Default)]
struct Snapshot {
    plugins: Vec<Plugin>,
    loaded: HashMap<String, Code>,
    /// Los pasos de cada cadena, por alcance y momento.
    chains: HashMap<(String, Point), Vec<(String, bool)>>,
    errors: Vec<LoadError>,
}

impl Snapshot {
    fn plugin(&self, id: &str) -> Option<&Plugin> {
        self.plugins.iter().find(|p| p.manifest.id == id)
    }

    fn hook(&self, id: &str) -> Option<&Arc<dyn Hook>> {
        match self.loaded.get(id)? {
            Code::Hook(hook) => Some(hook),
            Code::Server(_) => None,
        }
    }

    fn server(&self, id: &str) -> Option<&Arc<dyn Server>> {
        match self.loaded.get(id)? {
            Code::Server(server) => Some(server),
            Code::Hook(_) => None,
        }
    }

    fn implements(&self, id: &str, point: Point) -> bool {
        self.hook(id).is_some_and(|h| h.points().contains(&point))
    }

    fn chain(&self, scope: &str, point: Point) -> &[(String, bool)] {
        let chain = self.chains.get(&(scope.to_owned(), point));
        chain.map_or(&[], Vec::as_slice)
    }

    /// Los que corren, en orden: los globales y después los del endpoint. Cada uno, una sola vez.
    fn running(&self, point: Point, endpoint: Option<&str>) -> Vec<(&Plugin, &Arc<dyn Hook>)> {
        let own = endpoint.filter(|_| !point.global_only());
        let own = own.map_or(&[][..], |endpoint| self.chain(endpoint, point));
        let mut seen = HashSet::new();
        self.chain(GLOBAL, point)
            .iter()
            .chain(own)
            .filter(|(id, enabled)| *enabled && seen.insert(id))
            .filter_map(|(id, _)| Some((self.plugin(id)?, self.hook(id)?)))
            .filter(|(plugin, hook)| plugin.enabled && hook.points().contains(&point))
            .collect()
    }
}

pub struct Plugins {
    db: Store,
    crypto: Encryptor,
    logs: Arc<LogStore>,
    /// Una carpeta donde quien desarrolla deja un plugin para que se instale solo.
    inbox: PathBuf,
    native: Vec<Code>,
    examples: &'static [(&'static str, &'static str)],
    loader: Arc<dyn Loader>,
    state: RwLock<Arc<Snapshot>>,
    /// Los cambios van de a uno.
    changing: Mutex<()>,
}

pub struct Parts {
    pub inbox: PathBuf,
    pub native: Vec<Code>,
    /// Nombre y código de los plugins de ejemplo.
    pub examples: &'static [(&'static str, &'static str)],
    pub loader: Arc<dyn Loader>,
}

fn text(error: &anyhow::Error) -> String {
    format!("{error:#}")
}

/// Corre un gancho. Si no pudo mirar el contenido, el contenido no pasa.
async fn check(
    plugin: &Manifest,
    hook: &dyn Hook,
    point: Point,
    content: Value,
    config: &Config,
    context: &Context<'_>,
) -> Result<Verdict> {
    let verdict = hook.run(point, content, config, context).await;
    verdict.or_else(|error| {
        if !error.is::<Unchecked>() {
            return Err(error);
        }
        let (plugin, method, error) = (&plugin.id, point.method(), text(&error));
        tracing::warn!(
            plugin,
            method,
            error,
            "content withheld: it was not checked"
        );
        Ok(withheld(plugin, point, context.item))
    })
}

impl Plugins {
    pub fn new(db: Store, crypto: Encryptor, logs: Arc<LogStore>, parts: Parts) -> Self {
        Self {
            db,
            crypto,
            logs,
            inbox: parts.inbox,
            native: parts.native,
            examples: parts.examples,
            loader: parts.loader,
            state: RwLock::default(),
            changing: Mutex::new(()),
        }
    }

    fn state(&self) -> Arc<Snapshot> {
        self.state.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn is_native(&self, id: &str) -> bool {
        self.native.iter().any(|n| n.manifest().id == id)
    }

    // ─── Instalar y cargar ───────────────────────────────────────────────────────────────────────

    /// Prueba el código y lo guarda. No cambia si está prendido ni su configuración.
    async fn install(&self, source: &str, origin: &str) -> Result<String> {
        let code = self.loader.load(source).await?;
        let manifest = code.manifest();
        // Un importado no puede ocupar el lugar de uno incluido: heredaría sus credenciales.
        if self.is_native(&manifest.id) {
            bail!("'{}' is the id of a built-in plugin.", manifest.id);
        }
        store::install(&self.db, manifest, origin, source, false).await?;
        Ok(manifest.id.clone())
    }

    /// Instala los incluidos y los de la carpeta, y carga todo de nuevo.
    pub async fn scan(&self) -> Result<()> {
        let _turn = self.changing.lock().await;
        self.scan_now().await
    }

    async fn scan_now(&self) -> Result<()> {
        let before = store::list(&self.db).await?;
        let known: HashSet<_> = before.iter().map(|p| p.manifest.id.as_str()).collect();
        let mut errors = Vec::new();

        // Los ejemplos entran en una base nueva. Después solo se actualizan: el que se borró no vuelve.
        for (name, source) in self.examples {
            let id = name.trim_end_matches(".mjs");
            if known.is_empty() || known.contains(id) {
                if let Err(error) = self.install(source, &format!("example:{name}")).await {
                    tracing::warn!(
                        file = name,
                        error = text(&error),
                        "failed to seed an example plugin"
                    );
                }
            }
        }
        for code in &self.native {
            let manifest = code.manifest();
            // Un servidor que anda sin configurar nada arranca prendido. Un gancho cambia lo que pasa: lo
            // prende quien lo necesita.
            let schema = manifest.config_schema.as_ref();
            let needs_config = schema
                .and_then(|s| s["required"].as_array())
                .is_some_and(|r| !r.is_empty());
            let enabled = matches!(code, Code::Server(_))
                && !needs_config
                && manifest.seed_disabled != Some(true);
            store::install(&self.db, manifest, "native", "", enabled).await?;
        }
        for file in self.inbox_files().await {
            let source = tokio::fs::read_to_string(self.inbox.join(&file)).await;
            let installed = match source {
                Ok(source) => self.install(&source, &file).await,
                Err(error) => Err(error.into()),
            };
            if let Err(error) = installed {
                let error = text(&error);
                tracing::warn!(file, error, "failed to ingest an inbox plugin");
                errors.push(LoadError {
                    source: file,
                    error,
                });
            }
        }

        let mut loaded: HashMap<_, _> = self
            .native
            .iter()
            .map(|code| (code.manifest().id.clone(), code.clone()))
            .collect();
        for plugin in store::list(&self.db).await? {
            let id = &plugin.manifest.id;
            if self.is_native(id) {
                continue;
            }
            let code = match plugin.code.as_str() {
                "" => Err(anyhow!("no source stored")),
                source => self.loader.load(source).await,
            };
            match code {
                Ok(code) => {
                    loaded.insert(id.clone(), code);
                    if !plugin.error.is_empty() {
                        store::set_error(&self.db, id, "").await?;
                    }
                }
                Err(error) => {
                    let error = text(&error);
                    tracing::warn!(plugin = id, error, "failed to load a plugin");
                    store::set_error(&self.db, id, &error).await?;
                    let source = match plugin.source.as_str() {
                        "" => id.clone(),
                        source => source.to_owned(),
                    };
                    errors.push(LoadError { source, error });
                }
            }
        }
        tracing::info!(
            loaded = loaded.len(),
            errors = errors.len(),
            "plugin scan complete"
        );
        self.refresh(Some((loaded, errors))).await
    }

    async fn inbox_files(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(mut entries) = tokio::fs::read_dir(&self.inbox).await else {
            return out;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') && (name.ends_with(".mjs") || name.ends_with(".js")) {
                out.push(name);
            }
        }
        out.sort();
        out
    }

    /// Vuelve a leer la base. Lo cargado se conserva, salvo que venga otro.
    async fn refresh(&self, code: Option<(HashMap<String, Code>, Vec<LoadError>)>) -> Result<()> {
        let plugins = store::list(&self.db).await?;
        let mut chains: HashMap<_, Vec<_>> = HashMap::new();
        for step in pipeline::list(&self.db).await? {
            if let Some(point) = Point::named(&step.hook_point) {
                let chain = chains.entry((step.scope, point)).or_default();
                chain.push((step.plugin_id, step.enabled));
            }
        }
        let (loaded, errors) = code.unwrap_or_else(|| {
            let current = self.state();
            (current.loaded.clone(), current.errors.clone())
        });
        let fresh = Arc::new(Snapshot {
            plugins,
            loaded,
            chains,
            errors,
        });
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = fresh;
        Ok(())
    }

    /// Después de un cambio en las cadenas hecho por otro lado, como borrar un endpoint.
    pub async fn reload_chains(&self) -> Result<()> {
        let _turn = self.changing.lock().await;
        self.refresh(None).await
    }

    // ─── Administrar ─────────────────────────────────────────────────────────────────────────────

    pub fn list(&self) -> Value {
        let state = self.state();
        let plugins: Vec<_> = state.plugins.iter().map(|p| view(&state, p)).collect();
        json!({ "plugins": plugins, "loadErrors": state.errors })
    }

    /// Cuántos hay, cuántos están prendidos, y cuántos ganchos entran en cada momento.
    pub fn summary(&self) -> Value {
        let state = self.state();
        let enabled = state.plugins.iter().filter(|p| p.enabled).count();
        let mut hooks: Vec<(&str, usize)> = Vec::new();
        for plugin in &state.plugins {
            let Some(hook) = state.hook(&plugin.manifest.id) else {
                continue;
            };
            for point in hook.points() {
                match hooks.iter_mut().find(|(label, _)| *label == point.label()) {
                    Some((_, count)) => *count += 1,
                    None => hooks.push((point.label(), 1)),
                }
            }
        }
        hooks.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let hooks: Vec<_> = hooks
            .iter()
            .map(|(hook, count)| json!({ "hook": hook, "count": count }))
            .collect();
        json!({ "total": state.plugins.len(), "enabled": enabled, "byHook": hooks })
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.state().plugin(id).is_some_and(|p| p.enabled)
    }

    pub async fn enable(&self, id: &str, enabled: bool) -> Result<()> {
        let _turn = self.changing.lock().await;
        let state = self.state();
        if state.plugin(id).is_none() {
            bail!("Unknown plugin.");
        }
        if enabled && !state.loaded.contains_key(id) {
            bail!("Cannot enable a plugin that failed to load.");
        }
        store::enable(&self.db, id, enabled).await?;
        self.refresh(None).await
    }

    pub async fn configure(&self, id: &str, config: Config) -> Result<()> {
        let _turn = self.changing.lock().await;
        let state = self.state();
        let plugin = state.plugin(id).context("Unknown plugin.")?;
        let config = seal(&self.crypto, &plugin.manifest, config, &plugin.config)?;
        store::configure(&self.db, id, &config).await?;
        self.refresh(None).await
    }

    /// Instala un plugin pegado en el panel.
    pub async fn import(&self, source: &str) -> Result<Value> {
        let _turn = self.changing.lock().await;
        let id = self.install(source, "import").await;
        let id = id.map_err(|e| anyhow!("Plugin failed to load: {}", text(&e)))?;
        self.scan_now().await?;
        let state = self.state();
        let plugin = state.plugin(&id).context("Plugin did not register.")?;
        Ok(view(&state, plugin))
    }

    pub async fn remove(&self, id: &str) -> Result<()> {
        // Volvería a instalarse solo, prendido.
        if self.is_native(id) {
            bail!("Built-in plugins cannot be removed — disable it instead.");
        }
        let _turn = self.changing.lock().await;
        let source = self.state().plugin(id).map(|p| p.source.clone());
        store::delete(&self.db, id).await?;
        // Si el archivo queda en la carpeta, se instala de nuevo.
        let files = self.inbox_files().await;
        if let Some(file) = files.into_iter().find(|f| Some(f) == source.as_ref()) {
            let _ = tokio::fs::remove_file(self.inbox.join(file)).await;
        }
        self.scan_now().await
    }

    // ─── Cadenas ─────────────────────────────────────────────────────────────────────────────────

    /// Las cadenas de un alcance, como las muestra el panel: `global`, o un endpoint con lo que hereda.
    pub fn chains(&self, scope: &str) -> Value {
        let state = self.state();
        let global = scope == GLOBAL;
        let steps = |scope: &str, point: Point| -> Vec<Value> {
            let chain = state.chain(scope, point).iter();
            chain
                .filter(|(id, _)| state.implements(id, point))
                .filter_map(|(id, enabled)| {
                    let plugin = state.plugin(id)?;
                    Some(json!({
                        "pluginId": id,
                        "name": plugin.manifest.name,
                        "description": plugin.manifest.description,
                        "enabled": enabled,
                        "pluginEnabled": plugin.enabled,
                    }))
                })
                .collect()
        };
        let available = |point: Point| -> Vec<Value> {
            let chain = state.chain(scope, point);
            let free = |p: &&Plugin| {
                let id = &p.manifest.id;
                p.enabled && state.implements(id, point) && chain.iter().all(|(used, _)| used != id)
            };
            let free = state.plugins.iter().filter(free);
            free.map(|p| json!({ "pluginId": p.manifest.id, "name": p.manifest.name }))
                .collect()
        };
        let sections: Vec<_> = LIFECYCLE
            .iter()
            .filter_map(|section| {
                let points = section.points.iter().copied();
                let points: Vec<_> = points
                    .filter(|p| global || !p.global_only())
                    .map(|point| {
                        json!({
                            "method": point.method(),
                            "label": point.label(),
                            "kind": point.kind(),
                            "canDeny": point.kind() == Kind::Pre,
                            "steps": steps(scope, point),
                            "inherited": if global { vec![] } else { steps(GLOBAL, point) },
                            "available": available(point),
                        })
                    })
                    .collect();
                (!points.is_empty()).then(|| {
                    json!({ "key": section.key, "label": section.label, "spine": section.spine, "points": points })
                })
            })
            .collect();
        json!({ "scope": scope, "global": global, "scopes": sections })
    }

    /// Cambia una cadena. Queda exactamente la que se manda.
    pub async fn set_chain(
        &self,
        scope: &str,
        point: &str,
        steps: Vec<(String, bool)>,
    ) -> Result<()> {
        let _turn = self.changing.lock().await;
        let point = Point::named(point).context("Unknown hook point.")?;
        if scope != GLOBAL {
            if point.global_only() {
                bail!(
                    "{} runs globally and cannot be overlaid per virtual server.",
                    point.method()
                );
            }
            if endpoints::by_id(&self.db, scope).await?.is_none() {
                bail!("Unknown virtual server.");
            }
        }
        let state = self.state();
        let mut clean: Vec<(String, bool)> = Vec::new();
        for (id, enabled) in steps {
            if clean.iter().any(|(used, _)| *used == id) {
                continue;
            }
            if !state.implements(&id, point) {
                bail!("Plugin '{id}' does not implement {}.", point.method());
            }
            clean.push((id, enabled));
        }
        pipeline::replace(&self.db, scope, point.method(), &clean).await?;
        self.refresh(None).await
    }

    // ─── Correr los ganchos ──────────────────────────────────────────────────────────────────────

    pub fn has(&self, point: Point) -> bool {
        !self.state().running(point, None).is_empty()
    }

    /// Pasa el contenido por la cadena, y lo devuelve como quedó. Falla con `Denied` si un gancho lo frena.
    /// Un gancho que da error se saltea; uno que no pudo mirar el contenido, no.
    pub async fn run(
        &self,
        point: Point,
        mut content: Value,
        context: &Context<'_>,
    ) -> Result<Value> {
        let state = self.state();
        for (plugin, hook) in state.running(point, context.endpoint) {
            let id = &plugin.manifest.id;
            let config = open(&self.crypto, &plugin.manifest, &plugin.config);
            let manifest = &plugin.manifest;
            let verdict = check(manifest, &**hook, point, content.clone(), &config, context);
            match verdict.await {
                Ok(Verdict::Go(changed)) => content = changed,
                Ok(Verdict::Deny(reason)) if point.kind() == Kind::Pre => {
                    let plugin = id.clone();
                    return Err(Denied { plugin, reason }.into());
                }
                Ok(Verdict::Deny(_)) => {}
                Err(error) => {
                    let (error, method) = (text(&error), point.method());
                    tracing::warn!(plugin = id, method, error, "hook failed (skipped)");
                }
            }
        }
        Ok(content)
    }

    /// Prueba una cadena con un contenido de muestra, y dice qué hizo cada paso.
    pub async fn trace(
        &self,
        scope: &str,
        point: &str,
        payload: Value,
        server: Option<String>,
        tool: Option<String>,
    ) -> Result<Value> {
        let point = Point::named(point).context("Unknown hook point.")?;
        let endpoint = Some(scope).filter(|s| *s != GLOBAL);
        if endpoint.is_some() && point.global_only() {
            bail!("{} runs globally, not per virtual server.", point.method());
        }
        let actor = Actor {
            id: "trace".into(),
            email: "trace@local".into(),
            role: "admin".into(),
        };
        let context = Context {
            server: server.as_deref().unwrap_or("sample-server"),
            item: tool.as_deref().unwrap_or("sample-tool"),
            actor: Some(&actor),
            endpoint,
        };
        let (mut content, mut steps, mut denied) = (payload.clone(), Vec::new(), None);
        let state = self.state();
        for (plugin, hook) in state.running(point, endpoint) {
            let id = &plugin.manifest.id;
            let config = open(&self.crypto, &plugin.manifest, &plugin.config);
            let before = content.clone();
            let mut step =
                json!({ "pluginId": id, "name": plugin.manifest.name, "before": before });
            let manifest = &plugin.manifest;
            let verdict = check(manifest, &**hook, point, content.clone(), &config, &context);
            let (after, note) = match verdict.await {
                Ok(Verdict::Go(after)) => (after, None),
                Ok(Verdict::Deny(reason)) => {
                    denied = Some(json!({ "pluginId": id, "reason": reason }));
                    (before, Some(("denied", reason)))
                }
                Err(error) => (before, Some(("error", text(&error)))),
            };
            step["after"] = after.clone();
            // Como texto: también cuenta un cambio de orden.
            let (old, new) = (content.to_string(), after.to_string());
            step["changed"] = (new != old).into();
            if let Some((name, note)) = note {
                step[name] = note.into();
            }
            steps.push(step);
            content = after;
            if denied.is_some() {
                break;
            }
        }
        let mut result = json!({
            "hookPoint": point.method(),
            "kind": point.kind(),
            "input": payload,
            "output": content,
            "steps": steps,
        });
        if let Some(denied) = denied {
            result["denied"] = denied;
        }
        Ok(result)
    }

    // ─── Servidores MCP ──────────────────────────────────────────────────────────────────────────

    /// Todos los tipos de los que se puede crear una instancia, estén prendidos o no.
    pub fn server_types(&self) -> HashSet<String> {
        let state = self.state();
        let plugins = state.plugins.iter().map(|p| &p.manifest);
        // También uno que hoy no carga: si no, se perderían sus instancias con sus credenciales.
        plugins
            .filter(|m| m.kind == "mcp-server")
            .map(|m| m.id.clone())
            .collect()
    }

    /// Los que tienen una instancia propia sin que nadie la cree: identificador y nombre. No están los que
    /// no sirven hasta que se los configura.
    pub fn default_servers(&self) -> Vec<(String, String)> {
        let state = self.state();
        let plugins = state.plugins.iter();
        plugins
            .filter(|p| p.enabled && p.manifest.seed_disabled != Some(true))
            .filter(|p| state.server(&p.manifest.id).is_some())
            .map(|p| (p.manifest.id.clone(), p.manifest.name.clone()))
            .collect()
    }

    /// El plugin de una instancia y su configuración, lista para usar.
    pub async fn instance(&self, kind: &str, server_id: &str) -> Result<(Arc<dyn Server>, Config)> {
        let state = self.state();
        let (plugin, server) = state
            .plugin(kind)
            .zip(state.server(kind))
            .with_context(|| format!("plugin server '{kind}' is not available"))?;
        if server_id == default_id(kind) && !plugin.enabled {
            bail!("plugin server '{kind}' is disabled");
        }
        let mut config = self.instance_config(server_id).await?;
        // La instancia que crea Kravn usa la configuración del plugin mientras no tenga una propia. Una
        // creada por alguien, no: usaría credenciales que nadie le dio.
        if config.is_empty() && server_id == default_id(kind) {
            config = plugin.config.clone();
        }
        let config = open(&self.crypto, &plugin.manifest, &config);
        Ok((server.clone(), config))
    }

    async fn instance_config(&self, server_id: &str) -> Result<Config> {
        let stored = servers::secrets(&self.db, server_id).await?.plugin_config;
        Ok(match stored.as_str() {
            "" => Config::new(),
            text => serde_json::from_str(text).context("the instance config is not valid")?,
        })
    }

    /// La configuración de una instancia, cifrada y en JSON, para guardarla con su servidor.
    pub async fn seal_instance(
        &self,
        kind: &str,
        server_id: &str,
        config: Config,
    ) -> Result<String> {
        let state = self.state();
        let plugin = state
            .plugin(kind)
            .with_context(|| format!("Unknown plugin type '{kind}'."))?;
        let stored = self.instance_config(server_id).await?;
        let config = seal(&self.crypto, &plugin.manifest, config, &stored)?;
        Ok(serde_json::to_string(&config)?)
    }

    /// La configuración de una instancia sin sus secretos, y cuáles tiene.
    pub async fn show_instance(
        &self,
        kind: &str,
        server_id: &str,
    ) -> Result<(Config, Map<String, Value>)> {
        let stored = self.instance_config(server_id).await?;
        let state = self.state();
        Ok(match state.plugin(kind) {
            Some(plugin) => mask(&plugin.manifest, &stored),
            None => Default::default(),
        })
    }

    /// Una línea en la pantalla de registros, a nombre del plugin.
    pub fn log(&self, id: &str, line: &str) {
        self.logs
            .add(Level::Info, format!("[plugin:{id}] {line}"), None);
    }
}

/// El servidor que Kravn crea solo para un plugin.
pub fn default_id(kind: &str) -> String {
    format!("plg_{kind}")
}

struct Section {
    key: &'static str,
    label: &'static str,
    /// Entre quiénes pasa.
    spine: &'static [&'static str],
    points: &'static [Point],
}

const UPSTREAM: &[&str] = &["Client / Chat", "Upstream MCP server", "Client / LLM"];

const LIFECYCLE: [Section; 5] = [
    Section {
        key: "tools",
        label: "Tools",
        spine: UPSTREAM,
        points: &[Point::ListTools, Point::ToolCall, Point::ToolResult],
    },
    Section {
        key: "resources",
        label: "Resources",
        spine: UPSTREAM,
        points: &[
            Point::ListResources,
            Point::ResourceRead,
            Point::ResourceResult,
        ],
    },
    Section {
        key: "prompts",
        label: "Prompts",
        spine: UPSTREAM,
        points: &[Point::ListPrompts, Point::PromptGet, Point::PromptResult],
    },
    Section {
        key: "chat",
        label: "Chat",
        spine: &["End user", "Kravn", "LLM"],
        points: &[Point::ChatInput],
    },
    Section {
        key: "auth",
        label: "Auth",
        spine: &["Sign-in", "Session"],
        points: &[Point::ResolveUser],
    },
];

fn view(state: &Snapshot, plugin: &Plugin) -> Value {
    let manifest = &plugin.manifest;
    let (config, set) = mask(manifest, &plugin.config);
    let points = state.hook(&manifest.id).map(|h| h.points());
    let points: Vec<_> = points
        .unwrap_or_default()
        .iter()
        .map(|p| p.label())
        .collect();
    let mut out = json!({
        "id": manifest.id,
        "name": manifest.name,
        "version": manifest.version,
        "type": manifest.kind,
        "description": manifest.description,
        "author": manifest.author,
        "priority": manifest.priority,
        "enabled": plugin.enabled,
        "source": plugin.source,
        "error": plugin.error,
        "config": config,
        "configSecretsSet": set,
    });
    if let Some(schema) = &manifest.config_schema {
        out["configSchema"] = schema.clone();
    }
    if let Some(setup) = &manifest.setup {
        out["setup"] = setup.as_str().into();
    }
    out["hookPoints"] = points.into();
    out["installedAt"] = plugin.installed_at.as_str().into();
    out["updatedAt"] = plugin.updated_at.as_str().into();
    out
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::plugins::sdk::{Args, Call, Definition, ToolResult};

    /// Un gancho que agrega su nombre a una lista, frena si el contenido es `"frenar"`, o falla con `"fallar"`.
    pub struct Mark {
        manifest: Manifest,
        points: Vec<Point>,
    }

    pub fn mark(id: &str, points: &[Point]) -> Code {
        let manifest =
            json!({ "id": id, "name": id.to_uppercase(), "version": "1", "type": "hook" });
        Code::Hook(Arc::new(Mark {
            manifest: serde_json::from_value(manifest).unwrap(),
            points: points.to_vec(),
        }))
    }

    #[async_trait]
    impl Hook for Mark {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }
        fn points(&self) -> &[Point] {
            &self.points
        }
        async fn run(
            &self,
            _: Point,
            mut content: Value,
            _: &Config,
            _: &Context<'_>,
        ) -> Result<Verdict> {
            match content.as_str() {
                Some("frenar") => return Ok(Verdict::Deny("no".into())),
                Some("fallar") => bail!("se rompió"),
                _ => {}
            }
            if let Some(list) = content.as_array_mut() {
                list.push(self.manifest.id.as_str().into());
            }
            Ok(Verdict::Go(content))
        }
    }

    /// Un servidor cuya herramienta `eco` devuelve su configuración, sus argumentos y quién la llamó.
    pub struct Echo(Definition);

    pub fn echo(id: &str, extra: Value) -> Code {
        let mut manifest = json!({
            "id": id, "name": id, "version": "1", "type": "mcp-server",
            "configSchema": { "type": "object", "properties": { "url": {}, "key": { "secret": true } } },
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            manifest[key] = value.clone();
        }
        let tools =
            json!([{ "name": "eco", "description": "Eco", "inputSchema": { "type": "object" } }]);
        let definition = json!({ "manifest": manifest, "tools": tools });
        Code::Server(Arc::new(Echo(serde_json::from_value(definition).unwrap())))
    }

    #[async_trait]
    impl Server for Echo {
        fn definition(&self) -> &Definition {
            &self.0
        }
        async fn call(
            &self,
            _: &str,
            args: &Args,
            config: &Config,
            call: &Call,
        ) -> Result<ToolResult> {
            if args.contains_key("fallar") {
                bail!("se rompió");
            }
            let actor = call.actor.as_ref().map(|a| a.email.as_str());
            let heard = json!({ "config": config, "args": args, "actor": actor });
            Ok(ToolResult::text(heard.to_string()))
        }
    }

    /// El «código» de un plugin de prueba es su identificador.
    pub struct ById;

    #[async_trait]
    impl Loader for ById {
        async fn load(&self, source: &str) -> Result<Code> {
            match source {
                "malo" => bail!("no se entiende"),
                id => Ok(mark(id, &[Point::ToolCall])),
            }
        }
    }

    pub fn plugins(db: &Store, native: Vec<Code>, inbox: PathBuf) -> Plugins {
        let parts = Parts {
            inbox,
            native,
            examples: &[("ejemplo.mjs", "ejemplo")],
            loader: Arc::new(ById),
        };
        Plugins::new(db.clone(), Encryptor::new("clave"), Arc::default(), parts)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{echo, mark, plugins};
    use super::*;
    use crate::db::testing::stores;

    fn nowhere() -> PathBuf {
        PathBuf::from("/no/existe")
    }

    fn on(ids: &[&str]) -> Vec<(String, bool)> {
        ids.iter().map(|id| (id.to_string(), true)).collect()
    }

    fn state_of(plugins: &Plugins) -> Vec<(String, bool)> {
        let state = plugins.state();
        let all = state.plugins.iter();
        all.map(|p| (p.manifest.id.clone(), p.enabled)).collect()
    }

    #[tokio::test]
    async fn only_servers_that_work_unconfigured_start_enabled() {
        for db in stores().await {
            let native = vec![
                echo("a", json!({})),
                echo("b", json!({ "configSchema": { "required": ["url"] } })),
                echo("c", json!({ "seedDisabled": true })),
                mark("d", &[Point::ToolCall]),
            ];
            let plugins = plugins(&db, native, nowhere());
            plugins.scan().await.unwrap();
            let expected = [
                ("a", true),
                ("d", false),
                ("b", false),
                ("c", false),
                ("ejemplo", false),
            ];
            let mut found = state_of(&plugins);
            found.sort();
            let mut expected: Vec<_> = expected.map(|(id, on)| (id.to_owned(), on)).into();
            expected.sort();
            assert_eq!(found, expected);
            assert_eq!(
                plugins.default_servers(),
                [("a".to_owned(), "a".to_owned())]
            );

            // Lo que se cambió, y lo que se borró, sigue así en el próximo arranque.
            plugins.enable("a", false).await.unwrap();
            plugins.enable("d", true).await.unwrap();
            plugins.remove("ejemplo").await.unwrap();
            plugins.scan().await.unwrap();
            assert!(plugins.is_enabled("d") && !plugins.is_enabled("a"));
            assert_eq!(state_of(&plugins).len(), 4);
            assert!(plugins.remove("a").await.is_err());
        }
    }

    #[tokio::test]
    async fn chains_run_in_order_once_and_only_where_they_were_added() {
        for db in stores().await {
            let native = ["a", "b", "c"].map(|id| mark(id, &[Point::ListTools, Point::ToolCall]));
            let plugins = plugins(&db, native.into(), nowhere());
            plugins.scan().await.unwrap();
            for id in ["a", "b", "c"] {
                plugins.enable(id, true).await.unwrap();
            }
            crate::db::endpoints::create(&db, testing_endpoint())
                .await
                .unwrap();
            let endpoint = crate::db::endpoints::list(&db).await.unwrap().remove(0).id;
            plugins
                .set_chain(GLOBAL, "onListTools", on(&["b", "a", "b"]))
                .await
                .unwrap();
            plugins
                .set_chain(&endpoint, "onListTools", on(&["a", "c"]))
                .await
                .unwrap();
            let run = |endpoint: Option<String>| {
                let plugins = &plugins;
                async move {
                    let context = Context {
                        endpoint: endpoint.as_deref(),
                        ..Context::default()
                    };
                    plugins
                        .run(Point::ListTools, json!([]), &context)
                        .await
                        .unwrap()
                }
            };
            assert_eq!(run(None).await, json!(["b", "a"]));
            assert_eq!(run(Some(endpoint.clone())).await, json!(["b", "a", "c"]));
            assert_eq!(run(Some("otro".into())).await, json!(["b", "a"]));
            // Apagado del todo, no corre en ningún lado aunque esté en la cadena.
            plugins.enable("b", false).await.unwrap();
            assert_eq!(run(None).await, json!(["a"]));

            for (scope, point, ids) in [
                (GLOBAL, "nada", vec!["a"]),
                (GLOBAL, "onToolResult", vec!["a"]),
                ("otro", "onToolCall", vec!["a"]),
                (endpoint.as_str(), "onResolveUser", vec![]),
            ] {
                assert!(plugins.set_chain(scope, point, on(&ids)).await.is_err());
            }
        }
    }

    fn testing_endpoint() -> crate::db::endpoints::Endpoint {
        serde_json::from_value(json!({
            "id": "", "name": "E", "slug": "e", "description": "", "toolIds": [], "resourceIds": [], "promptIds": [],
            "access": "public", "allowedRoles": [], "allowedTeams": [], "enabled": true, "createdAt": "", "updatedAt": "",
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_refusal_stops_everything_and_a_failure_is_skipped() {
        let db = stores().await.remove(0);
        let native = vec![mark("a", &[Point::ToolCall, Point::ToolResult])];
        let plugins = plugins(&db, native, nowhere());
        plugins.scan().await.unwrap();
        plugins.enable("a", true).await.unwrap();
        for point in ["onToolCall", "onToolResult"] {
            plugins.set_chain(GLOBAL, point, on(&["a"])).await.unwrap();
        }
        let context = Context::default();
        let run = |point, text: &str| plugins.run(point, text.into(), &context);
        let refused = run(Point::ToolCall, "frenar").await.unwrap_err();
        assert_eq!(refused.downcast_ref::<Denied>().unwrap().plugin, "a");
        assert_eq!(run(Point::ToolCall, "fallar").await.unwrap(), "fallar");
        // Después de hecho, ya no se puede frenar.
        assert_eq!(run(Point::ToolResult, "frenar").await.unwrap(), "frenar");

        let trace = |text: &str| plugins.trace(GLOBAL, "onToolCall", text.into(), None, None);
        let traced = trace("frenar").await.unwrap();
        assert_eq!(traced["denied"], json!({ "pluginId": "a", "reason": "no" }));
        assert_eq!(traced["steps"][0]["denied"], "no");
        assert_eq!(
            trace("fallar").await.unwrap()["steps"][0]["error"],
            "se rompió"
        );
    }

    #[tokio::test]
    async fn each_instance_uses_only_its_own_credentials() {
        for db in stores().await {
            let plugins = plugins(&db, vec![echo("a", json!({}))], nowhere());
            plugins.scan().await.unwrap();
            let config = |v: Value| v.as_object().unwrap().clone();
            plugins
                .configure("a", config(json!({ "url": "u", "key": "del-tipo" })))
                .await
                .unwrap();
            for id in ["plg_a", "otra"] {
                let server = servers::Server {
                    id: id.into(),
                    slug: id.into(),
                    ..Default::default()
                };
                servers::create(&db, &server, &Default::default())
                    .await
                    .unwrap();
            }
            let key = |id: &'static str| {
                let plugins = &plugins;
                async move {
                    plugins
                        .instance("a", id)
                        .await
                        .unwrap()
                        .1
                        .get("key")
                        .cloned()
                }
            };
            assert_eq!(key("plg_a").await, Some("del-tipo".into()));
            assert_eq!(key("otra").await, None);
            let sealed = plugins
                .seal_instance("a", "otra", config(json!({ "key": "propia" })))
                .await
                .unwrap();
            assert!(!sealed.contains("propia"));
            let changes = vec![("plugin_config", sealed.into())];
            db.update("servers", "otra", changes).await.unwrap();
            assert_eq!(key("otra").await, Some("propia".into()));
            let (shown, set) = plugins.show_instance("a", "otra").await.unwrap();
            assert_eq!(json!([shown, set]), json!([{ "key": "" }, { "key": true }]));
            assert!(!plugins.list().to_string().contains("del-tipo"));

            // Apagado, el suyo no anda. El que creó alguien se prende y se apaga por separado.
            plugins.enable("a", false).await.unwrap();
            assert!(plugins.instance("a", "plg_a").await.is_err());
            assert!(plugins.instance("a", "otra").await.is_ok());
        }
    }

    #[tokio::test]
    async fn plugins_dropped_in_the_folder_are_installed_and_can_be_removed() {
        let db = stores().await.remove(0);
        let folder = tempfile::tempdir().unwrap();
        for (name, code) in [
            ("x.mjs", "mio"),
            ("y.js", "malo"),
            (".z.js", "oculto"),
            ("n.txt", "nota"),
        ] {
            std::fs::write(folder.path().join(name), code).unwrap();
        }
        let plugins = plugins(&db, vec![mark("propio", &[])], folder.path().into());
        plugins.scan().await.unwrap();
        let listed = plugins.list();
        assert_eq!(
            listed["loadErrors"],
            json!([{ "source": "y.js", "error": "no se entiende" }])
        );
        plugins.remove("mio").await.unwrap();
        assert!(!folder.path().join("x.mjs").exists());
        assert!(!plugins.list().to_string().contains("\"mio\""));
        // Uno importado no puede tomar el lugar de uno incluido.
        let error = plugins.import("propio").await.unwrap_err().to_string();
        assert_eq!(
            error,
            "Plugin failed to load: 'propio' is the id of a built-in plugin."
        );
        assert_eq!(plugins.import("nuevo").await.unwrap()["source"], "import");
    }
}
