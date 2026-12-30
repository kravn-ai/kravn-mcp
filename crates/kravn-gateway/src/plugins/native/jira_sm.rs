//! Jira Service Management: mesas de servicio, pedidos, plazos y colas. Son herramientas de Jira, con la misma
//! configuración, sobre otra API. Espejo de `plugins/jira-sm.ts`.

use super::atlassian::Site;
use super::jira::browse;
use crate::plugins::api::Host;
use crate::plugins::js::{
    arg, encode, given, list, raw_arg, stringify, text, text_or, truthy, whole_limit, yes,
};
use crate::plugins::sdk::{Args, ToolResult};
use anyhow::Result;
use form_urlencoded::Serializer;
use serde_json::{json, Value};

const API: &str = "/rest/servicedeskapi";

struct Desk<'a> {
    host: &'a dyn Host,
    site: &'a Site,
    args: &'a Args,
}

pub async fn call(host: &dyn Host, site: &Site, tool: &str, args: &Args) -> Result<ToolResult> {
    let desk = Desk { host, site, args };
    let done = match tool {
        "jsm_list_service_desks" => desk.desks().await,
        "jsm_list_request_types" => desk.request_types().await,
        "jsm_list_requests" => desk.requests().await,
        "jsm_get_request" => desk.request().await,
        "jsm_get_request_sla" => desk.sla().await,
        "jsm_list_queues" => desk.queues().await,
        "jsm_get_queue_issues" => desk.queue_issues().await,
        "jsm_list_organizations" => desk.organizations().await,
        "jsm_create_request" => desk.create().await,
        "jsm_add_request_comment" => desk.comment().await,
        _ => return Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
    };
    done.map_err(|error| {
        if !error.to_string().contains("rejected the credentials") {
            return error;
        }
        // Acá casi siempre quiere decir que la cuenta no es agente de la mesa.
        anyhow::anyhow!(
            "{error}\n\nJira Service Management access needs the AGENT role on the project — typically the \
             \"Service Desk Team\" role, NOT a read-only project role or plain Jira Software access. JSM permission \
             schemes grant \"Browse Projects\" only to the agent role (plus admins and portal customers), so a \
             read-only account can't see the project via JQL or the API at all (project = X → 0 issues; /queue and \
             /sla → 401/403). Assign the agent role under the JSM project's People/Access settings (it consumes a \
             JSM agent license), then retry. Note: an issue-level Security scheme may still limit a non-agent to \
             tickets it reports or participates in. Scoped API tokens also need read:servicedesk-request, \
             read:request.sla:jira-service-management and read:queue:jira-service-management."
        )
    })
}

impl Desk<'_> {
    async fn get(&self, path: &str) -> Result<Value> {
        let request = self.site.request("GET", &format!("{API}{path}"));
        // Las colas son una API experimental y la piden; en el resto no molesta.
        let request = request.header("x-experimentalapi", "opt-in");
        self.site.send(self.host, request).await
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let request = self.site.request("POST", &format!("{API}{path}"));
        let request = request.header("x-experimentalapi", "opt-in").json(body);
        self.site.send(self.host, request).await
    }

    /// Hasta `maxResults` filas, juntando páginas.
    async fn rows(&self, path: &str, default: f64) -> Result<Vec<Value>> {
        let want = whole_limit(self.args, "maxResults", default, 1.0, 100.0) as usize;
        let mark = if path.contains('?') { '&' } else { '?' };
        let mut rows = Vec::new();
        while rows.len() < want {
            let (start, limit) = (rows.len(), (want - rows.len()).min(50));
            let page = format!("{path}{mark}start={start}&limit={limit}");
            let data = self.get(&page).await?;
            let values = list(&data["values"]);
            rows.extend_from_slice(values);
            if values.is_empty() || truthy(&data["isLastPage"]) {
                break;
            }
        }
        rows.truncate(want);
        Ok(rows)
    }

    async fn desks(&self) -> Result<ToolResult> {
        let rows = self.rows("/servicedesk", 50.0).await?;
        if rows.is_empty() {
            return Ok(ToolResult::text(
                "No service desks visible to this account (is it a JSM agent?).",
            ));
        }
        Ok(listing("Service desks:", &rows, |sd| {
            let key = text_or(&sd["projectKey"], "?");
            format!("[{}] {key} — {}", text(&sd["id"]), text(&sd["projectName"]))
        }))
    }

    async fn request_types(&self) -> Result<ToolResult> {
        let desk = arg(self.args, "serviceDeskId");
        if desk.is_empty() {
            return Ok(ToolResult::error("Error: serviceDeskId is required."));
        }
        let path = format!("/servicedesk/{}/requesttype", encode(&desk));
        let rows = self.rows(&path, 50.0).await?;
        if rows.is_empty() {
            return Ok(ToolResult::text(format!(
                "No request types for service desk {desk}."
            )));
        }
        let title = format!("Request types for service desk {desk}:");
        Ok(listing(&title, &rows, |kind| {
            let description = text(&kind["description"]);
            let description = if description.is_empty() {
                description
            } else {
                format!(" — {description}")
            };
            format!(
                "[{}] {}{description}",
                text(&kind["id"]),
                text(&kind["name"])
            )
        }))
    }

    async fn requests(&self) -> Result<ToolResult> {
        let path = format!("/request?{}", request_filter(self.args));
        let rows = self.rows(&path, 25.0).await?;
        if rows.is_empty() {
            return Ok(ToolResult::text("No requests matched."));
        }
        let title = format!("{} request(s):", rows.len());
        Ok(listing(&title, &rows, |r| {
            let when = text(given([
                &r["createdDate"]["friendly"],
                &r["createdDate"]["jira"],
            ]));
            let when = if when.is_empty() {
                when
            } else {
                format!("  ({when})")
            };
            format!(
                "{}  [{}]  {}  —  {}{when}",
                text(&r["issueKey"]),
                text_or(&r["currentStatus"]["status"], "—"),
                summary(r),
                reporter(r)
            )
        }))
    }

    async fn request(&self) -> Result<ToolResult> {
        let key = arg(self.args, "issueKey");
        if key.is_empty() {
            return Ok(ToolResult::error("Error: issueKey is required."));
        }
        let path = format!(
            "/request/{}?expand=requestType,serviceDesk,status",
            encode(&key)
        );
        let r = self.get(&path).await?;
        let key = text_or(&r["issueKey"], &key);
        let desk = &r["serviceDesk"];
        let desk = given([&desk["projectName"], &desk["projectKey"]]);
        let created = &r["createdDate"];
        let created = given([&created["friendly"], &created["jira"]]);
        let mut out = vec![
            format!("# {key} — {}", summary(&r)),
            text_or(&r["_links"]["web"], &browse(self.site, &key)),
            String::new(),
            format!(
                "Status:       {}",
                text_or(&r["currentStatus"]["status"], "—")
            ),
            format!("Request type: {}", text_or(&r["requestType"]["name"], "—")),
            format!("Service desk: {}", text_or(desk, "—")),
            format!("Reporter:     {}", reporter(&r)),
            format!("Created:      {}", text_or(created, "—")),
        ];
        let fields: Vec<_> = list(&r["requestFieldValues"])
            .iter()
            .filter(|f| f["fieldId"] != "summary" && truthy(&f["value"]))
            .map(|f| {
                let value = match &f["value"] {
                    Value::String(value) => value.clone(),
                    other => stringify(other),
                };
                format!("{}: {value}", text(given([&f["label"], &f["fieldId"]])))
            })
            .collect();
        if !fields.is_empty() {
            out.extend([String::new(), "## Fields".into()]);
            out.extend(fields);
        }
        Ok(ToolResult::text(out.join("\n")))
    }

    async fn sla(&self) -> Result<ToolResult> {
        let key = arg(self.args, "issueKey");
        if key.is_empty() {
            return Ok(ToolResult::error("Error: issueKey is required."));
        }
        let data = self.get(&format!("/request/{}/sla", encode(&key))).await?;
        let rows = list(&data["values"]);
        if rows.is_empty() {
            return Ok(ToolResult::text(format!("{key} has no SLAs.")));
        }
        Ok(listing(&format!("SLAs for {key}:"), rows, |s| {
            let ongoing = &s["ongoingCycle"];
            let last = list(&s["completedCycles"]).last().unwrap_or(&Value::Null);
            let cycle = given([ongoing, last]);
            let part = |time: &Value, wrap: &dyn Fn(String) -> String| match &time["friendly"] {
                time if truthy(time) => wrap(text(time)),
                _ => String::new(),
            };
            format!(
                "{} — {} ({}{}{})",
                text_or(&s["name"], "SLA"),
                if truthy(&cycle["breached"]) {
                    "BREACHED"
                } else {
                    "on track"
                },
                if truthy(ongoing) {
                    "ongoing"
                } else {
                    "completed"
                },
                part(&cycle["remainingTime"], &|t| format!(", {t} remaining")),
                part(&cycle["goalDuration"], &|t| format!(", goal {t}"))
            )
        }))
    }

    async fn queues(&self) -> Result<ToolResult> {
        let desk = arg(self.args, "serviceDeskId");
        if desk.is_empty() {
            return Ok(ToolResult::error("Error: serviceDeskId is required."));
        }
        let path = format!("/servicedesk/{}/queue?includeCount=true", encode(&desk));
        let rows = self.rows(&path, 50.0).await?;
        if rows.is_empty() {
            return Ok(ToolResult::text(format!(
                "No queues for service desk {desk}."
            )));
        }
        let title = format!("Queues for service desk {desk}:");
        Ok(listing(&title, &rows, |q| {
            let count = text_or(&q["issueCount"], "0");
            format!(
                "[{}] {} — {count} issue(s)",
                text(&q["id"]),
                text(&q["name"])
            )
        }))
    }

    async fn queue_issues(&self) -> Result<ToolResult> {
        let (desk, queue) = (arg(self.args, "serviceDeskId"), arg(self.args, "queueId"));
        if desk.is_empty() || queue.is_empty() {
            return Ok(ToolResult::error(
                "Error: serviceDeskId and queueId are required.",
            ));
        }
        let path = format!(
            "/servicedesk/{}/queue/{}/issue",
            encode(&desk),
            encode(&queue)
        );
        let rows = self.rows(&path, 50.0).await?;
        if rows.is_empty() {
            return Ok(ToolResult::text(format!("Queue {queue} is empty.")));
        }
        let title = format!("{} issue(s) in queue {queue}:", rows.len());
        Ok(listing(&title, &rows, |issue| {
            let f = &issue["fields"];
            let status = text_or(&f["status"]["name"], "—");
            format!(
                "{}  {}  [{status}]",
                text(&issue["key"]),
                text(&f["summary"])
            )
        }))
    }

    async fn organizations(&self) -> Result<ToolResult> {
        let desk = arg(self.args, "serviceDeskId");
        let (path, of) = if desk.is_empty() {
            ("/organization".into(), String::new())
        } else {
            (
                format!("/servicedesk/{}/organization", encode(&desk)),
                format!(" for service desk {desk}"),
            )
        };
        let rows = self.rows(&path, 50.0).await?;
        if rows.is_empty() {
            return Ok(ToolResult::text("No organizations found."));
        }
        Ok(listing(&format!("Organizations{of}:"), &rows, |o| {
            format!("[{}] {}", text(&o["id"]), text(&o["name"]))
        }))
    }

    async fn create(&self) -> Result<ToolResult> {
        let get = |name| arg(self.args, name);
        let (desk, kind, title) = (get("serviceDeskId"), get("requestTypeId"), get("summary"));
        if desk.is_empty() || kind.is_empty() || title.is_empty() {
            return Ok(ToolResult::error(
                "Error: serviceDeskId, requestTypeId and summary are required.",
            ));
        }
        let mut body = json!({
            "serviceDeskId": desk, "requestTypeId": kind, "requestFieldValues": { "summary": title },
        });
        let description = raw_arg(self.args, "description");
        if !description.trim().is_empty() {
            body["requestFieldValues"]["description"] = description.into();
        }
        let on_behalf_of = get("raiseOnBehalfOf");
        if !on_behalf_of.is_empty() {
            body["raiseOnBehalfOf"] = on_behalf_of.into();
        }
        let made = self.post("/request", &body).await?;
        let key = text_or(&made["issueKey"], "(unknown)");
        let url = text_or(&made["_links"]["web"], &browse(self.site, &key));
        Ok(ToolResult::text(format!("Created request {key}: {url}")))
    }

    async fn comment(&self) -> Result<ToolResult> {
        let (key, body) = (arg(self.args, "issueKey"), raw_arg(self.args, "body"));
        if key.is_empty() || body.trim().is_empty() {
            return Ok(ToolResult::error("Error: issueKey and body are required."));
        }
        // Un comentario público lo ve el cliente: un "false" escrito como texto también lo deja interno.
        let public = self.args.get("public").is_none_or(yes);
        let path = format!("/request/{}/comment", encode(&key));
        self.post(&path, &json!({ "body": body, "public": public }))
            .await?;
        let kind = if public { "Public" } else { "Internal" };
        Ok(ToolResult::text(format!("{kind} comment added to {key}.")))
    }
}

fn listing(title: &str, rows: &[Value], line: impl Fn(&Value) -> String) -> ToolResult {
    let lines: Vec<_> = rows.iter().map(|row| format!("• {}", line(row))).collect();
    ToolResult::text(format!("{title}\n\n{}", lines.join("\n")))
}

fn request_filter(args: &Args) -> String {
    let or_all = |name| text_or(args.get(name).unwrap_or(&Value::Null), "ALL_REQUESTS");
    let given = |name| args.get(name).filter(|v| truthy(v)).map(text);
    let mut query = Serializer::new(String::new());
    for (name, value) in [
        ("serviceDeskId", given("serviceDeskId")),
        ("requestTypeId", given("requestTypeId")),
        ("requestStatus", Some(or_all("requestStatus"))),
        ("requestOwnership", Some(or_all("requestOwnership"))),
        ("searchTerm", given("searchTerm")),
        // Sin esto, el estado no viene en la lista.
        ("expand", Some("status".into())),
    ] {
        query.extend_pairs(value.map(|value| (name, value)));
    }
    query.finish()
}

/// El título de un pedido viene entre sus campos.
fn summary(request: &Value) -> String {
    let fields = list(&request["requestFieldValues"]);
    let found = fields.iter().find(|f| f["fieldId"] == "summary");
    found.map(|f| text(&f["value"])).unwrap_or_default()
}

fn reporter(request: &Value) -> String {
    let who = &request["reporter"];
    text_or(given([&who["displayName"], &who["emailAddress"]]), "—")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::api::{Reply, Request};
    use crate::plugins::replay::Fake;

    // El TS lo publicaría: para JavaScript, el texto "false" es un sí.
    #[tokio::test]
    async fn an_internal_comment_never_goes_public() {
        let config = json!({ "baseUrl": "https://a.com", "email": "a", "apiToken": "b" });
        let site = Site::read(config.as_object().unwrap(), "Jira").unwrap();
        let host = Fake(|request: Request| {
            let sent: Value = serde_json::from_slice(&request.body.unwrap()).unwrap();
            assert_eq!(sent["public"], false);
            Reply {
                status: 201,
                ..Reply::default()
            }
        });
        for public in [json!(false), json!("false"), json!(null)] {
            let args = json!({ "issueKey": "S-1", "body": "x", "public": public });
            let done = call(
                &host,
                &site,
                "jsm_add_request_comment",
                args.as_object().unwrap(),
            );
            let expected = ToolResult::text("Internal comment added to S-1.");
            assert_eq!(done.await.unwrap(), expected);
        }
    }
}
