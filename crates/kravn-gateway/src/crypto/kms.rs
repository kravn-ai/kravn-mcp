//! La clave de cifrado guardada con un KMS. Espejo de `crypto/kms/`.
//!
//! Kravn genera una clave de datos y el KMS la envuelve con otra que nunca sale de ahí. En la base queda solo
//! la envuelta (`app_keyring`), y al arrancar se la desenvuelve una vez. Si algo falla, Kravn no arranca:
//! seguir con otra clave dejaría credenciales que después nadie puede leer.

use super::{Encryptor, LENIENT};
use crate::config::{Azure, Kms, Vault};
use crate::db::{now, Store};
use crate::outbound::{read, reason, Outbound, Route};
use crate::params;
use crate::plugins::js::encode;
use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use reqwest::{RequestBuilder, Url};
use serde_json::{json, Value};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE: usize = 100_000;
const ENTRA: &str = "https://login.microsoftonline.com";

/// El cifrador de la instalación: con la clave del KMS si hay uno, o con la del secreto de arranque.
pub async fn encryptor(
    kms: Option<&Kms>,
    secret: &str,
    db: &Store,
    outbound: &Outbound,
) -> Result<Encryptor> {
    let encryptor = Encryptor::new(secret);
    let Some(kms) = kms else {
        return Ok(encryptor);
    };
    let provider = Provider {
        kms,
        outbound,
        entra: ENTRA,
    };
    let key = provider.data_key(db).await?;
    tracing::info!(
        provider = provider.id(),
        "key management: external KMS active (envelope encryption)"
    );
    Ok(encryptor.with_kms(&key))
}

struct Provider<'a> {
    kms: &'a Kms,
    outbound: &'a Outbound,
    entra: &'a str,
}

impl Provider<'_> {
    /// Cómo queda anotado en `app_keyring`.
    fn id(&self) -> &'static str {
        match self.kms {
            Kms::Vault(_) => "vault",
            Kms::Azure(_) => "azure",
        }
    }

    /// La clave de datos de esta instalación. La crea la primera vez.
    async fn data_key(&self, db: &Store) -> Result<[u8; 32]> {
        let id = self.id();
        if let Some(wrapped) = stored(id, db).await? {
            return self.unwrap(&wrapped).await;
        }
        let key: [u8; 32] = rand::random();
        let wrapped = self.wrap(&key).await?;
        let sql = "INSERT INTO app_keyring (id, provider, wrapped_dek, created_at) VALUES ('default', ?, ?, ?)";
        let Err(error) = db.run(sql, params![id, wrapped, now()]).await else {
            tracing::info!(
                provider = id,
                "key management: provisioned a new DEK (wrapped by the KMS)"
            );
            return Ok(key);
        };
        // Otra réplica pudo guardar la suya primero. Vale esa, para que todas cifren con la misma.
        let Some(wrapped) = stored(id, db).await? else {
            return Err(error);
        };
        tracing::warn!("key management: keyring insert raced; using the persisted DEK");
        self.unwrap(&wrapped).await
    }

    async fn wrap(&self, key: &[u8; 32]) -> Result<String> {
        match self.kms {
            Kms::Vault(vault) => {
                let body = json!({ "plaintext": STANDARD.encode(key) });
                let answer = self.vault(vault, "encrypt", body).await?;
                let wrapped = answer["data"]["ciphertext"].as_str();
                filled(wrapped, "vault: transit/encrypt returned no ciphertext")
            }
            Kms::Azure(azure) => {
                let key = URL_SAFE_NO_PAD.encode(key);
                let answer = self.azure(azure, "wrapkey", &key).await?;
                filled(answer["value"].as_str(), "azure: wrapkey returned no value")
            }
        }
    }

    async fn unwrap(&self, wrapped: &str) -> Result<[u8; 32]> {
        let id = self.id();
        let key = match self.kms {
            Kms::Vault(vault) => {
                let body = json!({ "ciphertext": wrapped });
                let answer = self.vault(vault, "decrypt", body).await?;
                let key = answer["data"]["plaintext"].as_str();
                filled(key, "vault: transit/decrypt returned no plaintext")?
            }
            Kms::Azure(azure) => {
                let answer = self.azure(azure, "unwrapkey", wrapped).await?;
                filled(
                    answer["value"].as_str(),
                    "azure: unwrapkey returned no value",
                )?
            }
        };
        // Como Node, que acepta los dos alfabetos de base64.
        let key = LENIENT.decode(key.replace('-', "+").replace('_', "/"));
        let key = key.map_err(|_| anyhow!("{id}: unwrapped DEK is not base64"))?;
        let len = key.len();
        key.try_into()
            .map_err(|_| anyhow!("{id}: unwrapped DEK is not 32 bytes (got {len})"))
    }

    /// Cifra o descifra con una clave que queda en Vault.
    async fn vault(&self, vault: &Vault, action: &str, body: Value) -> Result<Value> {
        let key = encode(&vault.key);
        let url = format!("{}/v1/transit/{action}/{key}", vault.addr);
        let mut request = self.post(&url)?.header("x-vault-token", &vault.token.0);
        if let Some(namespace) = &vault.namespace {
            request = request.header("x-vault-namespace", namespace);
        }
        send(&url, request.json(&body)).await
    }

    /// Envuelve o desenvuelve con una clave RSA que queda en la bóveda.
    async fn azure(&self, azure: &Azure, action: &str, value: &str) -> Result<Value> {
        let tenant = encode(&azure.tenant_id);
        let url = format!("{}/{tenant}/oauth2/v2.0/token", self.entra);
        let login = self.post(&url)?.form(&[
            ("client_id", azure.client_id.as_str()),
            ("client_secret", azure.client_secret.0.as_str()),
            ("scope", "https://vault.azure.net/.default"),
            ("grant_type", "client_credentials"),
        ]);
        let answer = send(&url, login).await.context("azure: no access token")?;
        let token = answer["access_token"].as_str();
        let token = filled(token, "azure: no access_token from Entra")?;

        let url = format!(
            "{}/keys/{}/{action}?api-version=7.4",
            azure.vault_url, azure.key
        );
        let body = json!({ "alg": "RSA-OAEP-256", "value": value });
        let request = self.post(&url)?.bearer_auth(token).json(&body);
        send(&url, request).await
    }

    fn post(&self, url: &str) -> Result<RequestBuilder> {
        let request = self.outbound.post(url, &Route::operator())?;
        Ok(request.timeout(TIMEOUT))
    }
}

fn filled(value: Option<&str>, missing: &str) -> Result<String> {
    let value = value.filter(|v| !v.is_empty());
    Ok(value.with_context(|| missing.to_owned())?.to_owned())
}

/// La clave envuelta que hay guardada.
async fn stored(id: &str, db: &Store) -> Result<Option<String>> {
    let sql = "SELECT provider, wrapped_dek FROM app_keyring WHERE id = 'default'";
    let Some(row) = db.get(sql, params![]).await? else {
        return Ok(None);
    };
    let provider: String = row.text("provider")?;
    if provider != id {
        bail!("app_keyring was created with KMS provider '{provider}' but KRAVN_KMS_PROVIDER is '{id}'. Changing KMS providers requires a re-key migration, not a config swap.");
    }
    Ok(Some(row.text("wrapped_dek")?))
}

async fn send(url: &str, request: RequestBuilder) -> Result<Value> {
    let host = Url::parse(url).ok();
    let host = host.as_ref().and_then(Url::host_str).unwrap_or("kms");
    let res = request.send().await;
    let res = res.map_err(|e| anyhow!("KMS request to {host} failed: {}", reason(&e)))?;
    let status = res.status();
    let body = read(res, MAX_RESPONSE).await;
    let body = body.with_context(|| format!("KMS response from {host} could not be read"))?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&body);
        let start: String = text.chars().take(300).collect();
        bail!(
            "KMS request to {host} returned {}: {start}",
            status.as_u16()
        );
    }
    serde_json::from_slice(&body).map_err(|_| anyhow!("KMS response from {host} was not JSON"))
}

#[cfg(test)]
mod tests;
