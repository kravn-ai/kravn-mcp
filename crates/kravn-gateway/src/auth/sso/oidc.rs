//! OpenID Connect: hace lo que hacía `openid-client` con la configuración del TS. Código de autorización con
//! PKCE, y un ID token firmado con RS256 por las claves que publica el proveedor.

use super::OAuthProvider;
use crate::http::error::ApiError;
use crate::outbound::{read, reason, Outbound, Route};
use crate::plugins::js::{clip, encode};
use base64::{engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::{crypto, Algorithm, DecodingKey};
use reqwest::{RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use time::OffsetDateTime;
use url::Url;

/// Cuánto se confía en lo que publicó el proveedor sin volver a preguntar. También es lo que tarda en dejar
/// de valer una clave que retiró.
const FRESH: Duration = Duration::from_secs(60 * 60);
/// Una clave desconocida hace pedir las claves de nuevo, pero no más seguido que esto.
const RELOAD_KEYS_EVERY: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ANSWER: usize = 1024 * 1024;

/// Un ingreso empezado, que espera la vuelta del navegador. Se guarda del lado del servidor.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub provider_id: String,
    pub verifier: String,
    pub nonce: String,
    pub redirect_uri: String,
    /// A cuál de los dos paneles vuelve.
    pub return_to: String,
}

/// Quién ingresó, según el proveedor.
#[derive(Debug, PartialEq)]
pub struct Identity {
    pub email: String,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Metadata {
    issuer: String,
    #[serde(default)]
    authorization_endpoint: String,
    #[serde(default)]
    token_endpoint: String,
    #[serde(default)]
    userinfo_endpoint: String,
    #[serde(default)]
    jwks_uri: String,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Jwk {
    kty: String,
    kid: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    alg: Option<String>,
    n: String,
    e: String,
}

struct Keys {
    list: Vec<Jwk>,
    loaded: Option<Instant>,
}

struct Known {
    metadata: Metadata,
    keys: tokio::sync::Mutex<Keys>,
    loaded: Instant,
}

/// Los proveedores ya consultados, por la dirección de su documento.
pub struct Oidc {
    outbound: Arc<Outbound>,
    known: Mutex<HashMap<String, Arc<Known>>>,
}

fn failed(message: impl Into<String>) -> ApiError {
    ApiError::bad_request("sso_failed", message)
}

fn random() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

fn hash(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

impl Oidc {
    pub fn new(outbound: Arc<Outbound>) -> Self {
        Self {
            outbound,
            known: Mutex::default(),
        }
    }

    /// Un cambio de configuración vale enseguida.
    pub fn forget(&self) {
        self.known.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// La dirección a la que se manda el navegador, y lo que hay que recordar hasta que vuelva, con su clave.
    pub async fn start(
        &self,
        provider: &OAuthProvider,
        redirect_uri: String,
        return_to: &str,
    ) -> Result<(String, String, Pending), ApiError> {
        let known = self.discover(&provider.discovery_url).await?;
        let mut url = secure(
            "authorization_endpoint",
            &known.metadata.authorization_endpoint,
        )?;
        let state = random();
        let pending = Pending {
            provider_id: provider.id.clone(),
            verifier: random(),
            nonce: random(),
            redirect_uri,
            return_to: return_to.to_owned(),
        };
        let scope = if provider.scopes.is_empty() {
            "openid email profile".to_owned()
        } else {
            provider.scopes.join(" ")
        };
        let challenge = URL_SAFE_NO_PAD.encode(hash(&pending.verifier));
        let ours = [
            ("client_id", provider.client_id.as_str()),
            ("scope", &scope),
            ("response_type", "code"),
            ("redirect_uri", &pending.redirect_uri),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("nonce", &pending.nonce),
        ];
        let kept: Vec<(String, String)> = url
            .query_pairs()
            .into_owned()
            .filter(|(name, _)| ours.iter().all(|(own, _)| own != name))
            .collect();
        url.query_pairs_mut()
            .clear()
            .extend_pairs(kept)
            .extend_pairs(ours);
        // Hay proveedores que no entienden un `+` como espacio. El signo mismo ya va como `%2B`.
        let url = String::from(url).replace('+', "%20");
        Ok((url, state, pending))
    }

    /// Termina el ingreso con lo que trajo el navegador. El estado ya lo comprobó quien llama.
    pub async fn finish(
        &self,
        provider: &OAuthProvider,
        secret: &str,
        pending: &Pending,
        answer: impl Fn(&str) -> Option<String>,
    ) -> Result<Identity, ApiError> {
        let known = self.discover(&provider.discovery_url).await?;
        let metadata = &known.metadata;
        match answer("iss") {
            Some(iss) if iss != metadata.issuer => {
                let expected = &metadata.issuer;
                return Err(failed(format!(
                    "iss mismatch, expected {expected}, got: {iss}"
                )));
            }
            None if metadata.authorization_response_iss_parameter_supported => {
                return Err(failed("iss missing from the response"));
            }
            _ => {}
        }
        if let Some(error) = answer("error") {
            let detail = answer("error_description");
            return Err(failed(refusal(&error, detail.as_deref())));
        }
        let code = answer("code").ok_or_else(|| failed("code missing from response"))?;

        let tokens = self
            .exchange(metadata, provider, secret, pending, &code)
            .await?;
        let text = |name: &str| tokens[name].as_str().filter(|t| !t.is_empty());
        let id_token =
            text("id_token").ok_or_else(|| failed("id_token not present in TokenSet"))?;
        let access_token =
            text("access_token").ok_or_else(|| failed("access_token not present in TokenSet"))?;
        let claims = self.verified_claims(&known, id_token).await?;
        let expected = Expected {
            issuer: &metadata.issuer,
            client_id: &provider.client_id,
            nonce: &pending.nonce,
            access_token,
        };
        let now = OffsetDateTime::now_utc().unix_timestamp();
        check_claims(&claims, &expected, now)?;

        let url = secure("userinfo_endpoint", &metadata.userinfo_endpoint)?;
        let request = self.outbound.get(url.as_str(), &Route::default());
        let info = fetch(request.map(|r| r.bearer_auth(access_token))).await?;
        if info["sub"] != claims["sub"] {
            return Err(failed(
                "userinfo sub mismatch: it is not about who signed in",
            ));
        }
        identity(&info, &claims, metadata.issuer.contains(TENANT))
    }

    async fn exchange(
        &self,
        metadata: &Metadata,
        provider: &OAuthProvider,
        secret: &str,
        pending: &Pending,
        code: &str,
    ) -> Result<Value, ApiError> {
        let url = secure("token_endpoint", &metadata.token_endpoint)?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &pending.redirect_uri),
            ("code_verifier", &pending.verifier),
        ];
        let supports = |method: &str| {
            let methods = metadata.token_endpoint_auth_methods_supported.as_ref();
            methods.is_some_and(|m| m.iter().any(|m| m == method))
        };
        let in_form = supports("client_secret_post") && !supports("client_secret_basic");
        let mut request = self.outbound.post(url.as_str(), &Route::default());
        if in_form {
            form.push(("client_id", &provider.client_id));
            form.push(("client_secret", secret));
        } else {
            // El estándar pide codificarlos antes de unirlos: pueden traer `:` o caracteres raros.
            let part = |text: &str| encode(text).replace("%20", "+");
            let pair = format!("{}:{}", part(&provider.client_id), part(secret));
            let header = format!("Basic {}", STANDARD.encode(pair));
            request = request.map(|r| r.header("authorization", header));
        }
        fetch(request.map(|r| r.form(&form))).await
    }

    async fn discover(&self, discovery_url: &str) -> Result<Arc<Known>, ApiError> {
        let lock = || self.known.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = lock().get(discovery_url) {
            if known.loaded.elapsed() < FRESH {
                return Ok(known.clone());
            }
        }
        let url = self.discovery_document(discovery_url)?;
        let document = fetch(self.outbound.get(url.as_str(), &Route::default())).await?;
        let metadata = serde_json::from_value(document)
            .map_err(|_| failed("The OIDC discovery document is not valid."))?;
        let known = Arc::new(Known {
            metadata,
            keys: tokio::sync::Mutex::new(Keys {
                list: Vec::new(),
                loaded: None,
            }),
            loaded: Instant::now(),
        });
        lock().insert(discovery_url.to_owned(), known.clone());
        Ok(known)
    }

    /// Tiene que ser HTTPS y estar afuera: esta dirección no puede ser la de la red interna. Un nombre que
    /// resuelve hacia adentro lo decide `Outbound` al conectar, según la configuración.
    fn discovery_document(&self, raw: &str) -> Result<Url, ApiError> {
        let refuse = |message| ApiError::bad_request("bad_discovery", message);
        let mut url = Url::parse(raw).map_err(|_| refuse("Invalid OIDC discovery URL."))?;
        if url.scheme() != "https" {
            return Err(refuse("OIDC discovery URL must be https."));
        }
        let host = url.host_str().unwrap_or_default();
        let local = host == "localhost"
            || [".localhost", ".internal", ".local"]
                .iter()
                .any(|end| host.ends_with(end));
        if local || self.outbound.check(raw, true).is_err() {
            return Err(refuse("OIDC discovery URL host is not allowed."));
        }
        if !url.path().contains("/.well-known/") {
            let base = url.path().trim_end_matches('/');
            let path = format!("{base}/.well-known/openid-configuration");
            url.set_path(&path);
        }
        Ok(url)
    }

    /// El contenido del ID token, con la firma comprobada y nada más.
    async fn verified_claims(&self, known: &Known, token: &str) -> Result<Value, ApiError> {
        let invalid = || failed("failed to decode JWT");
        let parts: Vec<&str> = token.split('.').collect();
        let [header, payload, signature] = parts[..] else {
            return Err(invalid());
        };
        let json = |part: &str| -> Option<Value> {
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).ok()?).ok()
        };
        let head = json(header).ok_or_else(invalid)?;
        // El algoritmo lo fija Kravn, no el token: si no, uno firmado con la clave pública como si fuera un
        // secreto, o sin firma, pasaría por bueno.
        if head["alg"] != "RS256" {
            return Err(failed(format!(
                "unexpected JWT alg received, expected RS256, got: {}",
                clip(head["alg"].as_str().unwrap_or_default(), 20)
            )));
        }
        if head.get("crit").is_some() {
            return Err(failed("the JWT uses an extension that is not supported"));
        }
        let kid = head["kid"].as_str();
        let signed = format!("{header}.{payload}");
        for key in self.keys_for(known, kid).await? {
            let Ok(key) = DecodingKey::from_rsa_components(&key.n, &key.e) else {
                continue;
            };
            let valid = crypto::verify(signature, signed.as_bytes(), &key, Algorithm::RS256);
            if valid.unwrap_or(false) {
                return json(payload).filter(Value::is_object).ok_or_else(invalid);
            }
        }
        Err(failed("failed to validate JWT signature"))
    }

    /// Las claves que pueden haber firmado un token. Si no hay ninguna, el proveedor pudo haber cambiado de
    /// clave: se piden de nuevo.
    async fn keys_for(&self, known: &Known, kid: Option<&str>) -> Result<Vec<Jwk>, ApiError> {
        let mut keys = known.keys.lock().await;
        let mut found = matching(&keys.list, kid);
        let can_reload = keys
            .loaded
            .is_none_or(|at| at.elapsed() >= RELOAD_KEYS_EVERY);
        if found.is_empty() && can_reload {
            let url = secure("jwks_uri", &known.metadata.jwks_uri)?;
            let answer = fetch(self.outbound.get(url.as_str(), &Route::default())).await?;
            let list = answer["keys"].as_array().cloned().unwrap_or_default();
            // Las de otros tipos, o las que no se entienden, no impiden usar las demás.
            keys.list = list
                .into_iter()
                .filter_map(|key| serde_json::from_value(key).ok())
                .collect();
            keys.loaded = Some(Instant::now());
            found = matching(&keys.list, kid);
        }
        match found.len() {
            0 => Err(failed("no valid key found in issuer's jwks_uri")),
            1 => Ok(found),
            _ if kid.is_some() => Ok(found),
            _ => Err(failed(
                "multiple matching keys found in issuer's jwks_uri, kid must be provided in this case",
            )),
        }
    }
}

fn matching(keys: &[Jwk], kid: Option<&str>) -> Vec<Jwk> {
    let is =
        |value: &Option<String>, expected: &str| value.as_deref().is_none_or(|v| v == expected);
    keys.iter()
        .filter(|k| k.kty == "RSA" && is(&k.usage, "sig") && is(&k.alg, "RS256"))
        .filter(|k| kid.is_none() || k.kid.as_deref() == kid)
        .cloned()
        .collect()
}

/// Por estas direcciones pasan el secreto del cliente, los tokens y las claves: sin TLS, cualquiera en el
/// medio podría cambiarlas.
fn secure(name: &str, raw: &str) -> Result<Url, ApiError> {
    if raw.is_empty() {
        return Err(failed(format!("{name} must be configured on the issuer")));
    }
    match Url::parse(raw) {
        Ok(url) if url.scheme() == "https" => Ok(url),
        _ => Err(failed(format!(
            "the {name} of the identity provider must be an https URL"
        ))),
    }
}

fn refusal(error: &str, detail: Option<&str>) -> String {
    let text = match detail {
        Some(detail) => format!("{error} ({detail})"),
        None => error.to_owned(),
    };
    clip(&text, 500)
}

/// Un pedido al proveedor. Por qué no se pudo conectar va al log: esta respuesta la ve cualquiera.
async fn fetch(request: anyhow::Result<RequestBuilder>) -> Result<Value, ApiError> {
    let unreachable = |detail: String| {
        tracing::warn!(error = detail, "cannot reach the identity provider");
        failed("Could not reach the identity provider.")
    };
    let request = request.map_err(|e| unreachable(e.to_string()))?;
    let request = request
        .header("accept", "application/json")
        .timeout(TIMEOUT);
    let answer = request.send().await.map_err(|e| unreachable(reason(&e)))?;
    let status = answer.status();
    let body = read(answer, MAX_ANSWER)
        .await
        .map_err(|e| unreachable(e.to_string()))?;
    let body: Option<Value> = serde_json::from_slice(&body).ok();
    if status != StatusCode::OK {
        let error = body.as_ref().and_then(|b| b["error"].as_str());
        return Err(failed(match error {
            Some(error) if !error.is_empty() => {
                let detail = body.as_ref().and_then(|b| b["error_description"].as_str());
                refusal(error, detail)
            }
            _ => format!("expected 200 OK, got: {status}"),
        }));
    }
    body.filter(Value::is_object)
        .ok_or_else(|| failed("The identity provider did not answer with JSON."))
}

struct Expected<'a> {
    issuer: &'a str,
    client_id: &'a str,
    nonce: &'a str,
    access_token: &'a str,
}

/// En Entra, cuando la aplicación acepta cuentas de cualquier organización, el emisor lleva este hueco.
const TENANT: &str = "{tenantid}";

fn check_claims(claims: &Value, expected: &Expected, now: i64) -> Result<(), ApiError> {
    let text = |name: &str| claims[name].as_str().unwrap_or_default();
    let number = |name: &str| {
        claims[name]
            .as_f64()
            .ok_or_else(|| failed(format!("JWT {name} claim must be a JSON numeric value")))
    };
    let issuer = expected.issuer.replace(TENANT, text("tid"));
    if text("iss") != issuer {
        return Err(failed(format!(
            "unexpected iss value, expected {issuer}, got: {}",
            clip(text("iss"), 200)
        )));
    }
    if text("sub").is_empty() {
        return Err(failed("missing required JWT property sub"));
    }
    number("iat")?;
    if claims.get("nbf").is_some() && number("nbf")? > now as f64 {
        return Err(failed("JWT not active yet"));
    }
    if now as f64 >= number("exp")? {
        return Err(failed("JWT expired"));
    }
    let client_id = expected.client_id;
    let (for_us, others) = match &claims["aud"] {
        Value::String(one) => (one == client_id, false),
        Value::Array(list) => (list.iter().any(|a| a == client_id), list.len() > 1),
        _ => (false, false),
    };
    if !for_us {
        return Err(failed(format!("aud mismatch, expected {client_id}")));
    }
    // Con varios destinatarios, `azp` dice para cuál se emitió.
    match claims.get("azp") {
        None if others => return Err(failed("missing required JWT property azp")),
        Some(azp) if azp != client_id => return Err(failed("azp mismatch")),
        _ => {}
    }
    if text("nonce") != expected.nonce {
        return Err(failed("nonce mismatch"));
    }
    if let Some(at_hash) = claims.get("at_hash") {
        let half = &hash(expected.access_token)[..16];
        if at_hash.as_str() != Some(&URL_SAFE_NO_PAD.encode(half)) {
            return Err(failed("at_hash mismatch"));
        }
    }
    Ok(())
}

/// Solo vale un correo que el proveedor no marque como sin verificar: la cuenta, y quién es administrador,
/// se deciden por él.
///
/// Si el proveedor atiende a cualquier organización, además tiene que decir que lo verificó: el
/// administrador de una organización ajena puede escribir el correo que quiera en sus cuentas.
fn identity(info: &Value, claims: &Value, any_tenant: bool) -> Result<Identity, ApiError> {
    let text = |name: &str| info[name].as_str().map(str::trim).filter(|t| !t.is_empty());
    let email = text("email").ok_or_else(|| {
        ApiError::bad_request("no_email", "The identity provider did not return an email.")
    })?;
    let is_true =
        |value: &Value| matches!(value.as_str(), Some("true" | "1")) || value == true || value == 1;
    let verified = match info.get("email_verified").filter(|v| !v.is_null()) {
        Some(value) => is_true(value),
        None => !any_tenant || is_true(&claims["xms_edov"]),
    };
    if !verified {
        return Err(ApiError::forbidden(
            "email_unverified",
            "Your identity provider has not verified this email address.",
        ));
    }
    Ok(Identity {
        email: email.to_owned(),
        name: text("name").unwrap_or(email).to_owned(),
    })
}
