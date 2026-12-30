//! Aprovisionamiento desde el directorio de la empresa: el acceso y con qué rol se crean las cuentas. Espejo
//! de `scim/scim.service.ts`.

use crate::crypto::same_secret;
use crate::db::settings::{read, write, Document};
use crate::db::Store;
use anyhow::{Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Se guarda aparte de la configuración general, para que no salga por `/api/settings`. Del token, solo el
/// hash.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Scim {
    pub enabled: bool,
    token_hash: String,
    default_role: String,
}

impl Default for Scim {
    fn default() -> Self {
        Self {
            enabled: false,
            token_hash: String::new(),
            default_role: "viewer".into(),
        }
    }
}

fn hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

impl Scim {
    pub async fn load(db: &Store) -> Result<Self> {
        match read(db, Document::Scim).await? {
            Some(stored) => {
                serde_json::from_str(&stored).context("stored SCIM configuration is not readable")
            }
            None => Ok(Self::default()),
        }
    }

    pub async fn save(&self, db: &Store) -> Result<()> {
        write(db, Document::Scim, &serde_json::to_string(self)?).await
    }

    /// El directorio nunca crea administradores, diga lo que diga lo guardado.
    pub fn role(&self) -> &str {
        if self.default_role == "admin" {
            "editor"
        } else {
            &self.default_role
        }
    }

    pub fn set_role(&mut self, role: &str) {
        self.default_role = role.to_owned();
    }

    pub fn status(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "hasToken": !self.token_hash.is_empty(),
            "defaultRole": self.role(),
        })
    }

    /// Cambia el token y prende el aprovisionamiento. El token se ve una sola vez.
    pub fn rotate_token(&mut self) -> String {
        let secret = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let token = format!("scim_{secret}");
        self.token_hash = hash(&token);
        self.enabled = true;
        token
    }

    pub fn clear_token(&mut self) {
        self.token_hash.clear();
        self.enabled = false;
    }

    pub fn accepts(&self, token: &str) -> bool {
        let ready = self.enabled && !self.token_hash.is_empty() && !token.is_empty();
        ready && same_secret(&hash(token), &self.token_hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;

    #[tokio::test]
    async fn only_the_current_token_enters_and_only_while_enabled() {
        for db in stores().await {
            let mut scim = Scim::load(&db).await.unwrap();
            assert!(!scim.accepts("") && !scim.accepts("x"));
            let old = scim.rotate_token();
            let token = scim.rotate_token();
            scim.save(&db).await.unwrap();
            let stored = read(&db, Document::Scim).await.unwrap().unwrap();
            assert!(!stored.contains(&token));
            let mut scim = Scim::load(&db).await.unwrap();
            assert!(scim.accepts(&token) && !scim.accepts(&old));
            scim.enabled = false;
            assert!(!scim.accepts(&token));
            scim.enabled = true;
            scim.clear_token();
            assert!(!scim.accepts(&token) && !scim.accepts(""));
        }
    }

    #[tokio::test]
    async fn a_damaged_configuration_does_not_open_the_door() {
        for db in stores().await {
            write(&db, Document::Scim, "{roto").await.unwrap();
            assert!(Scim::load(&db).await.is_err());
        }
    }

    #[test]
    fn it_never_makes_administrators() {
        let mut scim = Scim::default();
        assert_eq!(scim.role(), "viewer");
        scim.set_role("admin");
        assert_eq!(scim.role(), "editor");
        let stored: Scim = serde_json::from_str(r#"{"defaultRole":"admin"}"#).unwrap();
        assert_eq!(stored.role(), "editor");
    }
}
