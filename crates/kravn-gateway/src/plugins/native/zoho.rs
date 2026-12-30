//! Zoho CRM. Espejo de `plugins/zoho.ts`.

use crate::plugins::api::{Host, Request};
use crate::plugins::cache::{Cache, Key};
use crate::plugins::js::{
    arg, clip, first, json_arg, limit, list, number, pretty, raw_arg, text, text_or, truthy,
};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use form_urlencoded::Serializer;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};
use time::Duration;
use url::Url;

/// Quién da los tokens en cada región.
const ACCOUNTS: [(&str, &str); 7] = [
    ("US", "https://accounts.zoho.com"),
    ("EU", "https://accounts.zoho.eu"),
    ("IN", "https://accounts.zoho.in"),
    ("AU", "https://accounts.zoho.com.au"),
    ("JP", "https://accounts.zoho.jp"),
    ("CA", "https://accounts.zohocloud.ca"),
    ("CN", "https://accounts.zoho.com.cn"),
];
/// Dónde puede estar la API. La dirección viene en la respuesta del token: nada fuera de acá.
const API_DOMAINS: [&str; 7] = [
    "zohoapis.com",
    "zohoapis.eu",
    "zohoapis.in",
    "zohoapis.com.au",
    "zohoapis.jp",
    "zohoapis.ca",
    "zohoapis.com.cn",
];
/// Las búsquedas directas de los módulos comunes: herramienta, módulo y campos.
const MODULES: [(&str, &str, &str); 4] = [
    (
        "zoho_crm_leads",
        "Leads",
        "Last_Name,First_Name,Company,Email,Phone,Lead_Status,Lead_Source",
    ),
    (
        "zoho_crm_contacts",
        "Contacts",
        "Last_Name,First_Name,Email,Phone,Account_Name,Title",
    ),
    (
        "zoho_crm_accounts",
        "Accounts",
        "Account_Name,Phone,Website,Industry,Billing_City",
    ),
    (
        "zoho_crm_deals",
        "Deals",
        "Deal_Name,Stage,Amount,Closing_Date,Account_Name,Pipeline",
    ),
];

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("zoho.json")));

pub struct Zoho {
    host: Arc<dyn Host>,
    tokens: Cache<Token>,
}

#[derive(Clone)]
struct Token {
    secret: String,
    api: String,
}

impl Zoho {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            tokens: Cache::default(),
        }
    }
}

#[async_trait]
impl Server for Zoho {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

struct Account {
    accounts: &'static str,
    client: String,
    secret: String,
    refresh: String,
}

impl Account {
    fn read(config: &Config) -> Result<Self> {
        let region = arg(config, "region").to_uppercase();
        let accounts = ACCOUNTS.iter().find(|(name, _)| *name == region);
        let get = |name| Some(arg(config, name)).filter(|v| !v.is_empty());
        let account = || {
            Some(Self {
                accounts: accounts?.1,
                client: get("clientId")?,
                secret: get("clientSecret")?,
                refresh: get("refreshToken")?,
            })
        };
        account().ok_or_else(|| {
            anyhow!(
                "Zoho CRM is not configured. Set the Data center, Client ID, Client Secret and Refresh Token (from \
                 a Self Client in the Zoho API Console)."
            )
        })
    }

    fn key(&self) -> Key {
        Key::new(&[self.accounts, &self.client, &self.secret, &self.refresh])
    }
}

/// Los parámetros de un pedido. Los vacíos no se mandan.
type Query = Vec<(&'static str, String)>;

impl Zoho {
    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let account = &Account::read(config)?;
        if let Some((_, module, fields)) = MODULES.iter().find(|(name, ..)| *name == tool) {
            let word = arg(args, "query");
            let search = if word.is_empty() { "" } else { "/search" };
            let query = vec![
                ("word", word),
                ("fields", (*fields).into()),
                ("per_page", per_page(args, "limit")),
            ];
            let path = format!("{module}{search}");
            return self.records(account, module, &path, query).await;
        }
        match tool {
            "zoho_crm_modules" => {
                let data = self.get(account, "settings/modules", Vec::new()).await?;
                let modules = list(&data["modules"]).iter();
                let lines: Vec<_> = modules
                    .filter(|m| m["api_supported"] != false)
                    .map(|m| {
                        let label = first([&m["plural_label"], &m["module_name"]]);
                        format!("• {}  —  {label}", text(&m["api_name"]))
                    })
                    .collect();
                if lines.is_empty() {
                    return Ok(ToolResult::text("No modules found."));
                }
                Ok(ToolResult::text(clip(&lines.join("\n"), 4000)))
            }
            "zoho_crm_fields" => {
                let module = module(args)?;
                let query = vec![("module", module.clone())];
                let data = self.get(account, "settings/fields", query).await?;
                let fields = list(&data["fields"]).iter();
                let lines: Vec<_> = fields
                    .map(|f| {
                        let label = text(&f["field_label"]);
                        let (name, kind) = (text(&f["api_name"]), text(&f["data_type"]));
                        format!("• {name}  ({kind})  —  {label}")
                    })
                    .collect();
                Ok(ToolResult::text(format!(
                    "Fields of {module} ({}):\n\n{}",
                    lines.len(),
                    clip(&lines.join("\n"), 4000)
                )))
            }
            "zoho_crm_get_records" => {
                let module = module(args)?;
                let query = vec![
                    ("fields", raw_arg(args, "fields")),
                    ("page", raw_arg(args, "page")),
                    ("per_page", per_page(args, "perPage")),
                ];
                self.records(account, &module, &module, query).await
            }
            "zoho_crm_search" => {
                let module = module(args)?;
                let mut query = vec![
                    ("fields", raw_arg(args, "fields")),
                    ("per_page", per_page(args, "perPage")),
                ];
                // Zoho atiende un solo criterio: va el primero que haya.
                let by = ["criteria", "email", "phone", "word"].into_iter();
                let mut by = by.filter(|name| args.get(*name).is_some_and(truthy));
                query.extend(by.next().map(|name| (name, raw_arg(args, name))));
                let path = format!("{module}/search");
                self.records(account, &module, &path, query).await
            }
            "zoho_crm_get_record" => {
                let path = format!("{}/{}", module(args)?, id(&arg(args, "id"))?);
                let query = vec![("fields", raw_arg(args, "fields"))];
                let data = self.get(account, &path, query).await?;
                let found = list(&data["data"]).first().unwrap_or(&data);
                Ok(ToolResult::text(clip(&pretty(found), 4000)))
            }
            "zoho_crm_coql" => {
                let query = arg(args, "query");
                if query.is_empty() {
                    return Ok(ToolResult::error(
                        "Error: query (a COQL SELECT statement) is required.",
                    ));
                }
                let body = json!({ "select_query": query });
                let data = self
                    .send(account, "POST", "coql", Vec::new(), Some(&body))
                    .await?;
                let rows = list(&data["data"]);
                Ok(ToolResult::text(format!(
                    "{} row(s):\n\n{}",
                    rows.len(),
                    clip(&pretty(&json!(rows)), 4000)
                )))
            }
            "zoho_crm_create" => {
                let module = module(args)?;
                let records = json_arg(args, "records")?;
                if list(&records).is_empty() {
                    return Ok(ToolResult::error(
                        "Error: records must be a non-empty JSON array.",
                    ));
                }
                let body = json!({ "data": records });
                self.change(account, "POST", &module, Vec::new(), Some(&body))
                    .await
            }
            "zoho_crm_update" => {
                let path = format!("{}/{}", module(args)?, id(&arg(args, "id"))?);
                let record = json_arg(args, "record")?;
                if !record.is_object() {
                    return Ok(ToolResult::error(
                        "Error: record must be a JSON object of fields.",
                    ));
                }
                let body = json!({ "data": [record] });
                self.change(account, "PUT", &path, Vec::new(), Some(&body))
                    .await
            }
            "zoho_crm_delete" => {
                let module = module(args)?;
                let ids = json_arg(args, "ids")?;
                if list(&ids).is_empty() {
                    return Ok(ToolResult::error(
                        "Error: ids must be a non-empty JSON array.",
                    ));
                }
                let ids: Result<Vec<_>> = list(&ids).iter().map(|v| id(text(v).trim())).collect();
                let query = vec![("ids", ids?.join(","))];
                self.change(account, "DELETE", &module, query, None).await
            }
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn records(
        &self,
        account: &Account,
        module: &str,
        path: &str,
        query: Query,
    ) -> Result<ToolResult> {
        let data = self.get(account, path, query).await?;
        let rows = list(&data["data"]);
        Ok(ToolResult::text(format!(
            "{} {module} record(s):\n\n{}",
            rows.len(),
            clip(&pretty(&json!(rows)), 4000)
        )))
    }

    /// Una escritura. Zoho contesta qué pasó con cada registro.
    async fn change(
        &self,
        account: &Account,
        method: &'static str,
        path: &str,
        query: Query,
        body: Option<&Value>,
    ) -> Result<ToolResult> {
        let data = self.send(account, method, path, query, body).await?;
        let done = if data["data"].is_null() {
            &data
        } else {
            &data["data"]
        };
        Ok(ToolResult::text(clip(&pretty(done), 4000)))
    }

    async fn get(&self, account: &Account, path: &str, query: Query) -> Result<Value> {
        self.send(account, "GET", path, query, None).await
    }

    async fn send(
        &self,
        account: &Account,
        method: &'static str,
        path: &str,
        query: Query,
        body: Option<&Value>,
    ) -> Result<Value> {
        let query = query.into_iter().filter(|(_, value)| !value.is_empty());
        let query = Serializer::new(String::new()).extend_pairs(query).finish();
        let query = if query.is_empty() {
            query
        } else {
            format!("?{query}")
        };
        let mut token = self.token(account, false).await?;
        let mut renewed = false;
        let reply = loop {
            let request = Request::new(method, format!("{}/crm/v6/{path}{query}", token.api))
                .header("authorization", format!("Zoho-oauthtoken {}", token.secret))
                .header("accept", "application/json")
                .timeout(30);
            let request = match body {
                Some(body) => request.json(body),
                None => request,
            };
            let reply = self.host.send(request).await;
            let reply = reply.map_err(|e| anyhow!("Could not reach Zoho CRM: {e}"))?;
            // Pudieron revocarlo antes de tiempo: se renueva una vez.
            if reply.status != 401 || renewed {
                break reply;
            }
            token = self.token(account, true).await?;
            renewed = true;
        };
        let status = reply.status;
        let data = if status == 204 {
            // Una búsqueda sin resultados.
            json!({ "data": [] })
        } else if reply.body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&reply.body)
                .map_err(|_| anyhow!("Zoho returned a non-JSON response (HTTP {status})."))?
        };
        if !reply.ok() || data["status"] == "error" {
            let message = first([&data["message"], &data["code"]]);
            let message = if message.is_empty() {
                format!("HTTP {status}")
            } else {
                message
            };
            bail!("{}", clip(&format!("Zoho CRM error: {message}"), 800));
        }
        Ok(data)
    }

    async fn token(&self, account: &Account, renew: bool) -> Result<Token> {
        let (key, now) = (account.key(), self.host.now());
        if let Some(token) = self.tokens.get(key, now).filter(|_| !renew) {
            return Ok(token);
        }
        let form = Serializer::new(String::new())
            .extend_pairs([
                ("grant_type", "refresh_token"),
                ("client_id", &account.client),
                ("client_secret", &account.secret),
                ("refresh_token", &account.refresh),
            ])
            .finish();
        let request = Request::new("POST", format!("{}/oauth/v2/token", account.accounts))
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .body(form);
        let reply = self.host.send(request).await;
        let reply = reply.map_err(|e| anyhow!("Could not reach the Zoho accounts server: {e}"))?;
        let status = reply.status;
        let data: Value = serde_json::from_slice(&reply.body).map_err(|_| {
            anyhow!("Zoho token endpoint returned a non-JSON response (HTTP {status}).")
        })?;
        let secret = first([&data["access_token"]]);
        if secret.is_empty() {
            let reason = first([&data["error"]]);
            let reason = if reason.is_empty() {
                format!("HTTP {status}")
            } else {
                clip(&reason, 400)
            };
            bail!("Zoho token refresh failed: {reason}");
        }
        let token = Token {
            secret,
            api: api_of(&text_or(&data["api_domain"], ""))?,
        };
        let seconds = number(data.get("expires_in"));
        let seconds = if seconds.is_finite() && seconds != 0.0 {
            seconds
        } else {
            3600.0
        };
        // Con un minuto de margen, para que no venza a mitad de un pedido.
        let until = now + Duration::seconds(seconds.min(86_400.0) as i64 - 60);
        self.tokens.put(key, token.clone(), now, until);
        Ok(token)
    }
}

/// La dirección de la API que mandó Zoho, solo si es suya.
fn api_of(domain: &str) -> Result<String> {
    let url = Url::parse(domain).ok().filter(|url| {
        let host = url.host_str().unwrap_or_default();
        let ours = |d: &&str| {
            host.strip_suffix(*d)
                .is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
        };
        url.scheme() == "https" && API_DOMAINS.iter().any(ours)
    });
    let url =
        url.ok_or_else(|| anyhow!("Zoho token response returned an unexpected api_domain."))?;
    Ok(url.origin().ascii_serialization())
}

/// Los nombres de los módulos son palabras: así no se puede armar otra ruta.
fn module(args: &Args) -> Result<String> {
    let name = arg(args, "module");
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("Invalid module — use its API name, e.g. Leads, Contacts, Deals.");
    }
    Ok(name)
}

fn id(text: &str) -> Result<String> {
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        bail!("Invalid record id (Zoho ids are numeric).");
    }
    Ok(text.to_owned())
}

fn per_page(args: &Args, name: &str) -> String {
    limit(args, name, 50.0, 1.0, 200.0).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/zoho.json");
        replay::check(recorded, |host| Box::new(Zoho::new(host))).await;
    }

    #[test]
    fn the_token_only_goes_to_zoho() {
        let ok = api_of("https://www.zohoapis.com/").unwrap();
        assert_eq!(ok, "https://www.zohoapis.com");
        assert!(api_of("https://zohoapis.com.au").is_ok());
        for url in [
            "",
            "http://www.zohoapis.com",
            "https://malozohoapis.com",
            "https://zohoapis.com@malo.com",
            "https://zohoapis.com.malo.com",
        ] {
            assert!(api_of(url).is_err(), "{url}");
        }
    }

    #[test]
    fn each_account_has_its_own_token() {
        let key = |change: &[(&str, &str)]| {
            let mut config = json!({
                "region": "US", "clientId": "a", "clientSecret": "b", "refreshToken": "c",
            });
            for (name, value) in change {
                config[*name] = (*value).into();
            }
            Account::read(config.as_object().unwrap()).unwrap().key()
        };
        assert_eq!(key(&[]), key(&[("region", "us")]));
        for change in [
            ("region", "EU"),
            ("clientId", "x"),
            ("clientSecret", "x"),
            ("refreshToken", "x"),
        ] {
            assert_ne!(key(&[]), key(&[change]), "{change:?}");
        }
        assert_ne!(
            key(&[("clientId", "a|b"), ("clientSecret", "c")]),
            key(&[("clientSecret", "b|c")])
        );
    }
}
