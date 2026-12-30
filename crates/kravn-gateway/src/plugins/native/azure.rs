//! Azure: inventario, logs, métricas y costos, solo lectura. Espejo de `plugins/azure.ts`. Entra con una
//! aplicación de Microsoft Entra, y siempre habla con los servidores de Microsoft de la nube elegida.

use crate::plugins::api::{form, Host, Request};
use crate::plugins::cache::{access_token, Cache, Key};
use crate::plugins::js::{arg, arg_or, clip, first, iso, list, object, pretty, shown};
use crate::plugins::js::{stringify, text, text_or, truthy};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};
use time::format_description::well_known::Iso8601;
use time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time};
use url::Url;

const TIMEFRAMES: [&str; 6] = [
    "MonthToDate",
    "BillingMonthToDate",
    "TheLastMonth",
    "TheLastBillingMonth",
    "WeekToDate",
    "Custom",
];
const DIMENSIONS: [&str; 6] = [
    "ServiceName",
    "ResourceGroupName",
    "ResourceLocation",
    "MeterCategory",
    "MeterSubcategory",
    "ResourceType",
];
const AGGREGATIONS: [&str; 5] = ["Average", "Minimum", "Maximum", "Total", "Count"];
const GRAPH: &str = "/providers/Microsoft.ResourceGraph/resources";

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("azure.json")));

pub struct Azure {
    host: Arc<dyn Host>,
    tokens: Cache<String>,
}

/// Los servidores de cada nube.
struct Cloud {
    login: &'static str,
    /// La administración: recursos, métricas y costos.
    arm: &'static str,
    logs: &'static str,
}

struct App {
    cloud: Cloud,
    tenant: String,
    client: String,
    secret: String,
    subscription: String,
    workspace: String,
}

#[async_trait]
impl Server for Azure {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Cloud {
    fn named(name: &str) -> Result<Self> {
        let (login, arm, logs) = match name {
            "" | "AzureCloud" => (
                "https://login.microsoftonline.com",
                "https://management.azure.com",
                "https://api.loganalytics.io",
            ),
            "AzureUSGovernment" => (
                "https://login.microsoftonline.us",
                "https://management.usgovcloudapi.net",
                "https://api.loganalytics.us",
            ),
            "AzureChinaCloud" => (
                "https://login.chinacloudapi.cn",
                "https://management.chinacloudapi.cn",
                "https://api.loganalytics.azure.cn",
            ),
            _ => bail!("Unknown Azure cloud '{name}'."),
        };
        Ok(Self { login, arm, logs })
    }
}

impl App {
    fn read(config: &Config) -> Result<Self> {
        let get = |name| arg(config, name);
        let app = Self {
            cloud: Cloud::named(&get("cloud"))?,
            tenant: get("tenantId"),
            client: get("clientId"),
            secret: get("clientSecret"),
            subscription: get("subscriptionId"),
            workspace: get("workspaceId"),
        };
        if !is_guid(&app.tenant) || !is_guid(&app.client) || app.secret.is_empty() {
            bail!(
                "Azure is not configured. Set the Tenant ID, Client ID and Client Secret of a service principal \
                 (App registration) with read-only RBAC (Reader + Cost Management Reader + Monitoring Reader)."
            );
        }
        Ok(app)
    }

    /// Las suscripciones pedidas, o la de la configuración.
    fn subscriptions(&self, args: &Args) -> Result<Vec<String>> {
        let Some(asked) = args.get("subscriptions").filter(|v| truthy(v)) else {
            let what = "subscriptionId (configure a default or pass subscriptions)";
            return Ok(vec![guid(&self.subscription, what)?]);
        };
        let asked: Value = serde_json::from_str(&text(asked))
            .map_err(|_| anyhow!("subscriptions must be a JSON array of subscription GUIDs."))?;
        if list(&asked).is_empty() {
            bail!("subscriptions must be a non-empty JSON array.");
        }
        let asked = list(&asked).iter();
        asked.map(|id| guid(&text(id), "subscription")).collect()
    }
}

impl Azure {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            tokens: Cache::default(),
        }
    }

    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let app = App::read(config)?;
        match tool {
            "azure_list_subscriptions" => self.subscriptions(&app).await,
            "azure_resource_graph_query" => self.graph(&app, args).await,
            "azure_list_log_analytics_workspaces" => self.workspaces(&app, args).await,
            "azure_logs_query" => self.logs(&app, args).await,
            "azure_cost_by_service" => self.cost(&app, args).await,
            "azure_metric_definitions" => self.metric_names(&app, args).await,
            "azure_metrics_query" => self.metrics(&app, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    /// La ficha para un servidor. `renew` pide otra aunque haya una guardada.
    async fn token(&self, app: &App, server: &str, renew: bool) -> Result<String> {
        let now = self.host.now();
        let login = app.cloud.login;
        let key = Key::new(&[login, &app.tenant, &app.client, &app.secret, server]);
        if let Some(token) = self.tokens.get(key, now).filter(|_| !renew) {
            return Ok(token);
        }
        let form = form(&[
            ("grant_type", "client_credentials".into()),
            ("client_id", app.client.clone()),
            ("client_secret", app.secret.clone()),
            ("scope", format!("{server}/.default")),
        ]);
        let url = format!("{login}/{}/oauth2/v2.0/token", app.tenant);
        let request = Request::new("POST", url)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .body(form);
        let reply = self.host.send(request).await;
        let reply = reply.map_err(|e| anyhow!("Could not reach Microsoft Entra: {e}"))?;
        let (token, lasts) = access_token(&reply, "Entra", "Azure")?;
        self.tokens.put(key, token.clone(), now + lasts);
        Ok(token)
    }

    async fn send(
        &self,
        app: &App,
        server: &str,
        url: impl Into<String>,
        body: Option<Value>,
    ) -> Result<Value> {
        let method = if body.is_some() { "POST" } else { "GET" };
        let mut request = Request::new(method, url)
            .header("accept", "application/json")
            .timeout(60);
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(stringify(&body));
        }
        let try_with = |token: String| {
            let request = request.clone();
            let request = request.header("authorization", format!("Bearer {token}"));
            self.host.send(request)
        };
        let mut reply = try_with(self.token(app, server, false).await?).await;
        // La ficha guardada pudo dejar de servir antes de vencer: se pide otra, una sola vez.
        if reply.as_ref().is_ok_and(|reply| reply.status == 401) {
            reply = try_with(self.token(app, server, true).await?).await;
        }
        let reply = reply.map_err(|e| anyhow!("Could not reach Azure: {e}"))?;
        let Some(data) = reply.json_or_empty() else {
            bail!(
                "Azure returned a non-JSON response (HTTP {}).",
                reply.status
            );
        };
        let error = &data["error"];
        if !reply.ok() || truthy(error) {
            let why = first([&error["message"], &error["code"]]);
            let why = if why.is_empty() {
                format!("HTTP {}", reply.status)
            } else {
                why
            };
            bail!("{}", clip(&format!("Azure error: {why}"), 800));
        }
        Ok(data)
    }

    /// Un pedido a la administración. Con cuerpo es un POST, sin él un GET.
    async fn arm(
        &self,
        app: &App,
        path: &str,
        version: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value> {
        let mut url = Url::parse(&format!("{}{path}", app.cloud.arm))?;
        url.query_pairs_mut()
            .append_pair("api-version", version)
            .extend_pairs(query);
        self.send(app, app.cloud.arm, url, body).await
    }

    async fn subscriptions(&self, app: &App) -> Result<ToolResult> {
        let data = self
            .arm(app, "/subscriptions", "2020-01-01", &[], None)
            .await?;
        let lines: Vec<_> = list(&data["value"])
            .iter()
            .map(|s| {
                let id = shown(s.get("subscriptionId"));
                let (name, state) = (text(&s["displayName"]), text(&s["state"]));
                format!("• {id}  —  {name}  ({state})")
            })
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text(
                "No subscriptions visible to this service principal.",
            ));
        }
        Ok(ToolResult::text(clip(&lines.join("\n"), 6000)))
    }

    async fn graph(&self, app: &App, args: &Args) -> Result<ToolResult> {
        let query = arg(args, "query");
        if query.is_empty() {
            return Ok(ToolResult::error(
                "Error: query (a Resource Graph KQL statement) is required.",
            ));
        }
        let body = json!({ "subscriptions": app.subscriptions(args)?, "query": query });
        let data = self.arm(app, GRAPH, "2022-10-01", &[], Some(body)).await?;
        let rows = list(&data["data"]);
        Ok(ToolResult::text(format!(
            "{} row(s):\n\n{}",
            text_or(&data["count"], &rows.len().to_string()),
            clip(&pretty(&json!(rows)), 6000)
        )))
    }

    async fn workspaces(&self, app: &App, args: &Args) -> Result<ToolResult> {
        let query = "resources | where type =~ 'microsoft.operationalinsights/workspaces' \
                     | project name, resourceGroup, location, workspaceId = tostring(properties.customerId) \
                     | order by name asc";
        let body = json!({ "subscriptions": app.subscriptions(args)?, "query": query });
        let data = self.arm(app, GRAPH, "2022-10-01", &[], Some(body)).await?;
        let lines: Vec<_> = list(&data["data"])
            .iter()
            .map(|r| {
                let get = |name| shown(r.get(name));
                let place = format!("{} / {}", get("resourceGroup"), get("location"));
                let id = get("workspaceId");
                format!("• {}  ({place})  —  workspaceId: {id}", get("name"))
            })
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text(
                "No Log Analytics workspaces visible in the subscription.",
            ));
        }
        Ok(ToolResult::text(format!(
            "{} Log Analytics workspace(s):\n\n{}",
            lines.len(),
            clip(&lines.join("\n"), 6000)
        )))
    }

    async fn logs(&self, app: &App, args: &Args) -> Result<ToolResult> {
        let query = arg(args, "query");
        if query.is_empty() {
            return Ok(ToolResult::error(
                "Error: query (a Log Analytics KQL statement) is required.",
            ));
        }
        let what = "workspaceId (configure a default or pass one)";
        let workspace = guid(&given(args, "workspaceId", &app.workspace), what)?;
        let mut body = json!({ "query": query });
        if let Some(timespan) = args.get("timespan").filter(|v| truthy(v)) {
            body["timespan"] = text(timespan).into();
        }
        let server = app.cloud.logs;
        let url = format!("{server}/v1/workspaces/{workspace}/query");
        let data = self.send(app, server, url, Some(body)).await?;
        let Some(table) = list(&data["tables"]).first() else {
            return Ok(ToolResult::text("No results."));
        };
        let rows = rows(table);
        Ok(ToolResult::text(format!(
            "{} row(s):\n\n{}",
            rows.len(),
            clip(&pretty(&rows.into()), 6000)
        )))
    }

    async fn cost(&self, app: &App, args: &Args) -> Result<ToolResult> {
        let what = "subscriptionId (configure a default or pass one)";
        let subscription = guid(&given(args, "subscriptionId", &app.subscription), what)?;
        let timeframe = arg_or(args, "timeframe", "MonthToDate");
        if !TIMEFRAMES.contains(&&*timeframe) {
            bail!("timeframe must be one of: {}.", TIMEFRAMES.join(", "));
        }
        let group = arg_or(args, "groupBy", "ServiceName");
        if !DIMENSIONS.contains(&&*group) {
            bail!("groupBy must be one of: {}.", DIMENSIONS.join(", "));
        }
        let period = match &*timeframe {
            // Azure lo ofrece y después lo rechaza (Azure/azure-rest-api-specs#27650): se lo pide como fechas.
            "TheLastMonth" => Some(last_month(self.host.now())),
            "Custom" => {
                let given = |name| args.get(name).filter(|v| truthy(v)).map(text);
                let (Some(from), Some(to)) = (given("from"), given("to")) else {
                    bail!("Custom timeframe requires `from` and `to` (ISO dates).");
                };
                let period = (instant(&from, "from")?, instant(&to, "to")?);
                if period.0 > period.1 {
                    bail!("`from` must not be after `to`.");
                }
                Some(period)
            }
            _ => None,
        };
        let mut body = json!({
            "type": "ActualCost",
            "timeframe": if period.is_some() { "Custom" } else { &timeframe },
            "dataset": {
                "granularity": "None",
                "aggregation": { "totalCost": { "name": "Cost", "function": "Sum" } },
                "grouping": [{ "type": "Dimension", "name": group }],
            },
        });
        // El período que cubren los números va siempre en la respuesta: el modelo no lo tiene que adivinar.
        let mut window = timeframe;
        if let Some((from, to)) = period {
            window = format!("{window}: {} to {}", &from[..10], &to[..10]);
            body["timePeriod"] = json!({ "from": from, "to": to });
        }
        let path =
            format!("/subscriptions/{subscription}/providers/Microsoft.CostManagement/query");
        let data = self.arm(app, &path, "2023-11-01", &[], Some(body)).await?;
        let rows = rows(&data["properties"]);
        Ok(ToolResult::text(format!(
            "Cost by {group} ({window}) — {} row(s):\n\n{}",
            rows.len(),
            clip(&pretty(&rows.into()), 6000)
        )))
    }

    async fn metric_names(&self, app: &App, args: &Args) -> Result<ToolResult> {
        let resource = resource_id(args)?;
        let path = format!("{resource}/providers/Microsoft.Insights/metricDefinitions");
        let data = self.arm(app, &path, "2018-01-01", &[], None).await?;
        let lines: Vec<_> = list(&data["value"])
            .iter()
            .map(|d| {
                let ways = list(&d["supportedAggregationTypes"]);
                let ways: Vec<_> = ways.iter().map(text).collect();
                let mut unit = text(&d["unit"]);
                if !ways.is_empty() {
                    unit += &format!(", {}", ways.join("/"));
                }
                let about = text_or(
                    &d["displayDescription"],
                    &text(&d["name"]["localizedValue"]),
                );
                format!("• {}  ({unit})  —  {about}", shown(name_of(d)))
            })
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text("No metric definitions for this resource."));
        }
        Ok(ToolResult::text(format!(
            "Metrics for the resource ({}):\n\n{}",
            lines.len(),
            clip(&lines.join("\n"), 6000)
        )))
    }

    async fn metrics(&self, app: &App, args: &Args) -> Result<ToolResult> {
        let resource = resource_id(args)?;
        let names = arg(args, "metricNames");
        if names.is_empty() {
            return Ok(ToolResult::error(
                "Error: metricNames (comma-separated) is required.",
            ));
        }
        let now = self.host.now();
        let last_hour = format!("{}/{}", iso(now - Duration::HOUR), iso(now));
        let aggregation = arg_or(args, "aggregation", "Average");
        if !AGGREGATIONS.contains(&&*aggregation) {
            bail!("aggregation must be one of: {}.", AGGREGATIONS.join(", "));
        }
        let mut query = vec![
            ("metricnames", names),
            ("timespan", given(args, "timespan", &last_hour)),
            ("aggregation", aggregation),
        ];
        if let Some(interval) = args.get("interval").filter(|v| truthy(v)) {
            query.push(("interval", text(interval)));
        }
        let path = format!("{resource}/providers/Microsoft.Insights/metrics");
        let data = self.arm(app, &path, "2018-01-01", &query, None).await?;
        let series: Vec<_> = list(&data["value"])
            .iter()
            .map(|m| {
                let points = list(&m["timeseries"][0]["data"]);
                let last = json!(points[points.len().saturating_sub(200)..]);
                object([
                    ("name", name_of(m)),
                    ("unit", m.get("unit")),
                    ("points", Some(&last)),
                ])
            })
            .collect();
        Ok(ToolResult::text(clip(&pretty(&series.into()), 6000)))
    }
}

fn is_guid(text: &str) -> bool {
    static GUID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("^[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}$").unwrap()
    });
    GUID.is_match(text)
}

fn guid(value: &str, what: &str) -> Result<String> {
    let value = value.trim();
    if !is_guid(value) {
        bail!("{what} must be a GUID.");
    }
    Ok(value.to_owned())
}

/// Lo que mandó el modelo, o lo de la configuración: `args.name || default`.
fn given(args: &Args, name: &str, default: &str) -> String {
    let value = args.get(name).filter(|v| truthy(v));
    value.map_or(default.to_owned(), text)
}

/// El identificador completo de un recurso. Va tal cual en la ruta: no puede salirse de la suscripción.
fn resource_id(args: &Args) -> Result<String> {
    static VALID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^/subscriptions/[0-9a-fA-F-]{36}/[A-Za-z0-9._()/-]+$").unwrap()
    });
    let id = arg(args, "resourceId");
    if !VALID.is_match(&id) || id.contains("..") || id.contains("//") {
        bail!(
            "Invalid resourceId — expected a full Azure resource id, e.g. \
             /subscriptions/<id>/resourceGroups/<rg>/providers/Microsoft.Sql/servers/<name>."
        );
    }
    Ok(id)
}

/// `{ columns, rows }` como una lista de objetos.
fn rows(table: &Value) -> Vec<Value> {
    let columns = list(&table["columns"]);
    let columns: Vec<_> = columns.iter().map(|c| shown(c.get("name"))).collect();
    let row = |row: &Value| {
        let cells = columns.iter().enumerate();
        object(cells.map(|(i, name)| (name.as_str(), row.get(i))))
    };
    list(&table["rows"]).iter().map(row).collect()
}

/// `{ name: { value } }`, o `{ name }` a secas.
fn name_of(metric: &Value) -> Option<&Value> {
    let value = metric["name"].get("value").filter(|v| !v.is_null());
    value.or_else(|| metric.get("name"))
}

/// El mes calendario anterior, completo.
fn last_month(now: OffsetDateTime) -> (String, String) {
    let first = now.date().replace_day(1).expect("todo mes tiene día 1");
    let last = first - Duration::DAY;
    let month = &last.to_string()[..7];
    (format!("{month}-01T00:00:00Z"), format!("{last}T23:59:59Z"))
}

/// Una fecha como instante. Un día suelto vale entero: `from` es su comienzo y `to` su final.
fn instant(value: &str, field: &str) -> Result<String> {
    static DAY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[0-9]{4}-[0-9]{2}-[0-9]{2}$").unwrap());
    let value = value.trim();
    if DAY.is_match(value) {
        let hour = if field == "to" {
            "23:59:59"
        } else {
            "00:00:00"
        };
        return Ok(format!("{value}T{hour}Z"));
    }
    let Some(at) = parse_date(value) else {
        bail!("`{field}` is not a valid date: \"{value}\". Use ISO, e.g. 2026-07-01.");
    };
    Ok(format!("{}Z", &iso(at)[..19]))
}

/// Una fecha ISO. Sin zona es UTC, que es la hora del contenedor.
fn parse_date(value: &str) -> Option<OffsetDateTime> {
    let number = |text: &str| text.parse::<u16>().ok();
    let start = |year: u16, month: u16| {
        let month = Month::try_from(u8::try_from(month).ok()?).ok()?;
        let day = Date::from_calendar_date(year.into(), month, 1).ok()?;
        Some(PrimitiveDateTime::new(day, Time::MIDNIGHT).assume_utc())
    };
    match value.len() {
        4 => return start(number(value)?, 1),
        7 => {
            let (year, month) = value.split_once('-')?;
            return start(number(year)?, number(month)?);
        }
        _ => {}
    }
    let value = value.replacen(' ', "T", 1);
    let zoned = OffsetDateTime::parse(&value, &Iso8601::DEFAULT).ok();
    zoned.or_else(|| {
        Some(
            PrimitiveDateTime::parse(&value, &Iso8601::DEFAULT)
                .ok()?
                .assume_utc(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay::{self, ask, Canned};

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/azure.json");
        replay::check(recorded, |host| Box::new(Azure::new(host))).await;
    }

    // El TS reintenta los logs para siempre si la ficha nueva tampoco sirve.
    #[tokio::test]
    async fn a_rejected_logs_query_is_retried_only_once() {
        let id = "11111111-0000-4000-8000-00000000000a";
        let config =
            json!({ "tenantId": id, "clientId": id, "clientSecret": "x", "workspaceId": id });
        let host = Canned::new(|request| {
            let token = request.url.ends_with("/token");
            (
                if token { 200 } else { 401 },
                r#"{"access_token":"x"}"#.into(),
            )
        });
        let plugin = Azure::new(host.clone());
        let said = ask(
            &plugin,
            "azure_logs_query",
            json!({ "query": "x" }),
            &config,
        )
        .await;
        assert_eq!(said, "Azure error: HTTP 401");
        assert_eq!(host.urls().len(), 4);
    }

    #[tokio::test]
    async fn a_token_is_never_used_by_another_configuration() {
        let id = "11111111-0000-4000-8000-00000000000a";
        let host = Canned::new(|_| (200, r#"{"access_token":"x"}"#.into()));
        let plugin = Azure::new(host.clone());
        for (secret, cloud) in [("a", ""), ("a", ""), ("b", ""), ("a", "AzureChinaCloud")] {
            let config =
                json!({ "tenantId": id, "clientId": id, "clientSecret": secret, "cloud": cloud });
            ask(&plugin, "azure_list_subscriptions", json!({}), &config).await;
        }
        let urls = host.urls();
        let asked = urls.iter().filter(|url| url.ends_with("/token"));
        assert_eq!(asked.count(), 3);
    }

    #[test]
    fn dates_are_read_in_the_usual_ways() {
        for (value, expected) in [
            ("2026", "2026-01-01T00:00:00Z"),
            ("2026-07", "2026-07-01T00:00:00Z"),
            ("2026-07-01T10:20", "2026-07-01T10:20:00Z"),
            ("2026-07-01 10:20:30", "2026-07-01T10:20:30Z"),
            ("2026-07-01T10:20:30.5-03:00", "2026-07-01T13:20:30Z"),
        ] {
            assert_eq!(instant(value, "to").unwrap(), expected, "{value}");
        }
        for value in ["", "ayer", "2026-13", "2026-02-30T10:00", "July 1, 2026"] {
            assert!(instant(value, "from").is_err(), "{value}");
        }
        let march = time::macros::datetime!(2028-03-31 23:00 UTC);
        let expected = ("2028-02-01T00:00:00Z", "2028-02-29T23:59:59Z");
        assert_eq!(last_month(march), (expected.0.into(), expected.1.into()));
    }
}
