//! Jira, con Jira Service Management en `jira_sm`. Espejo de `plugins/jira.ts`.

use super::atlassian::{adf_to_text, to_adf, Site};
use super::jira_sm;
use crate::plugins::api::Host;
use crate::plugins::js::{
    arg, clip, encode, given, json_number, limit, list, number, raw_arg, sort_key, stringify, text,
    text_or, truthy, whole_limit,
};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

const API: &str = "/rest/api/3";
/// Lo más que Jira da por página.
const PAGE: f64 = 100.0;
const SEARCH_FIELDS: [&str; 6] = [
    "summary",
    "status",
    "assignee",
    "issuetype",
    "priority",
    "updated",
];
/// Los campos que el detalle muestra en un lugar fijo.
const FIXED_FIELDS: [&str; 11] = [
    "summary",
    "description",
    "status",
    "assignee",
    "reporter",
    "priority",
    "issuetype",
    "created",
    "updated",
    "labels",
    "comment",
];

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("jira.json")));

pub struct Jira(pub Arc<dyn Host>);

#[async_trait]
impl Server for Jira {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Jira {
    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let site = Site::read(config, "Jira")?;
        match tool {
            "jira_search" => self.search(&site, args).await,
            "jira_get_issue" => self.issue(&site, args).await,
            "jira_get_comments" => self.comments(&site, args).await,
            "jira_list_projects" => self.projects(&site, args).await,
            "jira_create_issue" => self.create(&site, args).await,
            "jira_update_issue" => self.update(&site, args).await,
            "jira_add_comment" => self.comment(&site, args).await,
            "jira_transition_issue" => self.transition(&site, args).await,
            _ => jira_sm::call(&*self.0, &site, tool, args).await,
        }
    }

    async fn search(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let jql = arg(args, "jql");
        if jql.is_empty() {
            return Ok(ToolResult::error("Error: jql is required."));
        }
        let count = limit(args, "maxResults", 25.0, 1.0, 200.0);
        let start = limit(args, "startAt", 0.0, 0.0, f64::INFINITY);
        // Las columnas pueden venir en una lista o en un texto separado con comas.
        let columns: Vec<String> = match args.get("fields") {
            Some(Value::Array(names)) => names.iter().map(text).collect(),
            _ => raw_arg(args, "fields")
                .split(',')
                .map(String::from)
                .collect(),
        };
        let columns: Vec<_> = columns.iter().map(|c| c.trim()).collect();
        let columns: Vec<_> = columns.into_iter().filter(|c| !c.is_empty()).collect();

        let catalog = if columns.is_empty() {
            HashMap::new()
        } else {
            self.catalog(site).await?
        };
        // Cada columna con el identificador de su campo, si existe.
        let columns: Vec<_> = columns
            .into_iter()
            .map(|label| (label, catalog.get(&label.to_lowercase()).map(field_id)))
            .collect();
        let mut wanted: Vec<String> = Vec::new();
        for id in columns.iter().filter_map(|(_, id)| id.as_ref()) {
            if !wanted.contains(id) {
                wanted.push(id.clone());
            }
        }
        if wanted.is_empty() {
            wanted = SEARCH_FIELDS.map(String::from).into();
        }

        let issues = self.issues(site, &jql, start, count, &wanted).await?;
        if issues.is_empty() {
            return Ok(ToolResult::text(if start > 0.0 {
                format!("No more issues past offset {start} for: {jql}")
            } else {
                format!("No issues matched: {jql}")
            }));
        }
        let lines: Vec<_> = issues
            .iter()
            .map(|issue| {
                let (key, f) = (text(&issue["key"]), &issue["fields"]);
                if columns.is_empty() {
                    let kind = text_or(&f["issuetype"]["name"], "—");
                    let status = text_or(&f["status"]["name"], "—");
                    let who = text_or(&f["assignee"]["displayName"], "Unassigned");
                    let summary = text(&f["summary"]);
                    return format!("• {key}  [{kind}/{status}]  {summary}  —  {who}");
                }
                let cells = columns.iter().map(|(label, id)| {
                    let value = id.as_ref().map(|id| show(&f[id])).unwrap_or_default();
                    let value = if value.is_empty() { "—" } else { &value };
                    format!("{label}: {value}")
                });
                format!("• {key}  {}", cells.collect::<Vec<_>>().join("  |  "))
            })
            .collect();
        let window = if start > 0.0 {
            format!(" (from offset {start})")
        } else {
            String::new()
        };
        let missing: Vec<_> = columns.iter().filter(|(_, id)| id.is_none()).collect();
        let note = if missing.is_empty() {
            String::new()
        } else {
            let names: Vec<_> = missing.iter().map(|(label, _)| *label).collect();
            format!(
                "\n\n(no field matched: {} — run jira_get_issue on one issue to see exact names)",
                names.join(", ")
            )
        };
        Ok(ToolResult::text(format!(
            "{} issue(s) for `{jql}`{window}:\n\n{}{note}",
            issues.len(),
            lines.join("\n")
        )))
    }

    /// Los resultados de `start` a `start + count`, juntando páginas. Primero prueba la búsqueda de la nube,
    /// que avanza con un cursor; las instalaciones propias no la tienen y usan la clásica.
    async fn issues(
        &self,
        site: &Site,
        jql: &str,
        start: f64,
        count: f64,
        fields: &[String],
    ) -> Result<Vec<Value>> {
        static NOT_HERE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new("HTTP 40[04]|Not found").unwrap());
        let target = start + count;
        let (mut classic, mut cursor) = (false, Value::Null);
        let mut seen = 0.0;
        let mut kept = Vec::new();
        while seen < target {
            let want = PAGE.min(target - seen);
            let mut query =
                json!({ "jql": jql, "maxResults": json_number(want), "fields": fields });
            let mut data = Value::Null;
            if !classic {
                if truthy(&cursor) {
                    query["nextPageToken"] = cursor.clone();
                }
                let path = format!("{API}/search/jql");
                match site.post(&*self.0, &path, &query).await {
                    Ok(found) => data = found,
                    Err(e) if seen == 0.0 && NOT_HERE.is_match(&e.to_string()) => classic = true,
                    Err(e) => return Err(e),
                }
            }
            if classic {
                query["startAt"] = json_number(seen);
                data = site
                    .post(&*self.0, &format!("{API}/search"), &query)
                    .await?;
            }
            let page = list(&data["issues"]);
            // Solo se guarda lo pedido: lo anterior a `start` puede ser muchísimo.
            for issue in page {
                if seen >= start.trunc() && seen < target.trunc() {
                    kept.push(issue.clone());
                }
                seen += 1.0;
            }
            cursor = data["nextPageToken"].clone();
            let total = number(Some(&data["total"]));
            let last = if classic {
                (page.len() as f64) < want || (total > 0.0 && seen >= total)
            } else {
                !truthy(&cursor) || truthy(&data["isLast"])
            };
            if page.is_empty() || last {
                break;
            }
        }
        Ok(kept)
    }

    /// Todos los campos del sitio, por nombre y por identificador, en minúsculas.
    async fn catalog(&self, site: &Site) -> Result<HashMap<String, Value>> {
        let data = site.get(&*self.0, &format!("{API}/field")).await?;
        let mut catalog = HashMap::new();
        for field in list(&data).iter().filter(|f| truthy(&f["id"])) {
            for name in [&field["id"], &field["name"]] {
                if truthy(name) {
                    catalog.insert(text(name).to_lowercase(), field.clone());
                }
            }
        }
        Ok(catalog)
    }

    async fn issue(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let key = arg(args, "issueKey");
        if key.is_empty() {
            return Ok(ToolResult::error("Error: issueKey is required."));
        }
        let path = format!("{API}/issue/{}?fields=*all&expand=names", encode(&key));
        let issue = site.get(&*self.0, &path).await?;
        let (key, f) = (text_or(&issue["key"], &key), &issue["fields"]);
        let empty = Map::new();
        let mut others: Vec<_> = f
            .as_object()
            .unwrap_or(&empty)
            .iter()
            .filter(|(id, _)| !FIXED_FIELDS.contains(&id.as_str()))
            .map(|(id, value)| {
                let name = text(&issue["names"][id]);
                (if name.is_empty() { id.clone() } else { name }, show(value))
            })
            .filter(|(_, value)| !value.is_empty())
            .collect();
        others.sort_by_cached_key(|(name, _)| sort_key(name));

        let or = |value: &Value, other: &str| text_or(value, other);
        let mut out = vec![
            format!("# {key} — {}", text(&f["summary"])),
            browse(site, &key),
            String::new(),
            format!("Type:     {}", or(&f["issuetype"]["name"], "—")),
            format!("Status:   {}", or(&f["status"]["name"], "—")),
            format!("Priority: {}", or(&f["priority"]["name"], "—")),
            format!(
                "Assignee: {}",
                or(&f["assignee"]["displayName"], "Unassigned")
            ),
            format!("Reporter: {}", or(&f["reporter"]["displayName"], "—")),
        ];
        let labels: Vec<_> = list(&f["labels"]).iter().map(text).collect();
        if !labels.is_empty() {
            out.push(format!("Labels:   {}", labels.join(", ")));
        }
        out.push(format!("Updated:  {}", or(&f["updated"], "—")));
        let comments = &f["comment"]["total"];
        if truthy(comments) {
            out.push(format!(
                "Comments: {} — read with jira_get_comments",
                text(comments)
            ));
        }
        if !others.is_empty() {
            out.extend([String::new(), "## Fields".into()]);
            out.extend(
                others
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}")),
            );
        }
        let description = adf_to_text(&f["description"]);
        out.push(String::new());
        out.push(match description.trim() {
            "" => "(no description)".into(),
            text => format!("## Description\n{text}"),
        });
        Ok(ToolResult::text(out.join("\n")))
    }

    async fn comments(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let key = arg(args, "issueKey");
        if key.is_empty() {
            return Ok(ToolResult::error("Error: issueKey is required."));
        }
        let start = whole_limit(args, "startAt", 0.0, 0.0, f64::MAX);
        let count = whole_limit(args, "maxResults", 20.0, 1.0, 100.0);
        // Del más viejo al más nuevo, para leer la charla de arriba hacia abajo.
        let path = format!(
            "{API}/issue/{}/comment?startAt={start}&maxResults={count}&orderBy=created",
            encode(&key)
        );
        let data = site.get(&*self.0, &path).await?;
        let comments = list(&data["comments"]);
        if comments.is_empty() {
            let past = if start > 0.0 {
                format!(" past offset {start}")
            } else {
                String::new()
            };
            return Ok(ToolResult::text(format!("{key} has no comments{past}.")));
        }
        let blocks: Vec<_> = comments
            .iter()
            .map(|c| {
                let author = &c["author"];
                let who = given([&author["displayName"], &author["emailAddress"]]);
                let edited = truthy(&c["updated"]) && c["updated"] != c["created"];
                let body = adf_to_text(&c["body"]);
                format!(
                    "── {} · {}{}\n{}",
                    text_or(who, "Unknown"),
                    text(&c["created"]),
                    if edited { " (edited)" } else { "" },
                    match body.trim() {
                        "" => "(empty)",
                        body => body,
                    }
                )
            })
            .collect();
        let end = start + comments.len() as f64;
        let total = match &data["total"] {
            Value::Null => comments.len() as f64,
            total => number(Some(total)),
        };
        let more = if end < total {
            format!("\n\n…{} more — call again with startAt={end}.", total - end)
        } else {
            String::new()
        };
        Ok(ToolResult::text(format!(
            "# Comments on {key} — showing {}–{end} of {total}\n{}\n\n{}{more}",
            start + 1.0,
            browse(site, &key),
            blocks.join("\n\n")
        )))
    }

    async fn projects(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let query = arg(args, "query");
        let filter = if query.is_empty() {
            String::new()
        } else {
            format!("&query={}", encode(&query))
        };
        let path = format!("{API}/project/search?maxResults=50{filter}");
        let projects = match site.get(&*self.0, &path).await {
            Ok(data) => list(&data["values"]).to_vec(),
            // Las instalaciones propias dan la lista entera, sin buscador.
            Err(_) => {
                let data = site.get(&*self.0, &format!("{API}/project")).await?;
                let query = query.to_lowercase();
                let matches = |p: &&Value| {
                    let name = format!("{} {}", text(&p["key"]), text(&p["name"]));
                    name.to_lowercase().contains(&query)
                };
                list(&data).iter().filter(matches).cloned().collect()
            }
        };
        if projects.is_empty() {
            return Ok(ToolResult::text("No projects found."));
        }
        let lines: Vec<_> = projects
            .iter()
            .map(|p| format!("• {}  —  {}", text(&p["key"]), text(&p["name"])))
            .collect();
        Ok(ToolResult::text(format!(
            "Projects:\n\n{}",
            lines.join("\n")
        )))
    }

    async fn create(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let (project, kind) = (arg(args, "projectKey"), arg(args, "issueType"));
        let (summary, description) = (arg(args, "summary"), raw_arg(args, "description"));
        if project.is_empty() || kind.is_empty() || summary.is_empty() {
            return Ok(ToolResult::error(
                "Error: projectKey, issueType and summary are required.",
            ));
        }
        let mut fields = json!({
            "project": { "key": project }, "issuetype": { "name": kind }, "summary": summary,
        });
        if !description.trim().is_empty() {
            fields["description"] = to_adf(&description);
        }
        let path = format!("{API}/issue");
        let made = site
            .post(&*self.0, &path, &json!({ "fields": fields }))
            .await?;
        let key = text_or(&made["key"], "(unknown)");
        Ok(ToolResult::text(format!(
            "Created {key}: {}",
            browse(site, &key)
        )))
    }

    async fn update(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let key = arg(args, "issueKey");
        if key.is_empty() {
            return Ok(ToolResult::error("Error: issueKey is required."));
        }
        let given = args.get("fields").and_then(Value::as_object);
        let mut wanted = given.cloned().unwrap_or_default();
        for name in ["summary", "description"] {
            if let Some(value) = args.get(name) {
                wanted.insert(name.into(), value.clone());
            }
        }
        if wanted.is_empty() {
            return Ok(ToolResult::error(
                "Error: nothing to update — pass `fields`, `summary` or `description`.",
            ));
        }
        let catalog = self.catalog(site).await?;
        let (mut fields, mut names, mut unknown) = (Map::new(), Vec::new(), Vec::new());
        for (name, value) in &wanted {
            match catalog.get(&name.trim().to_lowercase()) {
                Some(field) => {
                    fields.insert(field_id(field), shape(field, value));
                    names.push(text_or(&field["name"], &field_id(field)));
                }
                None => unknown.push(name.as_str()),
            }
        }
        if !unknown.is_empty() {
            return Ok(ToolResult::error(format!(
                "No Jira field matches: {}. Call jira_get_issue on {key} to see the exact display names of the \
                 fields set on that issue, then use those.",
                unknown.join(", ")
            )));
        }
        let path = format!("{API}/issue/{}", encode(&key));
        let sent = site
            .put(&*self.0, &path, &json!({ "fields": fields }))
            .await;
        if let Err(error) = sent {
            static NOT_ON_SCREEN: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new("(?i)not on the appropriate screen|cannot be set").unwrap()
            });
            // Es la falla más común, y el mensaje de Jira no dice qué hacer.
            if NOT_ON_SCREEN.is_match(&error.to_string()) {
                bail!(
                    "{error} — in Jira, a field is only writable if it's on that issue type's Edit screen \
                     (Project settings → Screens). Ask a Jira admin to add it, or set a field that already \
                     appears there."
                );
            }
            return Err(error);
        }
        Ok(ToolResult::text(format!(
            "Updated {key} ({}): {}",
            names.join(", "),
            browse(site, &key)
        )))
    }

    async fn comment(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let (key, body) = (arg(args, "issueKey"), raw_arg(args, "body"));
        if key.is_empty() || body.trim().is_empty() {
            return Ok(ToolResult::error("Error: issueKey and body are required."));
        }
        let path = format!("{API}/issue/{}/comment", encode(&key));
        site.post(&*self.0, &path, &json!({ "body": to_adf(&body) }))
            .await?;
        Ok(ToolResult::text(format!(
            "Comment added to {key}: {}",
            browse(site, &key)
        )))
    }

    async fn transition(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let (key, wanted) = (arg(args, "issueKey"), arg(args, "transition"));
        if key.is_empty() || wanted.is_empty() {
            return Ok(ToolResult::error(
                "Error: issueKey and transition are required.",
            ));
        }
        let path = format!("{API}/issue/{}/transitions", encode(&key));
        let data = site.get(&*self.0, &path).await?;
        let transitions = list(&data["transitions"]);
        // Vale el nombre del paso o el del estado al que lleva.
        let is = |name: &Value| text(name).to_lowercase() == wanted.to_lowercase();
        let found = transitions
            .iter()
            .find(|t| is(&t["name"]) || is(&t["to"]["name"]));
        let Some(found) = found else {
            let names = transitions.iter().map(|t| text(&t["name"]));
            let names: Vec<_> = names.filter(|n| !n.is_empty()).collect();
            let names = if names.is_empty() {
                "(none available)".into()
            } else {
                names.join(", ")
            };
            return Ok(ToolResult::error(format!(
                "No transition \"{wanted}\" for {key}. Available: {names}"
            )));
        };
        site.post(
            &*self.0,
            &path,
            &json!({ "transition": { "id": found["id"] } }),
        )
        .await?;
        Ok(ToolResult::text(format!(
            "{key} transitioned via \"{}\".",
            text(&found["name"])
        )))
    }
}

pub fn browse(site: &Site, key: &str) -> String {
    format!("{}/browse/{key}", site.base_url)
}

fn field_id(field: &Value) -> String {
    text(&field["id"])
}

/// El valor de un campo en pocas palabras. Vacío si no tiene nada.
fn show(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items = items.iter().map(show).filter(|v| !v.is_empty());
            items.collect::<Vec<_>>().join(", ")
        }
        Value::Object(_) => {
            // Una opción, un sprint o una versión, una persona.
            let names = ["value", "name", "displayName", "emailAddress"];
            if let Some(name) = names.iter().find_map(|name| value[name].as_str()) {
                return name.to_owned();
            }
            if value["type"] == "doc" || truthy(&value["content"]) {
                let document = adf_to_text(value);
                if !document.trim().is_empty() {
                    return document.trim().to_owned();
                }
            }
            clip(&stringify(value), 200)
        }
        other => text(other),
    }
}

/// Un valor como lo diría una persona, en la forma que Jira espera para ese campo. Lo que ya viene armado pasa
/// igual.
fn shape(field: &Value, value: &Value) -> Value {
    let schema = &field["schema"];
    let (kind, items) = (text(&schema["type"]), text(&schema["items"]));
    match value {
        Value::Null | Value::Object(_) => value.clone(),
        Value::Array(values) if kind == "array" => {
            let one = |v: &Value| match v {
                Value::Null | Value::Object(_) | Value::Array(_) => v.clone(),
                plain => shape_one(&items, plain),
            };
            values.iter().map(one).collect()
        }
        Value::Array(_) => value.clone(),
        plain if kind == "array" => json!([shape_one(&items, plain)]),
        // El texto con formato viaja como documento.
        plain if field["id"] == "description" || text(&schema["custom"]).ends_with(":textarea") => {
            to_adf(&text(plain))
        }
        plain => shape_one(&kind, plain),
    }
}

fn shape_one(kind: &str, value: &Value) -> Value {
    match kind {
        "number" => match number(Some(value)) {
            n if n.is_finite() => json_number(n),
            // Que lo rechace Jira, con su propio mensaje.
            _ => value.clone(),
        },
        "option" | "option-with-child" => json!({ "value": text(value) }),
        // Solo acepta el identificador de la cuenta: con un nombre no elegiría a nadie, y sin avisar.
        "user" => json!({ "accountId": text(value) }),
        "priority" | "resolution" | "issuetype" | "component" | "version" | "group" => {
            json!({ "name": text(value) })
        }
        "project" => json!({ "key": text(value) }),
        _ => text(value).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/jira.json");
        replay::check(recorded, |host| Box::new(Jira(host))).await;
    }
}
