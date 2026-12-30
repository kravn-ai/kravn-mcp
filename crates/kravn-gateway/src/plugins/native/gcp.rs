//! Google Cloud: inventario, logs, métricas y costos, solo lectura. Espejo de `plugins/gcp.ts`. Entra con una
//! cuenta de servicio: firma un JWT con su clave y lo cambia por una ficha de una hora.

use crate::plugins::api::{form, Host, Request};
use crate::plugins::cache::{access_token, Cache, Key};
use crate::plugins::js::{arg, arg_or, clip, first, iso, limit, list, object, pretty, shown};
use crate::plugins::js::{stringify, text, truthy};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, EncodingKey};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};
use time::Duration;
use url::Url;

const READ_ONLY: &str = "https://www.googleapis.com/auth/cloud-platform.read-only";
const BIGQUERY: &str = "https://www.googleapis.com/auth/bigquery";

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("gcp.json")));

pub struct Gcp {
    host: Arc<dyn Host>,
    tokens: Cache<String>,
}

struct Account {
    email: String,
    key: String,
    token_url: String,
    project: String,
    billing_table: String,
}

#[async_trait]
impl Server for Gcp {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Account {
    fn read(config: &Config) -> Result<Self> {
        let Some(raw) = config.get("serviceAccountJson").filter(|v| truthy(v)) else {
            bail!(
                "Google Cloud is not configured. Paste a service-account JSON key with read-only IAM."
            );
        };
        let account: Value = match raw {
            Value::String(raw) => serde_json::from_str(raw).map_err(|_| {
                anyhow!("serviceAccountJson must be the full service-account JSON key.")
            })?,
            raw => raw.clone(),
        };
        let (email, key) = (&account["client_email"], &account["private_key"]);
        if account["type"] != "service_account" || !truthy(email) || !truthy(key) {
            bail!(
                "That does not look like a service-account JSON key (need type, client_email, private_key)."
            );
        }
        let token_url = first([
            &account["token_uri"],
            &json!("https://oauth2.googleapis.com/token"),
        ]);
        if !is_google(&token_url) {
            bail!("The token_uri of the service account must be a Google https address.");
        }
        Ok(Self {
            email: text(email),
            key: text(key),
            token_url,
            project: arg_or(config, "projectId", &text(&account["project_id"]))
                .trim()
                .into(),
            billing_table: arg(config, "billingExportTable"),
        })
    }

    /// El proyecto pedido, o el de la configuración. Va en la ruta: solo se acepta un nombre válido.
    fn project(&self, args: Option<&Args>) -> Result<String> {
        static VALID: LazyLock<Regex> =
            LazyLock::new(|| Regex::new("^[a-z][-a-z0-9]{4,28}[a-z0-9]$").unwrap());
        let asked = args
            .and_then(|args| args.get("project"))
            .filter(|v| truthy(v));
        let project = asked.map_or(self.project.clone(), |v| text(v).trim().into());
        if !VALID.is_match(&project) {
            bail!("A valid GCP projectId is required (configure a default or pass one).");
        }
        Ok(project)
    }
}

/// La dirección donde se pide la ficha viene adentro de la cuenta de servicio. Las de Google son estas; con
/// otra, el JSON pegado haría que el gateway le hable a cualquier servidor.
fn is_google(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        let host = url.host_str().unwrap_or_default();
        url.scheme() == "https"
            && (host.ends_with(".googleapis.com") || host == "accounts.google.com")
    })
}

impl Gcp {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            tokens: Cache::default(),
        }
    }

    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let account = Account::read(config)?;
        match tool {
            "gcp_list_projects" => self.projects(&account).await,
            "gcp_asset_search" => self.assets(&account, args).await,
            "gcp_logging_query" => self.logs(&account, args).await,
            "gcp_monitoring_query" => self.metrics(&account, args).await,
            "gcp_cost" => self.cost(&account, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn token(&self, account: &Account, scope: &str) -> Result<String> {
        let now = self.host.now();
        let key = Key::new(&[&account.email, &account.key, &account.token_url, scope]);
        if let Some(token) = self.tokens.get(key, now) {
            return Ok(token);
        }
        let encode = |value: &Value| BASE64_URL_SAFE_NO_PAD.encode(stringify(value));
        let issued = now.unix_timestamp();
        let header = encode(&json!({ "alg": "RS256", "typ": "JWT" }));
        let claims = encode(&json!({
            "iss": account.email,
            "scope": scope,
            "aud": account.token_url,
            "iat": issued,
            "exp": issued + 3600,
        }));
        let unsigned = format!("{header}.{claims}");
        let signature = EncodingKey::from_rsa_pem(account.key.as_bytes())
            .and_then(|key| jsonwebtoken::crypto::sign(unsigned.as_bytes(), &key, Algorithm::RS256))
            .map_err(|e| anyhow!("Could not sign the JWT (bad private key?): {e}"))?;
        let form = form(&[
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:jwt-bearer".into(),
            ),
            ("assertion", format!("{unsigned}.{signature}")),
        ]);
        let request = Request::new("POST", &account.token_url)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .body(form);
        let reply = self.host.send(request).await;
        let reply = reply.map_err(|e| anyhow!("Could not reach Google's token endpoint: {e}"))?;
        let (token, lasts) = access_token(&reply, "Google", "Google")?;
        self.tokens.put(key, token.clone(), now + lasts);
        Ok(token)
    }

    async fn get(&self, account: &Account, url: Url) -> Result<Value> {
        self.send(account, READ_ONLY, Request::new("GET", url))
            .await
    }

    async fn post(&self, account: &Account, scope: &str, url: &str, body: &Value) -> Result<Value> {
        let request = Request::new("POST", url)
            .header("content-type", "application/json")
            .body(stringify(body));
        self.send(account, scope, request).await
    }

    async fn send(&self, account: &Account, scope: &str, request: Request) -> Result<Value> {
        let token = self.token(account, scope).await?;
        let request = request
            .header("authorization", format!("Bearer {token}"))
            .header("accept", "application/json")
            .timeout(60);
        let reply = self.host.send(request).await;
        let reply = reply.map_err(|e| anyhow!("Could not reach Google Cloud: {e}"))?;
        let Some(data) = reply.json_or_empty() else {
            bail!(
                "Google Cloud returned a non-JSON response (HTTP {}).",
                reply.status
            );
        };
        let error = &data["error"];
        if !reply.ok() || truthy(error) {
            let why = match error {
                Value::String(why) => why.clone(),
                error => first([&error["message"], &error["status"]]),
            };
            let why = if why.is_empty() {
                format!("HTTP {}", reply.status)
            } else {
                why
            };
            bail!("{}", clip(&format!("Google Cloud error: {why}"), 800));
        }
        Ok(data)
    }

    async fn projects(&self, account: &Account) -> Result<ToolResult> {
        let url = "https://cloudresourcemanager.googleapis.com/v1/projects?pageSize=100";
        let data = self.get(account, address(url, &[])).await?;
        let lines: Vec<_> = list(&data["projects"])
            .iter()
            .map(|p| {
                let id = shown(p.get("projectId"));
                let (name, state) = (text(&p["name"]), text(&p["lifecycleState"]));
                format!("• {id}  —  {name}  ({state})")
            })
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text(
                "No projects visible to this service account.",
            ));
        }
        Ok(ToolResult::text(clip(&lines.join("\n"), 6000)))
    }

    async fn assets(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let project = account.project(Some(args))?;
        let mut query = vec![("pageSize", "100".to_owned())];
        if let Some(asked) = args.get("query").filter(|v| truthy(v)) {
            query.push(("query", text(asked)));
        }
        if let Some(types) = args.get("assetTypes").filter(|v| truthy(v)) {
            let types: Value = serde_json::from_str(&text(types))
                .map_err(|_| anyhow!("assetTypes must be a JSON array."))?;
            query.extend(list(&types).iter().map(|t| ("assetTypes", text(t))));
        }
        let url =
            format!("https://cloudasset.googleapis.com/v1/projects/{project}:searchAllResources");
        let data = self.get(account, address(&url, &query)).await?;
        let rows: Vec<_> = list(&data["results"])
            .iter()
            .map(|r| {
                let names = ["name", "assetType", "location", "state", "labels"];
                object(names.map(|name| (name, r.get(name))))
            })
            .collect();
        Ok(ToolResult::text(format!(
            "{} resource(s):\n\n{}",
            rows.len(),
            clip(&pretty(&rows.into()), 6000)
        )))
    }

    async fn logs(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let project = account.project(Some(args))?;
        let filter = arg(args, "filter");
        if filter.is_empty() {
            return Ok(ToolResult::error(
                "Error: filter (a Cloud Logging filter) is required.",
            ));
        }
        let body = json!({
            "resourceNames": [format!("projects/{project}")],
            "filter": filter,
            "orderBy": "timestamp desc",
            "pageSize": limit(args, "limit", 50.0, 1.0, 500.0) as i64,
        });
        let url = "https://logging.googleapis.com/v2/entries:list";
        let data = self.post(account, READ_ONLY, url, &body).await?;
        let entries: Vec<_> = list(&data["entries"])
            .iter()
            .map(|e| {
                let log = e["logName"].as_str().map(|name| {
                    let short = name.rsplit('/').next().unwrap_or(name);
                    json!(short)
                });
                let payloads = ["textPayload", "jsonPayload", "protoPayload"];
                let mut found = payloads.iter().filter_map(|name| e.get(name));
                object([
                    ("timestamp", e.get("timestamp")),
                    ("severity", e.get("severity")),
                    ("resource", e["resource"].get("type")),
                    ("log", log.as_ref()),
                    ("message", found.find(|v| !v.is_null())),
                ])
            })
            .collect();
        Ok(ToolResult::text(format!(
            "{} entr(y/ies):\n\n{}",
            entries.len(),
            clip(&pretty(&entries.into()), 6000)
        )))
    }

    async fn metrics(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let project = account.project(Some(args))?;
        let filter = arg(args, "filter");
        if filter.is_empty() {
            return Ok(ToolResult::error(
                "Error: filter (a Monitoring metric filter) is required.",
            ));
        }
        let now = self.host.now();
        let window = Duration::seconds_f64(limit(args, "hours", 1.0, 1.0, 168.0) * 3600.0);
        let url = format!("https://monitoring.googleapis.com/v3/projects/{project}/timeSeries");
        let query = [
            ("filter", filter),
            ("interval.startTime", iso(now - window)),
            ("interval.endTime", iso(now)),
            ("view", "FULL".into()),
        ];
        let data = self.get(account, address(&url, &query)).await?;
        let series: Vec<_> = list(&data["timeSeries"])
            .iter()
            .map(|s| {
                let points = list(&s["points"])
                    .iter()
                    .take(100)
                    .map(|p| object([("t", p["interval"].get("endTime")), ("v", p.get("value"))]));
                object([
                    ("metric", s["metric"].get("type")),
                    ("labels", s["metric"].get("labels")),
                    ("resource", s["resource"].get("labels")),
                    ("points", Some(&points.collect())),
                ])
            })
            .collect();
        if series.is_empty() {
            return Ok(ToolResult::text("No time series for that filter/window."));
        }
        Ok(ToolResult::text(clip(&pretty(&series.into()), 6000)))
    }

    async fn cost(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_-]+$").unwrap());
        static COLUMN: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_.]+$").unwrap());
        let project = account.project(None)?;
        if account.billing_table.is_empty() {
            return Ok(ToolResult::error(
                "Cost needs the BigQuery billing export. Set up Billing → Billing export → BigQuery, then set the \
                 **Billing export table** in this plugin (e.g. my-project.billing.gcp_billing_export_v1_XXXXXX).",
            ));
        }
        // La tabla y la columna van dentro del SQL: solo nombres, sin comillas ni espacios.
        let table: Vec<_> = account.billing_table.split('.').collect();
        if table.len() != 3 || !table.iter().all(|part| NAME.is_match(part)) {
            bail!("Billing export table must be `project.dataset.table`.");
        }
        let table = table.join("`.`");
        let days = limit(args, "days", 30.0, 1.0, 365.0) as i64;
        let group = arg_or(args, "groupBy", "service.description");
        if !COLUMN.is_match(&group) {
            bail!("groupBy must be a column name.");
        }
        let query = format!(
            "SELECT {group} AS group_key, ROUND(SUM(cost), 2) AS cost, currency \
             FROM `{table}` \
             WHERE usage_start_time >= TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {days} DAY) \
             GROUP BY group_key, currency ORDER BY cost DESC LIMIT 200"
        );
        let body = json!({
            "query": query,
            "useLegacySql": false,
            "timeoutMs": 30_000,
            "maxResults": 200,
        });
        let url = format!("https://bigquery.googleapis.com/bigquery/v2/projects/{project}/queries");
        let data = self.post(account, BIGQUERY, &url, &body).await?;
        if !truthy(&data["jobComplete"]) {
            return Ok(ToolResult::error(
                "BigQuery job still running — try a smaller window.",
            ));
        }
        let columns = list(&data["schema"]["fields"]);
        let columns: Vec<_> = columns.iter().map(|f| shown(f.get("name"))).collect();
        let rows: Vec<_> = list(&data["rows"])
            .iter()
            .map(|r| {
                let cells = columns.iter().enumerate();
                object(cells.map(|(i, name)| (name.as_str(), r["f"][i].get("v"))))
            })
            .collect();
        Ok(ToolResult::text(format!(
            "Cost by {group} (last {days}d) — {} row(s):\n\n{}",
            rows.len(),
            clip(&pretty(&rows.into()), 6000)
        )))
    }
}

/// Una dirección propia con sus parámetros.
fn address(url: &str, query: &[(&str, String)]) -> Url {
    let mut url = Url::parse(url).expect("las direcciones de Google son fijas");
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay::{self, ask, Canned};

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/gcp.json");
        replay::check(recorded, |host| Box::new(Gcp::new(host))).await;
    }

    fn account(email: &str, key: &str, token_uri: &str) -> Value {
        json!({ "serviceAccountJson": {
            "type": "service_account", "client_email": email, "private_key": key, "token_uri": token_uri,
        } })
    }

    #[tokio::test]
    async fn a_token_is_never_used_by_another_account() {
        let key = include_str!("../../../../../parity/plugins/gcp-key.pem");
        let host = Canned::new(|_| (200, r#"{"access_token":"x"}"#.into()));
        let plugin = Gcp::new(host.clone());
        for email in ["uno", "uno", "dos"] {
            let config = account(email, key, "");
            ask(&plugin, "gcp_list_projects", json!({}), &config).await;
        }
        let urls = host.urls();
        let asked = urls.iter().filter(|url| url.ends_with("/token"));
        assert_eq!((asked.count(), urls.len()), (2, 5));
    }

    #[tokio::test]
    async fn nothing_is_sent_with_a_bad_account() {
        let host = Canned::new(|_| (200, "{}".into()));
        let plugin = Gcp::new(host.clone());
        for (config, expected) in [
            (
                account("a", "no es una clave", ""),
                "Could not sign the JWT",
            ),
            (account("a", "x", "https://otro.com/token"), "The token_uri"),
        ] {
            let said = ask(&plugin, "gcp_list_projects", json!({}), &config).await;
            assert!(said.starts_with(expected), "{said}");
        }
        assert!(host.urls().is_empty());
    }

    #[test]
    fn the_token_is_only_asked_to_google() {
        for url in [
            "https://oauth2.googleapis.com/token",
            "https://accounts.google.com/o/oauth2/token",
        ] {
            assert!(is_google(url), "{url}");
        }
        for url in [
            "http://oauth2.googleapis.com/token",
            "https://googleapis.com.otro.com/token",
            "https://otrogoogleapis.com/token",
            "https://oauth2.googleapis.com@otro.com/token",
            "https://10.0.0.1/token",
            "nada",
        ] {
            assert!(!is_google(url), "{url}");
        }
    }
}
