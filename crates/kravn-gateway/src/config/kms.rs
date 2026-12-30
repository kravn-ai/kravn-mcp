//! `KRAVN_KMS_*`: dónde está la clave que protege a la de cifrado.

use super::{absolute_url, Hidden};
use anyhow::{bail, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kms {
    Vault(Vault),
    Azure(Azure),
}

/// El motor Transit de HashiCorp Vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vault {
    pub addr: String,
    pub token: Hidden,
    pub key: String,
    pub namespace: Option<String>,
}

/// Azure Key Vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Azure {
    pub vault_url: String,
    /// `nombre`, o `nombre/versión`.
    pub key: String,
    pub tenant_id: String,
    pub client_id: String,
    pub client_secret: Hidden,
}

impl Kms {
    /// Vacío si la clave de cifrado sale del secreto de arranque. Si falta un dato se corta el arranque: seguir sería cifrar con otra clave.
    pub fn resolve(provider: &str, get: impl Fn(&str) -> String) -> Result<Option<Self>> {
        Ok(Some(match provider {
            "vault" => {
                let addr = absolute_url("KRAVN_KMS_VAULT_ADDR", &get("KRAVN_KMS_VAULT_ADDR"))?;
                let token = get("KRAVN_KMS_VAULT_TOKEN");
                let key = get("KRAVN_KMS_VAULT_KEY");
                if [&addr, &token, &key].iter().any(|v| v.is_empty()) {
                    bail!("KRAVN_KMS_PROVIDER=vault requires KRAVN_KMS_VAULT_ADDR (http(s) URL), KRAVN_KMS_VAULT_TOKEN and KRAVN_KMS_VAULT_KEY");
                }
                let namespace = get("KRAVN_KMS_VAULT_NAMESPACE").trim().to_owned();
                Self::Vault(Vault {
                    addr,
                    token: Hidden(token),
                    key,
                    namespace: Some(namespace).filter(|n| !n.is_empty()),
                })
            }
            "azure" => {
                let name = "KRAVN_KMS_AZURE_VAULT_URL";
                let vault_url = absolute_url(name, &get(name))?;
                let key = get("KRAVN_KMS_AZURE_KEY");
                let tenant_id = get("KRAVN_KMS_AZURE_TENANT_ID");
                let client_id = get("KRAVN_KMS_AZURE_CLIENT_ID");
                let client_secret = get("KRAVN_KMS_AZURE_CLIENT_SECRET");
                let all = [&vault_url, &key, &tenant_id, &client_id, &client_secret];
                if all.iter().any(|v| v.is_empty()) {
                    bail!("KRAVN_KMS_PROVIDER=azure requires KRAVN_KMS_AZURE_VAULT_URL, KRAVN_KMS_AZURE_KEY, KRAVN_KMS_AZURE_TENANT_ID, KRAVN_KMS_AZURE_CLIENT_ID and KRAVN_KMS_AZURE_CLIENT_SECRET");
                }
                Self::Azure(Azure {
                    vault_url,
                    key,
                    tenant_id,
                    client_id,
                    client_secret: Hidden(client_secret),
                })
            }
            _ => return Ok(None),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VAULT: [(&str, &str); 3] = [
        ("KRAVN_KMS_VAULT_ADDR", "https://vault.internal:8200/"),
        ("KRAVN_KMS_VAULT_TOKEN", "hvs.secreto"),
        ("KRAVN_KMS_VAULT_KEY", "kravn"),
    ];
    const AZURE: [(&str, &str); 5] = [
        ("KRAVN_KMS_AZURE_VAULT_URL", "https://k.vault.azure.net"),
        ("KRAVN_KMS_AZURE_KEY", "kek/v1"),
        ("KRAVN_KMS_AZURE_TENANT_ID", "t"),
        ("KRAVN_KMS_AZURE_CLIENT_ID", "c"),
        ("KRAVN_KMS_AZURE_CLIENT_SECRET", "secreto"),
    ];

    fn resolve(provider: &str, vars: &[(&str, &str)]) -> Result<Option<Kms>> {
        Kms::resolve(provider, |name| {
            let found = vars.iter().find(|(k, _)| *k == name);
            found.map(|(_, v)| v.to_string()).unwrap_or_default()
        })
    }

    #[test]
    fn a_provider_needs_all_its_data() {
        assert_eq!(resolve("none", &[]).unwrap(), None);
        for (provider, vars) in [("vault", &VAULT[..]), ("azure", &AZURE[..])] {
            assert!(resolve(provider, vars).is_ok());
            for missing in vars {
                let rest: Vec<_> = vars.iter().filter(|v| *v != missing).copied().collect();
                let error = resolve(provider, &rest).unwrap_err().to_string();
                assert!(error.contains(missing.0), "{error}");
            }
        }
    }

    #[test]
    fn credentials_do_not_show_up_when_printed() {
        for (provider, vars) in [("vault", &VAULT[..]), ("azure", &AZURE[..])] {
            let kms = resolve(provider, vars).unwrap();
            assert!(!format!("{kms:?}").contains("secreto"));
        }
    }
}
