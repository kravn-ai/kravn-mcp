//! Microsoft Graph con la credencial de una aplicación. Lo comparten Outlook, SharePoint y Teams.

use super::oauth::Tokens;
use crate::plugins::api::{Host, Request};
use crate::plugins::js;
use crate::plugins::sdk::Config;
use anyhow::{anyhow, bail, Result};
use serde_json::Value;

const GRAPH: &str = "https://graph.microsoft.com/v1.0";

pub struct Application {
    tenant: String,
    client: String,
    secret: String,
}

impl Application {
    /// `None` si falta algo.
    pub fn read(config: &Config) -> Option<Self> {
        let get = |name| Some(js::arg(config, name)).filter(|v| !v.is_empty());
        Some(Self {
            tenant: get("tenantId")?,
            client: get("clientId")?,
            secret: get("clientSecret")?,
        })
    }

    /// Un token para Graph. `unreachable` va delante del motivo si no se pudo conectar.
    pub async fn token(
        &self,
        host: &dyn Host,
        tokens: &Tokens,
        unreachable: &str,
    ) -> Result<String> {
        let credentials = [&*self.tenant, &*self.client, &*self.secret];
        if let Some(token) = tokens.get(host, &credentials) {
            return Ok(token);
        }
        let url = format!(
            "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
            js::encode(&self.tenant)
        );
        let request = Request::new("POST", url).form(&[
            ("client_id", &self.client),
            ("client_secret", &self.secret),
            ("scope", "https://graph.microsoft.com/.default"),
            ("grant_type", "client_credentials"),
        ]);
        let reply = host.send(request).await;
        let reply = reply.map_err(|e| anyhow!("{unreachable}{e}"))?;
        let body = reply.json();
        let token = js::first([&body["access_token"]]);
        if !reply.ok() || token.is_empty() {
            let said = js::first([&body["error_description"]]);
            bail!(
                "Microsoft sign-in failed: {}",
                or_status(said, "", reply.status)
            );
        }
        tokens.put(host, &credentials, &token, &body["expires_in"]);
        Ok(token)
    }
}

/// La dirección de algo de Graph. Un `..` que mande un agente saldría de la ruta y llegaría a otros datos de la
/// empresa con la misma credencial.
pub fn url(path: &str) -> Result<String> {
    let route = path.split('?').next().unwrap_or_default();
    if route
        .split('/')
        .any(|part| part.trim_end_matches(':') == ".." || part == ".")
    {
        bail!("Not a valid id or path.");
    }
    Ok(format!("{GRAPH}{path}"))
}

/// Lo que Graph dice de un error.
pub fn error_of(body: &Value, status: u16) -> String {
    or_status(js::first([&body["error"]["message"]]), "Graph ", status)
}

fn or_status(said: String, from: &str, status: u16) -> String {
    if said.is_empty() {
        format!("{from}HTTP {status}")
    } else {
        said
    }
}
