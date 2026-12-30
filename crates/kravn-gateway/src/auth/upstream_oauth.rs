//! Kravn como cliente OAuth 2.1 de los servidores MCP que lo piden (Notion, Linear…). Espejo de
//! `auth/upstream-oauth.service.ts` y de lo que ese archivo usa del SDK de MCP.
//!
//! El servidor MCP dice con quién hay que ingresar, así que uno malicioso puede intentar que las credenciales
//! de otro terminen en sus manos. Por eso:
//!  - El recurso y el emisor que declaran los documentos tienen que ser los que se pidieron.
//!  - Cada autorización se termina con el servidor de autorización con el que empezó, y los tokens quedan
//!    guardados junto a él: nunca se renuevan en otro.
//!  - Un token solo se usa en la dirección para la que se pidió, y el secreto que cargó el operador solo viaja a
//!    la dirección para la que lo cargó.
//!  - Un servidor de afuera no puede hacer que Kravn visite la red interna.

use super::oauth::{challenge, from_now, random, set_query};
use crate::crypto::Encryptor;
use crate::db::server_oauth::{self as store, Link, Pending};
use crate::db::{servers::Server, Store};
use crate::http::error::ApiError;
use crate::outbound::{read, reason, Outbound, Route};
use crate::plugins::js::{clip, number, text};
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use time::{Duration, OffsetDateTime};
use tokio::sync::broadcast;
use url::Url;

const PENDING_FOR: Duration = Duration::minutes(10);
/// Se renueva este rato antes de que venza.
const RENEW_BEFORE: Duration = Duration::minutes(1);
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
const PROTOCOL_VERSION: &str = "2025-11-25";
const MAX_DOCUMENT: usize = 1024 * 1024;
const MAX_TOKENS: usize = 100_000;

#[derive(Debug)]
pub enum Failure {
    /// El proveedor no registra clientes solo: el operador tiene que cargar uno. Lleva la dirección de regreso
    /// que va a necesitar.
    ClientRequired(String),
    Refused(String),
    /// Un error propio, que ya quedó en el log.
    Internal,
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!(error = %format!("{error:#}"), "upstream OAuth failed");
        Self::Internal
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClientRequired(redirect_uri) => write!(
                f,
                "This provider needs manual OAuth configuration (it doesn't advertise metadata or support automatic \
                 app registration). Register an OAuth app with redirect URL {redirect_uri}, then provide the \
                 Authorization URL, Token URL, scopes and Client ID (and secret) to connect."
            ),
            Self::Refused(message) => f.write_str(message),
            Self::Internal => f.write_str("Internal server error."),
        }
    }
}

impl std::error::Error for Failure {}

/// Como contesta la ruta que empieza una autorización.
impl From<Failure> for ApiError {
    fn from(failure: Failure) -> Self {
        let code = match failure {
            Failure::ClientRequired(_) => "oauth_needs_client",
            Failure::Refused(_) => "oauth_start_failed",
            Failure::Internal => return Self::internal(),
        };
        Self::bad_request(code, failure.to_string())
    }
}

fn refused(message: impl fmt::Display) -> Failure {
    Failure::Refused(message.to_string())
}

/// Lo que el operador puede cargar a mano. Lo que falta se descubre.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OperatorConfig {
    client_id: String,
    client_secret: String,
    authorization_url: String,
    token_url: String,
    issuer: String,
    scope: String,
    /// Vacío: en el cuerpo del pedido, si hay secreto.
    token_auth_method: String,
    /// A dónde va el secreto (ver `secret_target`). Lo pone Kravn.
    secret_for: String,
}

impl OperatorConfig {
    /// Lo que mandó el panel.
    pub fn from_body(body: &Value) -> Self {
        let field = |name: &str| text(&body[name]).trim().to_owned();
        Self {
            client_id: field("clientId"),
            client_secret: field("clientSecret"),
            authorization_url: field("authorizationUrl"),
            token_url: field("tokenUrl"),
            issuer: field("issuer"),
            scope: field("scope"),
            token_auth_method: field("tokenAuthMethod"),
            secret_for: String::new(),
        }
    }

    fn is_manual(&self) -> bool {
        !self.authorization_url.is_empty() && !self.token_url.is_empty()
    }

    /// La dirección que decide quién recibe el secreto. Cambiarla no alcanza para llevárselo: hay que volver a
    /// escribirlo.
    fn secret_target(&self, server: &Server) -> String {
        if self.is_manual() {
            self.token_url.clone()
        } else if !self.issuer.is_empty() {
            self.issuer.clone()
        } else {
            server.url.clone()
        }
    }

    fn has_usable_secret(&self, server: &Server) -> bool {
        !self.client_secret.is_empty() && self.secret_for == self.secret_target(server)
    }

    /// Esta configuración, con lo que no venga vacío en `with`.
    fn overridden(mut self, with: &Self, server: &Server) -> Self {
        for (own, new) in [
            (&mut self.client_id, &with.client_id),
            (&mut self.client_secret, &with.client_secret),
            (&mut self.authorization_url, &with.authorization_url),
            (&mut self.token_url, &with.token_url),
            (&mut self.issuer, &with.issuer),
            (&mut self.scope, &with.scope),
            (&mut self.token_auth_method, &with.token_auth_method),
        ] {
            if !new.is_empty() {
                own.clone_from(new);
            }
        }
        if !with.client_secret.is_empty() {
            self.secret_for = self.secret_target(server);
        }
        self
    }
}

/// Lo que publica un servidor de autorización.
#[derive(Clone, Serialize, Deserialize)]
struct Metadata {
    /// Vacío si el operador no lo dijo.
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    scopes_supported: Option<Vec<String>>,
    response_types_supported: Vec<String>,
    code_challenge_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
    /// Se descubrió desde afuera: sus direcciones no pueden ser de la red interna. Lo pone Kravn.
    #[serde(default)]
    kravn_strict: bool,
}

/// Lo que se usa de lo que publica un servidor MCP.
#[derive(Deserialize)]
struct Resource {
    resource: String,
    authorization_servers: Option<Vec<String>>,
    scopes_supported: Option<Vec<String>>,
}

/// Con qué identidad se presenta Kravn.
#[derive(Clone, Serialize, Deserialize)]
struct Client {
    client_id: String,
    client_secret: Option<String>,
    token_endpoint_auth_method: Option<String>,
    /// En segundos. Cero: no vence.
    client_secret_expires_at: Option<f64>,
    /// Con qué dirección de regreso se registró.
    #[serde(default)]
    redirect_uri: String,
    /// Lo registró Kravn, no el operador.
    #[serde(default)]
    registered: bool,
}

/// Una autorización empezada. Se guarda cifrada hasta que el navegador vuelva, y termina con estos datos
/// aunque la configuración haya cambiado mientras tanto.
#[derive(Serialize, Deserialize)]
struct Started {
    verifier: String,
    auth_server_url: String,
    metadata: Metadata,
    client: Client,
    resource: String,
    scope: String,
}

struct Tokens {
    access: String,
    refresh: String,
    /// Vacía: no vence.
    expires_at: String,
}

/// Con qué volvió el navegador.
pub struct Answer<'a> {
    pub state: &'a str,
    pub code: &'a str,
    /// Quién dice ser el servidor de autorización que contesta.
    pub iss: Option<&'a str>,
}

#[derive(Clone)]
pub struct UpstreamOAuth {
    db: Store,
    encryptor: Encryptor,
    outbound: Arc<Outbound>,
    /// Los tokens de un servidor los cambia uno por vez.
    turns: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// Avisa el id de cada servidor recién autorizado, para que el registro se conecte y traiga su catálogo.
    pub authorized: broadcast::Sender<String>,
}

impl UpstreamOAuth {
    pub fn new(db: Store, encryptor: Encryptor, outbound: Arc<Outbound>) -> Self {
        Self {
            db,
            encryptor,
            outbound,
            turns: Arc::default(),
            authorized: broadcast::Sender::new(64),
        }
    }

    // ─── Configuración del operador ───

    async fn operator_config(&self, server_id: &str) -> Result<OperatorConfig> {
        let Some(link) = store::link(&self.db, server_id).await? else {
            return Ok(OperatorConfig::default());
        };
        if link.operator_config_enc.is_empty() {
            return Ok(OperatorConfig::default());
        }
        let plain = self.encryptor.decrypt(&link.operator_config_enc)?;
        serde_json::from_str(&plain).context("stored OAuth configuration is not readable")
    }

    /// Reemplaza lo guardado. Un secreto vacío deja el que estaba: el panel nunca lo recibe.
    pub async fn save_config(&self, server: &Server, input: OperatorConfig) -> Result<()> {
        let mut config = input;
        if config.client_secret.is_empty() {
            // Si lo guardado no se puede leer, igual tiene que poder reemplazarse.
            let stored = self.operator_config(&server.id).await.unwrap_or_default();
            config.client_secret = stored.client_secret;
            config.secret_for = stored.secret_for;
        } else {
            config.secret_for = config.secret_target(server);
        }
        let sealed = self.encryptor.encrypt(&serde_json::to_string(&config)?)?;
        store::save_operator_config(&self.db, &server.id, &sealed).await
    }

    /// Lo guardado, para el formulario. Del secreto, solo si hay uno que sirva. Nulo si no hay nada.
    pub async fn view_config(&self, server: &Server) -> Result<Value> {
        let link = store::link(&self.db, &server.id).await?;
        if link.is_none_or(|link| link.operator_config_enc.is_empty()) {
            return Ok(Value::Null);
        }
        let config = self.operator_config(&server.id).await?;
        Ok(json!({
            "clientId": config.client_id,
            "authorizationUrl": config.authorization_url,
            "tokenUrl": config.token_url,
            "issuer": config.issuer,
            "scope": config.scope,
            "tokenAuthMethod": config.token_auth_method,
            "clientSecretSet": config.has_usable_secret(server),
        }))
    }

    // ─── Autorización ───

    /// Empieza una autorización. Devuelve a dónde tiene que ir el navegador del operador. Lo que traiga `config`
    /// vale solo para este intento, por encima de lo guardado.
    pub async fn start(
        &self,
        server: &Server,
        base_url: &str,
        config: &OperatorConfig,
    ) -> Result<String, Failure> {
        if matches!(server.transport.as_str(), "stdio" | "plugin") || server.url.is_empty() {
            return Err(refused(
                "OAuth is only available for remote (HTTP/SSE) MCP servers.",
            ));
        }
        let redirect_uri = format!("{base_url}/oauth/upstream/callback");
        let resource = resource_url(&server.url)?;
        let stored = self.operator_config(&server.id).await?;
        let config = stored.overridden(config, server);
        let needs_secret = !config.client_id.is_empty() && !config.client_secret.is_empty();
        if needs_secret && !config.has_usable_secret(server) {
            return Err(refused(
                "The OAuth client secret was saved for another address. Enter it again to connect.",
            ));
        }

        let found = self.discover(&resource, &config, &redirect_uri).await?;
        let (auth_server_url, metadata, resource_scopes) = found;
        let mut url = Url::parse(&metadata.authorization_endpoint)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .ok_or_else(|| refused("The authorization endpoint is not an http(s) URL."))?;
        self.outbound
            .check(&metadata.token_endpoint, metadata.kravn_strict)
            .map_err(refused)?;
        if !metadata
            .response_types_supported
            .iter()
            .any(|t| t == "code")
        {
            return Err(refused(
                "Incompatible auth server: does not support response type code",
            ));
        }
        let challenges = metadata.code_challenge_methods_supported.as_ref();
        if challenges.is_some_and(|all| !all.iter().any(|m| m == "S256")) {
            return Err(refused(
                "Incompatible auth server: does not support code challenge method S256",
            ));
        }

        let scope = if config.scope.is_empty() {
            let published = resource_scopes.or_else(|| metadata.scopes_supported.clone());
            published.unwrap_or_default().join(" ")
        } else {
            config.scope.clone()
        };
        let client = if config.client_id.is_empty() {
            let known = self
                .registered_client(&server.id, &auth_server_url, &redirect_uri)
                .await?;
            match known {
                Some(client) => client,
                None => self.register(&metadata, &redirect_uri, &scope).await?,
            }
        } else {
            Client {
                client_id: config.client_id,
                client_secret: Some(config.client_secret).filter(|s| !s.is_empty()),
                token_endpoint_auth_method: Some(config.token_auth_method),
                client_secret_expires_at: None,
                redirect_uri: redirect_uri.clone(),
                registered: false,
            }
        };

        let (state, verifier) = (random(), random());
        for (name, value) in [
            ("response_type", "code"),
            ("client_id", &client.client_id),
            ("code_challenge", &challenge(&verifier)),
            ("code_challenge_method", "S256"),
            ("redirect_uri", &redirect_uri),
            ("state", &state),
        ] {
            set_query(&mut url, name, value);
        }
        if !scope.is_empty() {
            set_query(&mut url, "scope", &scope);
        }
        // OpenID Connect da un token de renovación solo si la persona ve el pedido de permiso.
        if scope.split_whitespace().any(|s| s == "offline_access") {
            set_query(&mut url, "prompt", "consent");
        }
        set_query(&mut url, "resource", resource.as_str());

        let started = Started {
            verifier,
            auth_server_url,
            metadata,
            client,
            resource: resource.into(),
            scope,
        };
        store::save_link(&self.db, &self.link(&server.id, &started)?).await?;
        let started = serde_json::to_string(&started).map_err(anyhow::Error::from)?;
        let pending = Pending {
            state,
            server_id: server.id.clone(),
            started_enc: self.encryptor.encrypt(&started)?,
            redirect_uri,
            expires_at: from_now(PENDING_FOR),
        };
        store::create_pending(&self.db, &pending).await?;
        Ok(url.into())
    }

    /// Lo que se guarda de una autorización, todavía sin tokens.
    fn link(&self, server_id: &str, started: &Started) -> Result<Link> {
        let client = serde_json::to_string(&started.client)?;
        Ok(Link {
            server_id: server_id.to_owned(),
            auth_server_url: started.auth_server_url.clone(),
            metadata: serde_json::to_string(&started.metadata)?,
            client_info_enc: self.encryptor.encrypt(&client)?,
            resource: started.resource.clone(),
            scope: started.scope.clone(),
            ..Link::default()
        })
    }

    /// Termina la autorización que empezó con este estado, y devuelve el id del servidor. El estado es lo único
    /// que ata la vuelta a quien la empezó: es imposible de adivinar, sirve una vez y vence.
    pub async fn finish(&self, answer: Answer<'_>) -> Result<String, Failure> {
        let pending = store::take_pending(&self.db, answer.state)
            .await?
            .ok_or_else(|| refused("Invalid or already-used authorization state."))?;
        if pending.expires_at < from_now(Duration::ZERO) {
            return Err(refused("The authorization request expired."));
        }
        let started = self.encryptor.decrypt(&pending.started_enc)?;
        let started: Started = serde_json::from_str(&started).map_err(anyhow::Error::from)?;
        let metadata = &started.metadata;
        // Un servidor malicioso puede mandar a ingresar en el proveedor de otro para quedarse con el código. El
        // proveedor dice quién es: si no es el que se esperaba, el código no se le manda a nadie.
        match answer.iss {
            Some(iss) if !metadata.issuer.is_empty() && !same_issuer(iss, &metadata.issuer) => {
                return Err(refused(
                    "The answer came from another authorization server.",
                ));
            }
            None if metadata.authorization_response_iss_parameter_supported => {
                return Err(refused(
                    "The answer does not say which authorization server it came from.",
                ));
            }
            _ => {}
        }
        let grant = [
            ("grant_type", "authorization_code"),
            ("code", answer.code),
            ("redirect_uri", &pending.redirect_uri),
            ("code_verifier", &started.verifier),
        ];
        let tokens = self
            .request_tokens(metadata, &started.client, &grant)
            .await?;
        let link = Link {
            access_token_enc: self.encryptor.encrypt(&tokens.access)?,
            refresh_token_enc: self.encryptor.encrypt(&tokens.refresh)?,
            expires_at: tokens.expires_at,
            ..self.link(&pending.server_id, &started)?
        };
        let turn = self.turn(&pending.server_id);
        let _turn = turn.lock().await;
        if !store::authorize(&self.db, &link).await? {
            return Err(refused("No OAuth configuration for this server."));
        }
        Ok(pending.server_id)
    }

    // ─── Tokens ───

    fn turn(&self, server_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut turns = self.turns.lock().unwrap_or_else(|e| e.into_inner());
        turns.entry(server_id.to_owned()).or_default().clone()
    }

    /// Un token que sirva ahora, renovado si hace falta.
    pub async fn access_token(&self, server: &Server) -> Result<String, Failure> {
        let link = self.authorized_link(server).await?;
        if is_fresh(&link) {
            return Ok(self.encryptor.decrypt(&link.access_token_enc)?);
        }
        // Aparte: el proveedor anula el token de renovación al usarlo. Si quien lo pidió se va antes de que se
        // guarde el nuevo, se perdería la autorización.
        let (this, server) = (self.clone(), server.clone());
        let renewal = tokio::spawn(async move { this.renew(&server).await });
        renewal.await.map_err(anyhow::Error::from)?
    }

    async fn authorized_link(&self, server: &Server) -> Result<Link, Failure> {
        let link = store::link(&self.db, &server.id).await?;
        let link = link
            .filter(|link| !link.access_token_enc.is_empty())
            .ok_or_else(|| {
                refused("This server is not authorized yet — click Connect to sign in.")
            })?;
        // Si no, cambiarle la dirección al servidor alcanzaría para recibir el token del anterior.
        if resource_url(&server.url)?.as_str() != link.resource {
            return Err(refused(
                "The server address changed after it was authorized — click Connect to re-authorize.",
            ));
        }
        Ok(link)
    }

    async fn renew(&self, server: &Server) -> Result<String, Failure> {
        let turn = self.turn(&server.id);
        let _turn = turn.lock().await;
        // Quizás lo renovó otro mientras se esperaba el turno.
        let link = self.authorized_link(server).await?;
        if is_fresh(&link) {
            return Ok(self.encryptor.decrypt(&link.access_token_enc)?);
        }
        if link.refresh_token_enc.is_empty() {
            return Err(refused(
                "The access token expired and there is no refresh token — click Connect to re-authorize.",
            ));
        }
        let metadata: Metadata =
            serde_json::from_str(&link.metadata).context("stored OAuth metadata")?;
        let client = self.encryptor.decrypt(&link.client_info_enc)?;
        let client: Client = serde_json::from_str(&client).context("stored OAuth client")?;
        let refresh = self.encryptor.decrypt(&link.refresh_token_enc)?;
        let grant = [("grant_type", "refresh_token"), ("refresh_token", &refresh)];
        let tokens = self.request_tokens(&metadata, &client, &grant).await?;
        // Puede no mandar otro: sigue valiendo el que había.
        let refresh_enc = if tokens.refresh.is_empty() {
            link.refresh_token_enc
        } else {
            self.encryptor.encrypt(&tokens.refresh)?
        };
        let access_enc = self.encryptor.encrypt(&tokens.access)?;
        let expires_at = &tokens.expires_at;
        store::save_tokens(&self.db, &server.id, &access_enc, &refresh_enc, expires_at).await?;
        Ok(tokens.access)
    }

    /// ¿Alguien ya completó la autorización de este servidor?
    pub async fn is_authorized(&self, server_id: &str) -> Result<bool> {
        let link = store::link(&self.db, server_id).await?;
        Ok(link.is_some_and(|link| !link.access_token_enc.is_empty()))
    }

    /// Olvida los tokens, el cliente y lo que cargó el operador.
    pub async fn disconnect(&self, server_id: &str) -> Result<()> {
        let turn = self.turn(server_id);
        let _turn = turn.lock().await;
        store::forget(&self.db, server_id).await
    }

    /// El pedido de tokens. Es propio y no el del SDK para entender también a los que contestan con un
    /// formulario (GitHub), y para mostrar el error real del proveedor.
    async fn request_tokens(
        &self,
        metadata: &Metadata,
        client: &Client,
        grant: &[(&str, &str)],
    ) -> Result<Tokens, Failure> {
        let mut form = grant.to_vec();
        let secret = client.client_secret.as_deref().filter(|s| !s.is_empty());
        let method = client.token_endpoint_auth_method.as_deref();
        let route = Route {
            strict: metadata.kravn_strict,
            ..Route::default()
        };
        let endpoint = &metadata.token_endpoint;
        let mut request = self.outbound.post(endpoint, &route).map_err(refused)?;
        match (method, secret) {
            // Las credenciales van por un solo camino: hay servidores que rechazan el pedido si se repiten.
            (Some("client_secret_basic"), Some(secret)) => {
                let pair = STANDARD.encode(format!("{}:{secret}", client.client_id));
                request = request.header(header::AUTHORIZATION, format!("Basic {pair}"));
            }
            _ => {
                form.push(("client_id", &client.client_id));
                form.extend(secret.map(|secret| ("client_secret", secret)));
            }
        }

        let host = Url::parse(endpoint).map_or(String::new(), |url| url.authority().to_owned());
        let failed = |why: String| refused(format!("Token request to {host} failed: {why}"));
        let answer = request
            .header(header::ACCEPT, "application/json")
            .timeout(TIMEOUT)
            .form(&form)
            .send()
            .await
            .map_err(|e| failed(reason(&e)))?;
        let status = answer.status();
        if status.is_redirection() {
            return Err(failed("unexpected redirect".into()));
        }
        let body = read(answer, MAX_TOKENS)
            .await
            .map_err(|e| failed(e.to_string()))?;
        let data = serde_json::from_slice(&body).unwrap_or_else(|_| {
            let pairs = form_urlencoded::parse(&body).into_owned();
            Value::Object(pairs.map(|(k, v)| (k, v.into())).collect::<Map<_, _>>())
        });
        parse_tokens(&data, status).map_err(refused)
    }

    // ─── Descubrimiento y registro ───

    /// Con quién hay que ingresar: su dirección, lo que publica y los alcances que pide el servidor MCP.
    async fn discover(
        &self,
        resource: &Url,
        config: &OperatorConfig,
        redirect_uri: &str,
    ) -> Result<(String, Metadata, Option<Vec<String>>), Failure> {
        let client_required = || Failure::ClientRequired(redirect_uri.to_owned());
        if config.is_manual() {
            let check = |url| self.outbound.check(url, false).map_err(refused);
            let url = check(&config.authorization_url)?;
            check(&config.token_url)?;
            let issuer = config.issuer.trim_end_matches('/').to_owned();
            let auth_server_url = if issuer.is_empty() {
                url.origin().ascii_serialization()
            } else {
                issuer.clone()
            };
            let metadata = Metadata {
                issuer,
                authorization_endpoint: config.authorization_url.clone(),
                token_endpoint: config.token_url.clone(),
                registration_endpoint: None,
                scopes_supported: None,
                response_types_supported: vec!["code".into()],
                code_challenge_methods_supported: None,
                authorization_response_iss_parameter_supported: false,
                kravn_strict: false,
            };
            return Ok((auth_server_url, metadata, None));
        }
        if !config.issuer.is_empty() {
            let issuer = config.issuer.trim_end_matches('/');
            let url = self.outbound.check(issuer, false).map_err(refused)?;
            let route = self.route_from(&url).await;
            let metadata = self.server_metadata(&url, &route).await?.ok_or_else(|| {
                refused("Could not discover authorization-server metadata at the issuer URL.")
            })?;
            check_issuer(&metadata, issuer)?;
            return Ok((issuer.to_owned(), metadata, None));
        }

        let url = self
            .outbound
            .check(resource.as_str(), false)
            .map_err(refused)?;
        let route = self.route_from(&url).await;
        let published = self.resource_metadata(&url, &route).await;
        let published = published.ok_or_else(client_required)?;
        let declared = Url::parse(&published.resource).map_err(|_| client_required())?;
        if !covers(&declared, resource) {
            return Err(refused(format!(
                "Protected resource {} does not match expected {resource} (or origin)",
                clip(declared.as_str(), 200)
            )));
        }
        let servers = published.authorization_servers.unwrap_or_default();
        let server = servers.into_iter().next().ok_or_else(client_required)?;
        let url = self
            .outbound
            .check(&server, route.strict)
            .map_err(refused)?;
        let metadata = self.server_metadata(&url, &route).await?;
        let metadata = metadata.ok_or_else(client_required)?;
        check_issuer(&metadata, &server)?;
        Ok((server, metadata, published.scopes_supported))
    }

    /// Cómo se visita lo que diga `source`: si está afuera, solo lo de afuera.
    async fn route_from(&self, source: &Url) -> Route {
        Route {
            strict: self.outbound.is_public(source).await,
            ..Route::follow()
        }
    }

    /// `None` si no contesta, o si contesta algo que no se puede leer.
    async fn document(&self, url: &Url, route: &Route) -> Option<(StatusCode, Vec<u8>)> {
        let request = self.outbound.get(url.as_str(), route).ok()?;
        let answer = request
            .header("mcp-protocol-version", PROTOCOL_VERSION)
            .header(header::ACCEPT, "application/json")
            .timeout(TIMEOUT)
            .send()
            .await
            .ok()?;
        let status = answer.status();
        Some((status, read(answer, MAX_DOCUMENT).await.ok()?))
    }

    /// Lo que publica el servidor MCP: en la ruta que le corresponde, o en la raíz.
    async fn resource_metadata(&self, server: &Url, route: &Route) -> Option<Resource> {
        let path = server.path().trim_end_matches('/');
        let own = well_known(server, &format!("oauth-protected-resource{path}"), true);
        let root = well_known(server, "oauth-protected-resource", false);
        for url in [own, root] {
            match self.document(&url, route).await {
                Some((status, body)) if status.is_success() => {
                    return serde_json::from_slice(&body).ok();
                }
                Some((status, _)) if !status.is_client_error() => return None,
                _ => {}
            }
        }
        None
    }

    /// Lo que publica el servidor de autorización: primero como OAuth y después como OpenID Connect.
    async fn server_metadata(
        &self,
        issuer: &Url,
        route: &Route,
    ) -> Result<Option<Metadata>, Failure> {
        let path = issuer.path().trim_end_matches('/');
        let mut places = vec![
            well_known(issuer, &format!("oauth-authorization-server{path}"), false),
            well_known(issuer, &format!("openid-configuration{path}"), false),
        ];
        if !path.is_empty() {
            let mut url = issuer.clone();
            url.set_query(None);
            url.set_path(&format!("{path}/.well-known/openid-configuration"));
            places.push(url);
        }
        for url in places {
            match self.document(&url, route).await {
                Some((status, body)) if status.is_success() => {
                    let metadata: Metadata = serde_json::from_slice(&body).map_err(|_| {
                        refused("The authorization server's metadata is not valid.")
                    })?;
                    return Ok(Some(Metadata {
                        kravn_strict: route.strict,
                        ..metadata
                    }));
                }
                Some((status, _)) if !status.is_client_error() => {
                    let status = status.as_u16();
                    let message = format!("HTTP {status} trying to load OAuth metadata from {url}");
                    return Err(refused(message));
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// El cliente que Kravn ya registró, si todavía sirve: en el mismo servidor de autorización, con la misma
    /// dirección de regreso y con el secreto vigente.
    async fn registered_client(
        &self,
        server_id: &str,
        auth_server_url: &str,
        redirect_uri: &str,
    ) -> Result<Option<Client>> {
        let link = store::link(&self.db, server_id).await?;
        let Some(link) = link.filter(|link| link.auth_server_url == auth_server_url) else {
            return Ok(None);
        };
        // Si no se puede leer, se registra otro.
        let client = self.encryptor.decrypt(&link.client_info_enc).ok();
        let client: Option<Client> = client.and_then(|c| serde_json::from_str(&c).ok());
        let now = OffsetDateTime::now_utc().unix_timestamp() as f64;
        Ok(client.filter(|client| {
            let expires = client.client_secret_expires_at.unwrap_or(0.0);
            client.registered
                && client.redirect_uri == redirect_uri
                && (expires == 0.0 || expires > now)
        }))
    }

    /// Registra a Kravn como cliente. Si no se puede, lo tiene que hacer el operador.
    async fn register(
        &self,
        metadata: &Metadata,
        redirect_uri: &str,
        scope: &str,
    ) -> Result<Client, Failure> {
        let mut body = json!({
            "client_name": "Kravn",
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        });
        if !scope.is_empty() {
            body["scope"] = scope.into();
        }
        let route = Route {
            strict: metadata.kravn_strict,
            ..Route::default()
        };
        let register = async {
            let endpoint = metadata.registration_endpoint.as_deref();
            let endpoint = endpoint.context("it does not register clients")?;
            let request = self.outbound.post(endpoint, &route)?;
            let answer = request
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .timeout(TIMEOUT)
                .body(body.to_string())
                .send()
                .await
                .map_err(|e| anyhow::anyhow!(reason(&e)))?;
            anyhow::ensure!(answer.status().is_success(), "HTTP {}", answer.status());
            let made: Client = serde_json::from_slice(&read(answer, MAX_DOCUMENT).await?)?;
            anyhow::ensure!(!made.client_id.is_empty(), "the client id is empty");
            anyhow::Ok(made)
        };
        match register.await {
            Ok(made) => Ok(Client {
                redirect_uri: redirect_uri.to_owned(),
                registered: true,
                ..made
            }),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "cannot register an OAuth client");
                Err(Failure::ClientRequired(redirect_uri.to_owned()))
            }
        }
    }
}

fn is_fresh(link: &Link) -> bool {
    link.expires_at.is_empty() || link.expires_at > from_now(RENEW_BEFORE)
}

/// Un servidor MCP como recurso de OAuth: sin fragmento, y sin credenciales que verían terceros.
fn resource_url(server_url: &str) -> Result<Url, Failure> {
    let mut url = Url::parse(server_url).map_err(|_| refused("Invalid URL."))?;
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    Ok(url)
}

fn well_known(base: &Url, path: &str, keep_query: bool) -> Url {
    let mut url = base.clone();
    url.set_path(&format!("/.well-known/{path}"));
    if !keep_query {
        url.set_query(None);
    }
    url
}

/// ¿El recurso `published` incluye al que se pidió? Tiene que ser del mismo origen, y la misma ruta o una de
/// más arriba.
fn covers(published: &Url, asked: &Url) -> bool {
    let folder = |url: &Url| format!("{}/", url.path().trim_end_matches('/'));
    published.origin() == asked.origin() && folder(asked).starts_with(&folder(published))
}

fn same_issuer(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Un documento que dice ser de otro emisor sirve para hacerse pasar por él.
fn check_issuer(metadata: &Metadata, expected: &str) -> Result<(), Failure> {
    if same_issuer(&metadata.issuer, expected) {
        return Ok(());
    }
    let issuer = clip(&metadata.issuer, 200);
    Err(refused(format!(
        "The metadata at {expected} belongs to another issuer ({issuer})."
    )))
}

/// Nunca repite la respuesta: puede traer tokens con otro nombre.
fn parse_tokens(data: &Value, status: StatusCode) -> Result<Tokens, String> {
    let given = |name: &str| data[name].as_str().unwrap_or_default().to_owned();
    let error = text(&data["error"]);
    if !error.is_empty() {
        let detail = text(&data["error_description"]);
        let shown = if detail.is_empty() { error } else { detail };
        return Err(format!("OAuth token error: {}", clip(&shown, 300)));
    }
    let (access, refresh) = (given("access_token"), given("refresh_token"));
    if access.is_empty() || !status.is_success() {
        let status = status.as_u16();
        return Err(format!(
            "Token endpoint returned no access_token (HTTP {status})."
        ));
    }
    // Lo que parece ya cifrado se guardaría así, y al leerlo saldría lo que se cifró antes: otro secreto.
    if [&access, &refresh]
        .into_iter()
        .any(|t| Encryptor::is_encrypted(t))
    {
        return Err("Token endpoint returned an invalid token.".into());
    }
    let seconds = number(data.get("expires_in").filter(|v| !v.is_null()));
    let expires_at = if seconds.is_nan() || seconds == 0.0 {
        String::new()
    } else {
        // Hasta unos 30 años, para que la fecha exista.
        from_now(Duration::seconds(seconds.clamp(0.0, 1e9) as i64))
    };
    Ok(Tokens {
        access,
        refresh,
        expires_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        text.parse().unwrap()
    }

    #[test]
    fn a_resource_covers_only_what_is_under_it() {
        for (published, asked, fits) in [
            ("https://a.co/", "https://a.co/mcp", true),
            ("https://a.co/mcp", "https://a.co/mcp/", true),
            ("https://a.co/mcp", "https://a.co/mcp?x=1", true),
            ("https://a.co/mcp", "https://a.co/mcp2", false),
            ("https://a.co/mcp/x", "https://a.co/mcp", false),
            ("https://b.co/mcp", "https://a.co/mcp", false),
            ("http://a.co/mcp", "https://a.co/mcp", false),
            ("https://a.co:8443/", "https://a.co/mcp", false),
        ] {
            assert_eq!(
                covers(&url(published), &url(asked)),
                fits,
                "{published} {asked}"
            );
        }
    }

    #[test]
    fn the_resource_does_not_carry_credentials() {
        let got = resource_url("https://ana:clave@a.co/mcp?x=1#y").unwrap();
        assert_eq!(got.as_str(), "https://a.co/mcp?x=1");
    }

    #[test]
    fn tokens_are_read_in_any_shape_and_errors_are_the_real_ones() {
        let read =
            |data: Value| parse_tokens(&data, StatusCode::OK).map(|t| (t.access, t.expires_at));
        let forever = Ok(("a".to_owned(), String::new()));
        for expires_in in [json!(null), json!("x"), json!(0)] {
            assert_eq!(
                read(json!({ "access_token": "a", "expires_in": expires_in })),
                forever
            );
        }
        assert_eq!(read(json!({ "access_token": "a" })), forever);
        for (expires_in, min, max) in [
            (json!("3600"), 3590, 3601),
            (json!(1e300), 999_999_000, 1_000_000_001),
            (json!(-5), -1, 1),
        ] {
            let (_, at) = read(json!({ "access_token": "a", "expires_in": expires_in })).unwrap();
            let within = from_now(Duration::seconds(min))..from_now(Duration::seconds(max));
            assert!(within.contains(&at), "{expires_in}: {at}");
        }
        assert_eq!(
            read(json!({ "error": "x", "error_description": "No va" })).unwrap_err(),
            "OAuth token error: No va"
        );
        for data in [
            json!({ "accessToken": "secreto" }),
            json!([]),
            json!({ "access_token": 1 }),
        ] {
            let error = read(data).unwrap_err();
            assert_eq!(error, "Token endpoint returned no access_token (HTTP 200).");
        }
        assert!(read(json!({ "access_token": "enc:v1:AAAA" })).is_err());
        assert!(read(json!({ "access_token": "a", "refresh_token": "enc:v2:AAAA" })).is_err());
        assert!(parse_tokens(&json!({ "access_token": "a" }), StatusCode::BAD_GATEWAY).is_err());
    }
}
