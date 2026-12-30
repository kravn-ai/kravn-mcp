//! Lo que comparten Jira, Jira Service Management y Confluence. Espejo de `plugins/atlassian.ts`.

use crate::plugins::api::{Host, Request};
use crate::plugins::js;
use crate::plugins::sdk::Config;
use anyhow::{anyhow, bail, Result};
use base64::prelude::{Engine, BASE64_STANDARD};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;
use url::{Host as UrlHost, Url};

#[derive(Debug)]
pub struct Site {
    pub base_url: String,
    email: String,
    token: String,
}

impl Site {
    pub fn read(config: &Config, service: &str) -> Result<Self> {
        let get = |name| js::arg(config, name);
        let (base_url, email, token) = (get("baseUrl"), get("email"), get("apiToken"));
        if base_url.is_empty() || email.is_empty() || token.is_empty() {
            bail!(
                "{service} is not configured. Set the Site URL (e.g. https://your-team.atlassian.net), your account \
                 Email, and an API Token (create one at https://id.atlassian.com/manage-profile/security/api-tokens)."
            );
        }
        Ok(Self {
            base_url: base_url_of(&base_url, "site URL, e.g. https://your-team.atlassian.net")?,
            email,
            token,
        })
    }

    pub async fn get(&self, host: &dyn Host, path: &str) -> Result<Value> {
        self.send(host, self.request("GET", path)).await
    }

    pub async fn post(&self, host: &dyn Host, path: &str, body: &Value) -> Result<Value> {
        self.send(host, self.request("POST", path).json(body)).await
    }

    pub async fn put(&self, host: &dyn Host, path: &str, body: &Value) -> Result<Value> {
        self.send(host, self.request("PUT", path).json(body)).await
    }

    pub fn request(&self, method: &'static str, path: &str) -> Request {
        let user = BASE64_STANDARD.encode(format!("{}:{}", self.email, self.token));
        Request::new(method, format!("{}{path}", self.base_url))
            .header("authorization", format!("Basic {user}"))
            .header("accept", "application/json")
    }

    pub async fn send(&self, host: &dyn Host, request: Request) -> Result<Value> {
        let reply = host.send(request).await?;
        match reply.status {
            401 | 403 => bail!(
                "Atlassian rejected the credentials (401/403). Check the email + API token and its permissions."
            ),
            404 => bail!("Not found (check the id / key / site URL)."),
            _ => {}
        }
        let data = match reply.json() {
            Value::Null => json!({}),
            data => data,
        };
        if reply.ok() {
            return Ok(data);
        }
        let join = |values: Vec<String>| values.join("; ");
        let messages = join(
            js::list(&data["errorMessages"])
                .iter()
                .map(js::text)
                .collect(),
        );
        let errors = data["errors"].as_object();
        let errors = errors.map_or(String::new(), |e| join(e.values().map(js::text).collect()));
        let found = [messages, errors, js::text(&data["message"])];
        let found = found.into_iter().find(|m| !m.is_empty());
        let message = found.unwrap_or_else(|| format!("Atlassian HTTP {}", reply.status));
        Err(anyhow!(js::clip(&message, 500)))
    }
}

/// Solo HTTPS, y nunca a esta misma máquina: el pedido lleva la credencial. Una red privada sí puede ser,
/// porque hay instalaciones propias. `example` completa el mensaje de una dirección mal escrita.
pub fn base_url_of(text: &str, example: &str) -> Result<String> {
    let url = Url::parse(text).map_err(|_| anyhow!("Invalid site URL. Use your {example}"))?;
    if url.scheme() != "https" {
        bail!("Site URL must use https.");
    }
    if let Some(UrlHost::Ipv6(_)) = url.host() {
        bail!("Site URL host is not allowed (use a hostname, not an IPv6 literal).");
    }
    if is_local(&url) {
        bail!("Site URL host is not allowed.");
    }
    Ok(url.origin().ascii_serialization())
}

/// Esta misma máquina, o la dirección de metadatos de una nube.
pub fn is_local(url: &Url) -> bool {
    match url.host() {
        Some(UrlHost::Ipv4(ip)) => ip.is_loopback() || ip.is_link_local() || ip.is_unspecified(),
        Some(UrlHost::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(UrlHost::Ipv6(_)) | None => true,
    }
}

/// Texto común como documento de Atlassian (ADF): un párrafo por línea.
pub fn to_adf(text: &str) -> Value {
    let line = |line: &str| {
        let content = if line.is_empty() {
            json!([])
        } else {
            json!([{ "type": "text", "text": line }])
        };
        json!({ "type": "paragraph", "content": content })
    };
    let content: Vec<_> = text.split('\n').map(line).collect();
    json!({ "type": "doc", "version": 1, "content": content })
}

/// Un documento ADF, o un texto como lo devuelven las instalaciones propias, como texto legible.
pub fn adf_to_text(node: &Value) -> String {
    if let Some(text) = node.as_str() {
        return text.to_owned();
    }
    let kind = node["type"].as_str().unwrap_or_default();
    match (kind, node["text"].as_str()) {
        ("text", Some(text)) => return text.to_owned(),
        ("hardBreak", _) => return "\n".into(),
        _ => {}
    }
    let inner: String = js::list(&node["content"]).iter().map(adf_to_text).collect();
    match kind {
        "paragraph" | "heading" => inner + "\n",
        "listItem" => format!("• {inner}"),
        _ => inner,
    }
}

/// El formato de página de Confluence (XHTML) como texto legible.
pub fn storage_to_text(html: &str) -> String {
    static STEPS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        let steps = [
            (r"(?i)<\s*br\s*/?>", "\n"),
            (r"(?i)</\s*(p|div|h[1-6]|li|tr)\s*>", "\n"),
            (r"<[^>]+>", ""),
            ("&nbsp;", " "),
            ("&amp;", "&"),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&quot;", "\""),
            ("&#39;", "'"),
            (r"\n{3,}", "\n\n"),
        ];
        steps.map(|(re, to)| (Regex::new(re).unwrap(), to)).into()
    });
    let mut text = html.to_owned();
    for (from, to) in STEPS.iter() {
        text = from.replace_all(&text, *to).into_owned();
    }
    text.trim().to_owned()
}

pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_only_goes_to_a_safe_site() {
        let base_url_of = |url| base_url_of(url, "site");
        let ok = base_url_of("https://Equipo.atlassian.net/wiki?x=1").unwrap();
        assert_eq!(ok, "https://equipo.atlassian.net");
        assert_eq!(
            base_url_of("https://10.0.0.5:8443/").unwrap(),
            "https://10.0.0.5:8443"
        );
        for url in [
            "http://a.com",
            "https://localhost",
            "https://x.localhost",
            "https://127.1",
            "https://0",
            "https://169.254.169.254",
            "https://[::1]",
            "nada",
        ] {
            assert!(base_url_of(url).is_err(), "{url}");
        }
    }

    #[test]
    fn documents_go_to_text_and_back() {
        assert_eq!(adf_to_text(&to_adf("uno\n\ndos")), "uno\n\ndos\n");
        assert_eq!(
            storage_to_text("<p>a &amp; b</p><p>c<br/>d</p>"),
            "a & b\nc\nd"
        );
    }
}
