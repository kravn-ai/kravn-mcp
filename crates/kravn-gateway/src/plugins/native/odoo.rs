//! Odoo, por su API JSON-RPC. Espejo de `plugins/odoo.ts`.

use super::atlassian::is_local;
use crate::plugins::api::{Host, Request};
use crate::plugins::cache::{Cache, Key};
use crate::plugins::js::{
    arg, clip, first, json_arg, json_number, limit, list, pretty, stringify, text, truthy,
};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use std::sync::{Arc, LazyLock};
use time::Duration;
use url::{Host as UrlHost, Url};

/// Una búsqueda directa sobre un modelo común.
struct Search {
    tool: &'static str,
    model: &'static str,
    fields: &'static [&'static str],
    by: &'static [&'static str],
}

const SEARCHES: [Search; 7] = [
    Search {
        tool: "odoo_crm_leads",
        model: "crm.lead",
        fields: &[
            "name",
            "contact_name",
            "email_from",
            "stage_id",
            "expected_revenue",
            "user_id",
        ],
        by: &["name", "contact_name", "email_from"],
    },
    Search {
        tool: "odoo_contacts",
        model: "res.partner",
        fields: &["name", "email", "phone", "city", "country_id", "is_company"],
        by: &["name", "email", "phone"],
    },
    Search {
        tool: "odoo_sale_orders",
        model: "sale.order",
        fields: &["name", "partner_id", "state", "amount_total", "date_order"],
        by: &["name"],
    },
    Search {
        tool: "odoo_invoices",
        model: "account.move",
        fields: &[
            "name",
            "partner_id",
            "state",
            "amount_total",
            "invoice_date",
            "move_type",
        ],
        by: &["name"],
    },
    Search {
        tool: "odoo_products",
        model: "product.product",
        fields: &["name", "default_code", "list_price", "qty_available"],
        by: &["name", "default_code"],
    },
    Search {
        tool: "odoo_project_tasks",
        model: "project.task",
        fields: &["name", "project_id", "stage_id", "date_deadline"],
        by: &["name"],
    },
    Search {
        tool: "odoo_employees",
        model: "hr.employee",
        fields: &["name", "job_title", "work_email", "department_id"],
        by: &["name", "work_email"],
    },
];

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("odoo.json")));

pub struct Odoo {
    host: Arc<dyn Host>,
    /// El número de usuario de cada configuración, que Odoo da al entrar y pide en cada llamada.
    users: Cache<Value>,
}

impl Odoo {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            users: Cache::default(),
        }
    }
}

#[async_trait]
impl Server for Odoo {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

struct Account {
    url: String,
    db: String,
    username: String,
    api_key: String,
}

impl Account {
    fn read(config: &Config) -> Result<Self> {
        let get = |name| arg(config, name);
        let (url, db) = (get("url"), get("db"));
        let (username, api_key) = (get("username"), get("apiKey"));
        if [&url, &db, &username, &api_key]
            .iter()
            .any(|v| v.is_empty())
        {
            bail!(
                "Odoo is not configured. Set the Odoo URL, Database, Username and API Key (Odoo → Preferences → \
                 Account Security → New API Key)."
            );
        }
        Ok(Self {
            url: base_url_of(&url)?,
            db,
            username,
            api_key,
        })
    }

    fn key(&self) -> Key {
        Key::new(&[&self.url, &self.db, &self.username, &self.api_key])
    }
}

/// HTTP también vale, porque hay instalaciones propias en una red interna. Nunca esta misma máquina.
fn base_url_of(text: &str) -> Result<String> {
    let url = Url::parse(text)
        .map_err(|_| anyhow!("Invalid Odoo URL. Use e.g. https://your-instance.odoo.com"))?;
    if !["https", "http"].contains(&url.scheme()) {
        bail!("Odoo URL must be http(s).");
    }
    if let Some(UrlHost::Ipv6(_)) = url.host() {
        bail!("Odoo URL host cannot be an IPv6 literal.");
    }
    if is_local(&url) {
        bail!("Odoo URL host is not allowed.");
    }
    Ok(url.origin().ascii_serialization())
}

impl Odoo {
    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let account = &Account::read(config)?;
        if let Some(search) = SEARCHES.iter().find(|s| s.tool == tool) {
            let filter = json!([like(search.by, &arg(args, "query"))]);
            let options = json!({ "fields": search.fields, "limit": rows_limit(args, 20.0) });
            let found = self
                .model(account, search.model, "search_read", filter, options)
                .await?;
            return Ok(records(search, list(&found)));
        }
        if tool == "odoo_list_models" {
            let filter = json!([like(&["model", "name"], &arg(args, "query"))]);
            let options = json!({ "fields": ["model", "name"], "limit": rows_limit(args, 40.0) });
            let found = self
                .model(account, "ir.model", "search_read", filter, options)
                .await?;
            let lines: Vec<_> = list(&found)
                .iter()
                .map(|r| format!("• {}  —  {}", text(&r["model"]), text(&r["name"])))
                .collect();
            if lines.is_empty() {
                return Ok(ToolResult::text("No models found."));
            }
            return Ok(ToolResult::text(lines.join("\n")));
        }

        let model = arg(args, "model");
        let needs_model = || Ok(ToolResult::error("Error: model is required."));
        let or = |value: Value, other: Value| if value.is_null() { other } else { value };
        let read = |name: &str| json_arg(args, name);
        match tool {
            "odoo_fields" => {
                if model.is_empty() {
                    return needs_model();
                }
                let options = json!({ "attributes": ["string", "type", "required"] });
                let found = self
                    .model(account, &model, "fields_get", json!([]), options)
                    .await?;
                let empty = Map::new();
                let fields = found.as_object().unwrap_or(&empty).iter();
                let lines: Vec<_> = fields
                    .map(|(name, field)| {
                        let required = if truthy(&field["required"]) {
                            " *required"
                        } else {
                            ""
                        };
                        let (kind, label) = (text(&field["type"]), text(&field["string"]));
                        format!("• {name}  ({kind}){required}  —  {label}")
                    })
                    .collect();
                Ok(ToolResult::text(format!(
                    "Fields of {model} ({}):\n\n{}",
                    lines.len(),
                    clip(&lines.join("\n"), 4000)
                )))
            }
            "odoo_search_read" => {
                if model.is_empty() {
                    return needs_model();
                }
                let filter = json!([or(read("domain")?, json!([]))]);
                let fields = or(read("fields")?, json!(["id", "display_name", "name"]));
                let options = json!({ "fields": fields, "limit": rows_limit(args, 20.0) });
                let found = self
                    .model(account, &model, "search_read", filter, options)
                    .await?;
                let rows = list(&found);
                Ok(ToolResult::text(format!(
                    "{} {model} record(s):\n\n{}",
                    rows.len(),
                    clip(&pretty(&json!(rows)), 4000)
                )))
            }
            "odoo_create" => {
                let values = read("values")?;
                if model.is_empty() || !truthy(&values) {
                    return Ok(ToolResult::error("Error: model and values are required."));
                }
                let id = self
                    .model(account, &model, "create", json!([values]), json!({}))
                    .await?;
                Ok(ToolResult::text(format!("Created {model} #{}.", text(&id))))
            }
            "odoo_write" => {
                let (ids, values) = (read("ids")?, read("values")?);
                if model.is_empty() || list(&ids).is_empty() || !truthy(&values) {
                    return Ok(ToolResult::error(
                        "Error: model, ids (non-empty array) and values are required.",
                    ));
                }
                self.model(account, &model, "write", json!([ids, values]), json!({}))
                    .await?;
                Ok(ToolResult::text(format!(
                    "Updated {model} {}.",
                    stringify(&ids)
                )))
            }
            "odoo_unlink" => {
                let ids = read("ids")?;
                if model.is_empty() || list(&ids).is_empty() {
                    return Ok(ToolResult::error(
                        "Error: model and ids (non-empty array) are required.",
                    ));
                }
                self.model(account, &model, "unlink", json!([ids]), json!({}))
                    .await?;
                Ok(ToolResult::text(format!(
                    "Deleted {model} {}.",
                    stringify(&ids)
                )))
            }
            "odoo_read_group" => {
                if model.is_empty() {
                    return needs_model();
                }
                let filter = or(read("domain")?, json!([]));
                let sums = or(read("aggregates")?, json!([]));
                let by = or(read("groupby")?, json!([]));
                // Sin `lazy` agrupa por todos los campos a la vez.
                let options = json!({ "lazy": false });
                let found = self
                    .model(
                        account,
                        &model,
                        "read_group",
                        json!([filter, sums, by]),
                        options,
                    )
                    .await?;
                let rows = list(&found);
                Ok(ToolResult::text(format!(
                    "{} group(s) for {model}:\n\n{}",
                    rows.len(),
                    clip(&pretty(&json!(rows)), 4000)
                )))
            }
            "odoo_search_count" => {
                if model.is_empty() {
                    return needs_model();
                }
                let filter = json!([or(read("domain")?, json!([]))]);
                let count = self
                    .model(account, &model, "search_count", filter, json!({}))
                    .await?;
                Ok(ToolResult::text(format!(
                    "{} matching {model} record(s).",
                    text(&count)
                )))
            }
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    /// Llama a un método de un modelo de Odoo.
    async fn model(
        &self,
        account: &Account,
        model: &str,
        method: &str,
        args: Value,
        options: Value,
    ) -> Result<Value> {
        let user = self.user(account).await?;
        let args = json!([
            account.db,
            user,
            account.api_key,
            model,
            method,
            args,
            options
        ]);
        self.rpc(account, "object", "execute_kw", args).await
    }

    async fn user(&self, account: &Account) -> Result<Value> {
        let (key, now) = (account.key(), self.host.now());
        if let Some(user) = self.users.get(key, now) {
            return Ok(user);
        }
        let args = json!([account.db, account.username, account.api_key, {}]);
        let user = self.rpc(account, "common", "authenticate", args).await?;
        if !user.is_number() || !truthy(&user) {
            bail!("Odoo authentication failed — check the Database, Username and API Key.");
        }
        self.users.put(key, user.clone(), now + Duration::hours(1));
        Ok(user)
    }

    async fn rpc(
        &self,
        account: &Account,
        service: &str,
        method: &str,
        args: Value,
    ) -> Result<Value> {
        let url = &account.url;
        let request = Request::new("POST", format!("{url}/jsonrpc"))
            .header("accept", "application/json")
            .json(&json!({
                "jsonrpc": "2.0",
                "method": "call",
                "params": { "service": service, "method": method, "args": args },
            }))
            .timeout(30);
        let reply = self.host.send(request).await;
        let mut reply = reply.map_err(|e| anyhow!("Could not reach Odoo at {url}: {e}"))?;
        let status = reply.status;
        let body = std::mem::take(&mut reply.body);
        let mut data: Value = serde_json::from_slice(&body).map_err(|_| {
            anyhow!(
                "Odoo returned a non-JSON response (HTTP {status}). Check the URL points at Odoo."
            )
        })?;
        let error = &data["error"];
        if truthy(error) {
            let message = first([&error["data"]["message"], &error["message"]]);
            if message.is_empty() {
                bail!("Odoo RPC error");
            }
            bail!("{}", clip(&message, 800));
        }
        // Sin esto, una escritura que falló en el camino se daría por hecha.
        if !reply.ok() {
            bail!("Odoo answered with an error (HTTP {status}).");
        }
        Ok(data["result"].take())
    }
}

fn rows_limit(args: &Args, default: f64) -> Value {
    json_number(limit(args, "limit", default, 1.0, 100.0))
}

/// El filtro de Odoo para buscar un texto en cualquiera de esos campos: un `|` menos que condiciones.
fn like(fields: &[&str], query: &str) -> Value {
    if query.is_empty() {
        return json!([]);
    }
    let ors = std::iter::repeat_n(json!("|"), fields.len() - 1);
    ors.chain(fields.iter().map(|field| json!([field, "ilike", query])))
        .collect()
}

fn records(search: &Search, rows: &[Value]) -> ToolResult {
    let line = |row: &Value| {
        let fields = search.fields.iter();
        let fields: Vec<_> = fields.map(|f| format!("{f}: {}", show(&row[f]))).collect();
        format!("• #{}  {}", text(&row["id"]), fields.join("  ·  "))
    };
    let shown = if rows.is_empty() {
        "No records found.".into()
    } else {
        rows.iter().map(line).collect::<Vec<_>>().join("\n")
    };
    ToolResult::text(format!(
        "{} {} record(s):\n\n{shown}",
        rows.len(),
        search.model
    ))
}

fn show(value: &Value) -> String {
    match value {
        // Un vínculo a otro registro: su número y su nombre.
        Value::Array(pair) if pair.len() == 2 && pair[1].is_string() => text(&pair[1]),
        Value::Array(_) => stringify(value),
        // Odoo usa `false` para lo que está vacío.
        Value::Null | Value::Bool(false) => "—".into(),
        other => text(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::api::Reply;
    use crate::plugins::replay::{self, Fake};
    use std::sync::Mutex;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/odoo.json");
        replay::check(recorded, |host| Box::new(Odoo::new(host))).await;
    }

    async fn count(odoo: &Odoo, db: &str, username: &str, key: &str) -> ToolResult {
        let config =
            json!({ "url": "https://o.com", "db": db, "username": username, "apiKey": key });
        let args = json!({ "model": "x" });
        let (args, config) = (args.as_object().unwrap(), config.as_object().unwrap());
        let call = Call::default();
        let done = odoo.call("odoo_search_count", args, config, &call);
        done.await.unwrap()
    }

    #[tokio::test]
    async fn two_instances_never_share_a_session() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        // Un Odoo que da a cada clave un número de usuario distinto: su largo.
        let odoo = Odoo::new(Arc::new(Fake(move |request: Request| {
            let sent: Value = serde_json::from_slice(&request.body.unwrap()).unwrap();
            let sent = sent["params"].clone();
            let user = sent["args"][2].as_str().unwrap().len();
            log.lock().unwrap().push(sent);
            Reply {
                status: 200,
                body: json!({ "result": user }).to_string().into(),
                ..Reply::default()
            }
        })));
        // Las dos últimas darían la misma clave si los datos se juntaran con un `|`.
        for (db, username, key) in [
            ("a", "ana", "k"),
            ("a", "ana", "kk"),
            ("a", "ana", "k"),
            ("a|b", "c", "kkk"),
            ("a", "b|c", "kkk"),
        ] {
            count(&odoo, db, username, key).await;
        }
        let asked = asked.lock().unwrap();
        let entered = asked.iter().filter(|p| p["method"] == "authenticate");
        assert_eq!(entered.count(), 4);
        for call in asked.iter().filter(|p| p["method"] == "execute_kw") {
            let key = call["args"][2].as_str().unwrap();
            assert_eq!(call["args"][1], key.len(), "{call}");
        }
    }

    // El TS lo daría por hecho.
    #[tokio::test]
    async fn an_error_status_is_a_failure() {
        let odoo = Odoo::new(Arc::new(Fake(|_| Reply {
            status: 500,
            body: b"{}".to_vec(),
            ..Reply::default()
        })));
        let done = count(&odoo, "a", "b", "c").await;
        let text = "Odoo answered with an error (HTTP 500).";
        assert_eq!(done, ToolResult::error(text));
    }
}
