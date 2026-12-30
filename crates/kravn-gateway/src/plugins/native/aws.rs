//! AWS: costos, logs e inventario, solo lectura. Espejo de `plugins/aws.ts`. Los pedidos van firmados con
//! Signature V4 y siempre a servidores de Amazon: de la configuración solo sale la región, ya revisada.

use crate::crypto::short_hash;
use crate::plugins::api::{Host, Request};
use crate::plugins::js::{arg, arg_or, clip, first, limit, list, object, shown, text, text_or};
use crate::plugins::js::{fixed, iso, number, pretty, stringify, truthy};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use hmac::{Hmac, Mac};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const COST_GROUPS: [&str; 6] = [
    "SERVICE",
    "REGION",
    "LINKED_ACCOUNT",
    "USAGE_TYPE",
    "INSTANCE_TYPE",
    "PURCHASE_TYPE",
];
const COST_METRICS: [&str; 5] = [
    "UnblendedCost",
    "BlendedCost",
    "AmortizedCost",
    "NetUnblendedCost",
    "NetAmortizedCost",
];

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("aws.json")));

pub struct Aws(pub Arc<dyn Host>);

/// Quién firma los pedidos.
struct Principal {
    key_id: String,
    secret: String,
    session: String,
    region: String,
}

#[async_trait]
impl Server for Aws {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Principal {
    fn read(config: &Config) -> Result<Self> {
        static REGION: LazyLock<Regex> =
            LazyLock::new(|| Regex::new("^[a-z]{2}-[a-z]+-[0-9]$").unwrap());
        let get = |name| arg(config, name);
        let (key_id, secret) = (get("accessKeyId"), get("secretAccessKey"));
        if key_id.is_empty() || secret.is_empty() {
            bail!(
                "AWS is not configured. Set the Access Key ID and Secret Access Key of an IAM principal with \
                 read-only permissions."
            );
        }
        let mut region = get("region");
        if region.is_empty() {
            region = "us-east-1".into();
        }
        if !REGION.is_match(&region) {
            bail!("Invalid AWS region (e.g. us-east-1).");
        }
        Ok(Self {
            key_id,
            secret,
            session: get("sessionToken"),
            region,
        })
    }
}

impl Aws {
    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let who = Principal::read(config)?;
        match tool {
            "aws_cost_by_service" => self.cost(&who, args).await,
            "aws_list_log_groups" => self.log_groups(&who, args).await,
            "aws_logs_query" => self.logs(&who, args).await,
            "aws_list_resources" => self.resources(&who, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn send(
        &self,
        who: &Principal,
        service: &str,
        region: &str,
        target: &str,
        body: &Value,
    ) -> Result<Value> {
        let host = format!("{service}.{region}.amazonaws.com");
        let body = stringify(body);
        let at = iso(self.0.now());
        // 2026-01-01T00:00:00.000Z → 20260101T000000Z
        let date = at[..19].replace(['-', ':'], "") + "Z";
        let day = &date[..8];

        // En orden alfabético, como los pide la firma. `host` lo pone la conexión.
        let mut headers = vec![
            ("content-type", "application/x-amz-json-1.1"),
            ("host", &host),
            ("x-amz-date", &date),
        ];
        if !who.session.is_empty() {
            headers.push(("x-amz-security-token", &who.session));
        }
        headers.push(("x-amz-target", target));

        let names: Vec<_> = headers.iter().map(|(name, _)| *name).collect();
        let names = names.join(";");
        let lines = headers
            .iter()
            .map(|(name, value)| format!("{name}:{value}\n"));
        let canonical = [
            "POST",
            "/",
            "",
            &lines.collect::<String>(),
            &names,
            &sha256(&body),
        ];
        let scope = format!("{day}/{region}/{service}/aws4_request");
        let to_sign = [
            "AWS4-HMAC-SHA256",
            &date,
            &scope,
            &sha256(&canonical.join("\n")),
        ];
        let key = [day, region, service, "aws4_request", &to_sign.join("\n")]
            .iter()
            .fold(format!("AWS4{}", who.secret).into_bytes(), |key, data| {
                hmac(&key, data)
            });
        let signature: String = key.iter().map(|b| format!("{b:02x}")).collect();

        let mut request = Request::new("POST", format!("https://{host}/")).timeout(30);
        for (name, value) in headers.into_iter().filter(|(name, _)| *name != "host") {
            request = request.header(name, value);
        }
        let request = request
            .header(
                "authorization",
                format!(
                    "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}",
                    who.key_id
                ),
            )
            .body(body);
        let sent = self.0.send(request).await;
        let reply = sent.map_err(|e| anyhow!("Could not reach AWS ({service}): {e}"))?;
        let Some(data) = reply.json_or_empty() else {
            bail!("AWS returned a non-JSON response (HTTP {}).", reply.status);
        };
        if !reply.ok() {
            let why = first([&data["message"], &data["Message"], &data["__type"]]);
            let why = if why.is_empty() {
                format!("HTTP {}", reply.status)
            } else {
                why
            };
            bail!("{}", clip(&format!("AWS {service} error: {why}"), 800));
        }
        Ok(data)
    }

    async fn cost(&self, who: &Principal, args: &Args) -> Result<ToolResult> {
        let today = iso(self.0.now());
        let tomorrow = iso(self.0.now() + time::Duration::DAY);
        let start = arg_or(args, "start", &format!("{}-01", &today[..7]));
        let end = arg_or(args, "end", &tomorrow[..10]);
        let granularity = arg_or(args, "granularity", "MONTHLY").to_uppercase();
        if !matches!(&*granularity, "MONTHLY" | "DAILY") {
            bail!("granularity must be MONTHLY or DAILY.");
        }
        let group = arg_or(args, "groupBy", "SERVICE").to_uppercase();
        if !COST_GROUPS.contains(&&*group) {
            bail!("groupBy must be one of: {}.", COST_GROUPS.join(", "));
        }
        let metric = arg_or(args, "metric", "UnblendedCost");
        if !COST_METRICS.contains(&&*metric) {
            bail!("metric must be one of: {}.", COST_METRICS.join(", "));
        }
        let body = json!({
            "TimePeriod": { "Start": start, "End": end },
            "Granularity": granularity,
            "Metrics": [metric],
            "GroupBy": [{ "Type": "DIMENSION", "Key": group }],
        });
        // Los costos son de toda la cuenta, y solo se los consulta en esta región.
        let target = "AWSInsightsIndexService.GetCostAndUsage";
        let data = self.send(who, "ce", "us-east-1", target, &body).await?;

        let mut out = Vec::new();
        for period in list(&data["ResultsByTime"]) {
            let time = &period["TimePeriod"];
            let (start, end) = (shown(time.get("Start")), shown(time.get("End")));
            out.push(format!("# {start} → {end}"));
            let groups = list(&period["Groups"]);
            let mut rows: Vec<_> = groups
                .iter()
                .map(|g| {
                    let keys: Vec<_> = list(&g["Keys"]).iter().map(text).collect();
                    let spent = &g["Metrics"][&metric];
                    let amount = number(Some(&spent["Amount"]));
                    (amount, text(&spent["Unit"]), keys.join("/"))
                })
                .collect();
            rows.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (amount, unit, key) in rows {
                out.push(format!("  {} {unit}  —  {key}", fixed(amount, 2)));
            }
            if groups.is_empty() {
                let total = &period["Total"][&metric];
                let amount = text_or(&total["Amount"], "0");
                out.push(format!("  (total {amount} {})", text(&total["Unit"])));
            }
        }
        if out.is_empty() {
            return Ok(ToolResult::text("No cost data for the period."));
        }
        Ok(ToolResult::text(clip(&out.join("\n"), 6000)))
    }

    async fn log_groups(&self, who: &Principal, args: &Args) -> Result<ToolResult> {
        let mut body = json!({ "limit": 50 });
        if let Some(prefix) = args.get("prefix").filter(|v| truthy(v)) {
            body["logGroupNamePrefix"] = text(prefix).into();
        }
        let target = "Logs_20140328.DescribeLogGroups";
        let data = self.send(who, "logs", &who.region, target, &body).await?;
        let groups: Vec<_> = list(&data["logGroups"])
            .iter()
            .map(|g| {
                let bytes = text_or(&g["storedBytes"], "0");
                format!("• {}  ({bytes} bytes)", shown(g.get("logGroupName")))
            })
            .collect();
        if groups.is_empty() {
            return Ok(ToolResult::text("No log groups found."));
        }
        Ok(ToolResult::text(clip(&groups.join("\n"), 6000)))
    }

    async fn logs(&self, who: &Principal, args: &Args) -> Result<ToolResult> {
        let groups = names(args, "logGroupNames")?;
        let query = arg(args, "query");
        if query.is_empty() {
            return Ok(ToolResult::error(
                "Error: query (a Logs Insights query) is required.",
            ));
        }
        let hours = limit(args, "hours", 1.0, 1.0, 168.0);
        let rows = limit(args, "limit", 100.0, 1.0, 1000.0) as i64;
        let end = self.0.now().unix_timestamp();
        let body = json!({
            "logGroupNames": groups,
            "queryString": query,
            "startTime": end - (hours * 3600.0) as i64,
            "endTime": end,
            "limit": rows,
        });
        let target = "Logs_20140328.StartQuery";
        let started = self.send(who, "logs", &who.region, target, &body).await?;
        let id = &started["queryId"];
        if !truthy(id) {
            bail!("CloudWatch did not return a queryId.");
        }
        let body = json!({ "queryId": id });
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let target = "Logs_20140328.GetQueryResults";
            let data = self.send(who, "logs", &who.region, target, &body).await?;
            match data["status"].as_str() {
                Some("Complete") => {
                    let rows: Vec<_> = list(&data["results"]).iter().map(log_row).collect();
                    return Ok(ToolResult::text(format!(
                        "{} row(s):\n\n{}",
                        rows.len(),
                        clip(&pretty(&rows.into()), 6000)
                    )));
                }
                Some(status @ ("Failed" | "Cancelled" | "Timeout")) => {
                    return Ok(ToolResult::error(format!("Query {status}.")))
                }
                _ => {}
            }
        }
        Ok(ToolResult::error(
            "Query still running after 30s — narrow the time window or query and try again.",
        ))
    }

    async fn resources(&self, who: &Principal, args: &Args) -> Result<ToolResult> {
        let given = |name| args.get(name).is_some_and(truthy);
        let mut body = json!({ "ResourcesPerPage": 100 });
        if given("resourceTypes") {
            body["ResourceTypeFilters"] = names(args, "resourceTypes")?.into();
        }
        if given("tagKey") {
            let mut filter = json!({ "Key": text(&args["tagKey"]) });
            if given("tagValues") {
                filter["Values"] = names(args, "tagValues")?.into();
            }
            body["TagFilters"] = json!([filter]);
        }
        let target = "ResourceGroupsTaggingAPI_20170126.GetResources";
        let data = self
            .send(who, "tagging", &who.region, target, &body)
            .await?;
        let items: Vec<_> = list(&data["ResourceTagMappingList"])
            .iter()
            .map(|r| {
                let tags = list(&r["Tags"]);
                let tags = tags
                    .iter()
                    .filter_map(|t| Some((shown(t.get("Key")), t.get("Value")?.clone())));
                let tags = Value::Object(tags.collect());
                object([("arn", r.get("ResourceARN")), ("tags", Some(&tags))])
            })
            .collect();
        let more = if truthy(&data["PaginationToken"]) {
            "\n\n(more resources available — refine with resourceTypes/tags)"
        } else {
            ""
        };
        Ok(ToolResult::text(format!(
            "{} resource(s):\n\n{}{more}",
            items.len(),
            clip(&pretty(&items.into()), 6000)
        )))
    }
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mac = Hmac::<Sha256>::new_from_slice(key);
    let mut mac = mac.expect("HMAC acepta claves de cualquier largo");
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn sha256(text: &str) -> String {
    short_hash(text, 64)
}

/// Una lista de textos, que puede venir como lista o como JSON escrito en un texto.
fn names(args: &Args, name: &str) -> Result<Vec<String>> {
    let given = args.get(name).cloned().unwrap_or_default();
    let given = match &given {
        Value::String(text) => {
            serde_json::from_str(text).map_err(|_| anyhow!("{name} must be a JSON array."))?
        }
        _ => given,
    };
    match given.as_array() {
        Some(items) if !items.is_empty() => Ok(items.iter().map(text).collect()),
        _ => bail!("{name} must be a non-empty JSON array."),
    }
}

/// Una fila de CloudWatch, que llega como una lista de campos. `@ptr` es un puntero interno.
fn log_row(fields: &Value) -> Value {
    let fields = list(fields).iter().filter(|f| f["field"] != "@ptr");
    let row: Map<_, _> = fields
        .filter_map(|f| Some((shown(f.get("field")), f.get("value")?.clone())))
        .collect();
    row.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    // Con el reloj de tokio quieto, las esperas entre consultas pasan al instante.
    #[tokio::test(start_paused = true)]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/aws.json");
        replay::check(recorded, |host| Box::new(Aws(host))).await;
    }
}
