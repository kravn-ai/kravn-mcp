//! Testmo: proyectos, casos y corridas de pruebas. Espejo de `plugins/testmo.ts`.

use super::atlassian::base_url_of;
use crate::plugins::api::{Host, Request};
use crate::plugins::js::{
    arg, clip, encode, first, given, json_number, list, number, pretty, text, text_or, truthy,
};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use std::sync::{Arc, LazyLock};

/// Más filas que estas no entran en una respuesta: un proyecto puede tener miles de casos.
const MAX_SHOWN: usize = 200;
/// Lo más que Testmo acepta en una escritura.
const MAX_BULK: usize = 100;
const STATUS_NOTE: &str = "Testmo statuses are configurable per instance, so results carry a numeric `status_id` \
                           rather than a fixed name — correlate the ids across a run before drawing conclusions \
                           about pass/fail counts.";

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("testmo.json")));

pub struct Testmo(pub Arc<dyn Host>);

#[async_trait]
impl Server for Testmo {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    /// Las que escriben solo aparecen si quien administra lo permitió.
    async fn tools(&self, config: &Config) -> Result<Vec<Value>> {
        let mut tools = DEFINITION.tools.clone();
        if writes_allowed(config) {
            tools.extend_from_slice(&DEFINITION.optional);
        }
        Ok(tools)
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

fn writes_allowed(config: &Config) -> bool {
    config.get("allowWrites") == Some(&Value::Bool(true))
}

/// Una lista: de dónde sale, cómo se llama y qué campos muestra de cada fila.
struct Listing {
    path: String,
    title: String,
    empty: String,
    fields: &'static [&'static str],
    filters: Vec<String>,
}

impl Testmo {
    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let (url, token) = (arg(config, "baseUrl"), arg(config, "apiToken"));
        if url.is_empty() || token.is_empty() {
            bail!(
                "Testmo is not configured. Set the Site URL (e.g. https://your-team.testmo.net) and an API token \
                 (Testmo → your profile → API tokens)."
            );
        }
        let site = Site {
            host: &*self.0,
            base_url: base_url_of(&url, "Testmo site, e.g. https://your-team.testmo.net")?,
            token,
        };
        // No alcanza con esconderlas: un cliente puede llamar a cualquier nombre.
        let writes = DEFINITION.optional.iter().any(|t| t["name"] == tool);
        if writes && !writes_allowed(config) {
            return Ok(ToolResult::error(format!(
                "{tool} is a write tool and writes are disabled for this Testmo instance. An admin can enable \
                 \"Allow writes\" in the plugin config."
            )));
        }
        // Las listas de un proyecto: su ruta, sus nombres y sus campos.
        let of_project = |path: &str, title: &str, empty: &str, fields| -> Result<Listing> {
            let id = id(args, "projectId")?;
            Ok(Listing {
                path: format!("/projects/{id}/{path}"),
                title: format!("{title} in project {id}"),
                empty: format!("No {empty} in project {id}"),
                fields,
                filters: Vec::new(),
            })
        };
        let listing = match tool {
            "testmo_list_projects" => Listing {
                path: "/projects".into(),
                title: "Projects".into(),
                empty: "No projects visible to this token".into(),
                fields: &["key", "is_completed", "created_at"],
                filters: Vec::new(),
            },
            "testmo_list_users" => Listing {
                path: "/users".into(),
                title: "Users".into(),
                empty: "No users visible to this token (this endpoint may need a site admin)"
                    .into(),
                fields: &["email", "is_active", "is_admin"],
                filters: Vec::new(),
            },
            "testmo_list_milestones" => of_project(
                "milestones",
                "Milestones",
                "milestones",
                &["is_completed", "started_at", "due_at"],
            )?,
            "testmo_list_runs" => of_project(
                "runs",
                "Test runs",
                "test runs",
                &["milestone_id", "is_completed", "created_at", "closed_at"],
            )?,
            "testmo_list_folders" => {
                of_project("folders", "Case folders", "folders", &["parent_id"])?
            }
            "testmo_list_automation_runs" => of_project(
                "automation/runs",
                "Automation runs",
                "automation runs",
                &["source_id", "milestone_id", "is_completed", "created_at"],
            )?,
            "testmo_list_automation_sources" => of_project(
                "automation/sources",
                "Automation sources",
                "automation sources",
                &["created_at"],
            )?,
            "testmo_list_sessions" => of_project(
                "sessions",
                "Exploratory sessions",
                "sessions",
                &["milestone_id", "is_completed", "created_at"],
            )?,
            "testmo_list_cases" => {
                let mut cases = of_project(
                    "cases",
                    "Test cases",
                    "test cases",
                    &[
                        "key",
                        "folder_id",
                        "state_id",
                        "status_id",
                        "template_id",
                        "has_automation",
                    ],
                )?;
                cases.empty += " matching that filter";
                cases.filters = filters(
                    args,
                    &[
                        ("folderId", "folder_id"),
                        ("templateId", "template_id"),
                        ("createdAfter", "created_after"),
                        ("createdBefore", "created_before"),
                    ],
                );
                cases
            }
            _ => return site.run(tool, args).await,
        };
        site.list(args, &listing).await
    }
}

struct Site<'a> {
    host: &'a dyn Host,
    base_url: String,
    token: String,
}

impl Site<'_> {
    async fn send(&self, method: &'static str, path: &str, body: Option<&Value>) -> Result<Value> {
        let request = Request::new(method, format!("{}/api/v1{path}", self.base_url))
            .header("authorization", format!("Bearer {}", self.token))
            .header("accept", "application/json");
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let reply = self.host.send(request).await?;
        let status = reply.status;
        match status {
            401 | 403 => bail!(
                "Testmo rejected the request ({status}). Check the API token, and note that some endpoints (users, \
                 groups, roles) need an admin account — the token's own permissions are the ceiling."
            ),
            404 => bail!("Not found (check the project / run / case id)."),
            _ => {}
        }
        let data = reply.json();
        if reply.ok() {
            return Ok(data);
        }
        // Un 422 trae qué está mal en cada campo: es lo que permite corregirlo.
        let line = |name: &str, value: &Value| {
            let value = match value {
                Value::Array(values) => values.iter().map(text).collect::<Vec<_>>().join(", "),
                other => text(other),
            };
            format!("{name}: {value}")
        };
        let fields: Vec<_> = match &data["errors"] {
            Value::Object(errors) => errors.iter().map(|(k, v)| line(k, v)).collect(),
            Value::Array(errors) => {
                let errors = errors.iter().enumerate();
                errors.map(|(i, v)| line(&i.to_string(), v)).collect()
            }
            _ => Vec::new(),
        };
        let found = [
            fields.join("; "),
            first([&data["error"]["message"], &data["message"]]),
        ];
        let found = found.into_iter().find(|m| !m.is_empty());
        let message = found.unwrap_or_else(|| format!("Testmo HTTP {status}"));
        Err(anyhow!(clip(&format!("HTTP {status} — {message}"), 500)))
    }

    async fn list(&self, args: &Args, listing: &Listing) -> Result<ToolResult> {
        let path = format!("{}{}", listing.path, page(args, &listing.filters));
        let data = self.send("GET", &path, None).await?;
        let rows = rows(&data);
        if rows.is_empty() {
            return Ok(ToolResult::text(format!("{}.", listing.empty)));
        }
        let shown = rows.iter().take(MAX_SHOWN).map(|row| {
            let name = given([&row["name"], &row["title"], &row["subject"]]);
            let name = clip(&text_or(name, "(unnamed)"), 80);
            let fields = listing.fields.iter().filter_map(|field| {
                let value = &row[field];
                let there = !value.is_null() && value != "";
                there.then(|| format!("{field}={}", clip(&text(value), 60)))
            });
            let fields = fields.collect::<Vec<_>>().join(" ");
            let fields = if fields.is_empty() {
                fields
            } else {
                format!("  [{fields}]")
            };
            format!("• {}  {name}{fields}", text_or(&row["id"], "?"))
        });
        Ok(ToolResult::text(format!(
            "{}{}:\n\n{}{}",
            listing.title,
            position(&data),
            shown.collect::<Vec<_>>().join("\n"),
            hidden(rows.len())
        )))
    }

    async fn run(&self, tool: &str, args: &Args) -> Result<ToolResult> {
        match tool {
            "testmo_get_project" => {
                let id = id(args, "projectId")?;
                self.detail(&format!("Project {id}"), &format!("/projects/{id}"))
                    .await
            }
            "testmo_get_run" => {
                let id = id(args, "runId")?;
                self.detail(&format!("Run {id}"), &format!("/runs/{id}"))
                    .await
            }
            "testmo_get_automation_run" => {
                let id = id(args, "runId")?;
                let path =
                    format!("/automation/runs/{id}?expands=automation_sources,configs,users");
                self.detail(&format!("Automation run {id}"), &path).await
            }
            "testmo_list_run_results" => self.results(args).await,
            "testmo_create_cases" => {
                let fields = [
                    ("folderId", "folder_id", Kind::Number),
                    ("templateId", "template_id", Kind::Number),
                    ("stateId", "state_id", Kind::Number),
                    ("estimate", "estimate", Kind::Number),
                    ("tags", "tags", Kind::Texts),
                    ("issues", "issues", Kind::Numbers),
                    ("automationLinks", "automation_links", Kind::Numbers),
                ];
                self.create(args, "case", "cases", &fields).await
            }
            "testmo_update_cases" => {
                let fields = [
                    ("name", "name", Kind::Text),
                    ("folderId", "folder_id", Kind::Number),
                    ("stateId", "state_id", Kind::Number),
                    ("statusId", "status_id", Kind::Number),
                    ("estimate", "estimate", Kind::Number),
                    ("tags", "tags", Kind::Texts),
                    ("issues", "issues", Kind::Numbers),
                    ("automationLinks", "automation_links", Kind::Numbers),
                ];
                self.update(args, "case", "cases", &fields).await
            }
            "testmo_delete_cases" => self.delete(args, "case", "cases").await,
            "testmo_create_folders" => {
                let fields = [
                    ("parentId", "parent_id", Kind::Number),
                    ("docs", "docs", Kind::Text),
                    ("displayOrder", "display_order", Kind::Number),
                ];
                self.create(args, "folder", "folders", &fields).await
            }
            "testmo_update_folders" => {
                let fields = [
                    ("name", "name", Kind::Text),
                    ("parentId", "parent_id", Kind::Number),
                    ("docs", "docs", Kind::Text),
                ];
                self.update(args, "folder", "folders", &fields).await
            }
            "testmo_delete_folders" => self.delete(args, "folder", "folders").await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    /// Un objeto entero: cada instancia de Testmo tiene sus propios campos.
    async fn detail(&self, title: &str, path: &str) -> Result<ToolResult> {
        let data = self.send("GET", path, None).await?;
        let empty = json!({});
        let found = match &data["result"] {
            Value::Array(rows) => rows.first().unwrap_or(&empty),
            found @ Value::Object(_) => found,
            _ => &data,
        };
        let found = clip(&pretty(found), 6000);
        Ok(ToolResult::text(format!("# {title}\n\n{found}")))
    }

    async fn results(&self, args: &Args) -> Result<ToolResult> {
        let id = id(args, "runId")?;
        let filters = filters(
            args,
            &[
                ("statusId", "status_id"),
                ("createdBy", "created_by"),
                ("createdAfter", "created_after"),
                ("createdBefore", "created_before"),
                ("expands", "expands"),
            ],
        );
        let path = format!("/runs/{id}/results{}", page(args, &filters));
        let data = self.send("GET", &path, None).await?;
        let rows = rows(&data);
        if rows.is_empty() {
            return Ok(ToolResult::text(format!(
                "No results in run {id} matching that filter."
            )));
        }
        let shown = rows.iter().take(MAX_SHOWN).map(|r| {
            let note = if truthy(&r["note"]) {
                format!("  “{}”", clip(&text(&r["note"]), 120))
            } else {
                String::new()
            };
            format!(
                "• result {}  test {}  status {}  {}  {}{note}",
                text_or(&r["id"], "?"),
                text_or(&r["test_id"], "?"),
                text_or(&r["status_id"], "?"),
                text_or(&r["elapsed"], "—"),
                text_or(&r["created_at"], "?")
            )
        });
        Ok(ToolResult::text(format!(
            "Results in run {id}{}:\n\n{}{}\n\n{STATUS_NOTE}",
            position(&data),
            shown.collect::<Vec<_>>().join("\n"),
            hidden(rows.len())
        )))
    }

    async fn create(
        &self,
        args: &Args,
        one: &str,
        many: &str,
        fields: &[Field],
    ) -> Result<ToolResult> {
        let project = id(args, "projectId")?;
        let asked = list(args.get(many).unwrap_or(&Value::Null));
        if asked.is_empty() {
            return Ok(ToolResult::error(format!(
                "Error: `{many}` must be a non-empty array."
            )));
        }
        if asked.len() > MAX_BULK {
            return Ok(ToolResult::error(format!(
                "Error: at most {MAX_BULK} {many} per call (got {}).",
                asked.len()
            )));
        }
        let mut new = Vec::new();
        for (i, item) in asked.iter().enumerate() {
            let name = text(&item["name"]).trim().to_owned();
            if name.is_empty() {
                bail!("{many}[{i}].name is required.");
            }
            let mut row = Map::from_iter([("name".into(), name.into())]);
            row.extend(pick(item, fields)?);
            new.push(Value::Object(row));
        }
        let path = format!("/projects/{project}/{many}");
        let data = self
            .send("POST", &path, Some(&json!({ (many): new })))
            .await?;
        let ids = rows(&data).iter().map(|row| text(&row["id"]));
        let ids: Vec<_> = ids.filter(|id| !id.is_empty()).collect();
        let ids = if ids.is_empty() {
            String::new()
        } else {
            format!(" New ids: {}.", ids.join(", "))
        };
        Ok(ToolResult::text(format!(
            "Created {} {one}(s) in project {project}.{ids}",
            new.len()
        )))
    }

    async fn update(
        &self,
        args: &Args,
        one: &str,
        many: &str,
        fields: &[Field],
    ) -> Result<ToolResult> {
        let project = id(args, "projectId")?;
        let ids = ids(args)?;
        let change = pick(&Value::Object(args.clone()), fields)?;
        if change.is_empty() {
            return Ok(ToolResult::error(
                "Error: pass at least one field to change.",
            ));
        }
        let changed: Vec<_> = change.keys().cloned().collect();
        let mut body = Map::from_iter([("ids".into(), json!(ids))]);
        body.extend(change);
        let path = format!("/projects/{project}/{many}");
        self.send("PATCH", &path, Some(&body.into())).await?;
        Ok(ToolResult::text(format!(
            "Updated {} {one}(s) in project {project} — set {} on ids {}.",
            ids.len(),
            changed.join(", "),
            joined(&ids)
        )))
    }

    async fn delete(&self, args: &Args, one: &str, many: &str) -> Result<ToolResult> {
        let project = id(args, "projectId")?;
        let ids = ids(args)?;
        let path = format!("/projects/{project}/{many}");
        self.send("DELETE", &path, Some(&json!({ "ids": ids })))
            .await?;
        Ok(ToolResult::text(format!(
            "Deleted {} {one}(s) from project {project}: {}.",
            ids.len(),
            joined(&ids)
        )))
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Number,
    Texts,
    Numbers,
}

/// El nombre de un argumento, el que usa Testmo y qué tiene adentro.
type Field = (&'static str, &'static str, Kind);

/// Solo lo que se pasó: así un cambio no borra un campo que nadie nombró.
fn pick(given: &Value, fields: &[Field]) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    for (name, field, kind) in fields {
        let value = &given[name];
        if value.is_null() || value == "" {
            continue;
        }
        let picked = match kind {
            Kind::Text => text(value).into(),
            Kind::Number => match number(Some(value)) {
                n if n.is_finite() => json_number(n),
                // Como `null`, sacaría de su carpeta a todos los casos.
                _ => bail!("{name} must be a number."),
            },
            Kind::Texts => parts(value).filter(|part| !part.is_empty()).collect(),
            Kind::Numbers => {
                let numbers = parts(value).map(|part| number(Some(&part.into())));
                numbers.filter(|n| n.is_finite()).map(json_number).collect()
            }
        };
        out.insert((*field).into(), picked);
    }
    Ok(out)
}

/// Los elementos de una lista, o de un texto separado con comas.
fn parts(value: &Value) -> impl Iterator<Item = String> {
    let parts: Vec<_> = match value {
        Value::Array(items) => items.iter().map(text).collect(),
        other => text(other).split(',').map(String::from).collect(),
    };
    parts.into_iter().map(|part| part.trim().to_owned())
}

fn ids(args: &Args) -> Result<Vec<u64>> {
    let given = parts(args.get("ids").unwrap_or(&Value::Null));
    let ids = given.map(|part| number(Some(&part.into())));
    let ids: Vec<_> = ids
        .filter(|n| *n >= 1.0 && n.fract() == 0.0)
        .map(|n| n as u64)
        .collect();
    if ids.is_empty() {
        bail!("ids is required — pass one or more numeric ids.");
    }
    if ids.len() > MAX_BULK {
        bail!(
            "ids: Testmo accepts at most {MAX_BULK} ids per request (got {}).",
            ids.len()
        );
    }
    Ok(ids)
}

fn joined(ids: &[u64]) -> String {
    let ids: Vec<_> = ids.iter().map(u64::to_string).collect();
    ids.join(", ")
}

fn id(args: &Args, name: &str) -> Result<String> {
    let id = arg(args, name);
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        bail!("{name} must be a numeric id.");
    }
    Ok(id)
}

/// La página pedida y los filtros, como los espera Testmo.
fn page(args: &Args, filters: &[String]) -> String {
    let get = |name: &str, default: f64, max: f64| match number(args.get(name)) {
        n if n.is_finite() && n >= 1.0 => n.floor().min(max),
        _ => default,
    };
    let page = format!(
        "?page={}&per_page={}",
        get("page", 1.0, 100_000.0),
        get("perPage", 50.0, 100.0)
    );
    let filters = filters.iter().map(|filter| format!("&{filter}"));
    page + &filters.collect::<String>()
}

fn filters(args: &Args, names: &[(&str, &str)]) -> Vec<String> {
    let given = names.iter().map(|(name, field)| (arg(args, name), field));
    given
        .filter(|(value, _)| !value.is_empty())
        .map(|(value, field)| format!("{field}={}", encode(&value)))
        .collect()
}

fn rows(data: &Value) -> &[Value] {
    match &data["result"] {
        Value::Array(rows) => rows,
        _ => list(data),
    }
}

/// En qué página está y cuántas filas hay, si Testmo lo dice.
fn position(data: &Value) -> String {
    let mut parts = Vec::new();
    if !data["page"].is_null() {
        let last = text(&data["last_page"]);
        let last = if last.is_empty() {
            last
        } else {
            format!("/{last}")
        };
        parts.push(format!("page {}{last}", text(&data["page"])));
    }
    if !data["total"].is_null() {
        parts.push(format!("{} total", text(&data["total"])));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("  ({})", parts.join(" · "))
    }
}

fn hidden(total: usize) -> String {
    if total > MAX_SHOWN {
        format!("\n\n(showing {MAX_SHOWN} of {total} on this page — narrow with filters or page through)")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::api::Reply;
    use crate::plugins::replay::{self, Fake};

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/testmo.json");
        replay::check(recorded, |host| Box::new(Testmo(host))).await;
    }

    #[tokio::test]
    async fn writing_tools_only_show_when_allowed() {
        let testmo = Testmo(Arc::new(Fake(|_| Reply::default())));
        for (config, count) in [
            (json!({}), 13),
            (json!({ "allowWrites": "true" }), 13),
            (json!({ "allowWrites": true }), 19),
        ] {
            let tools = testmo.tools(config.as_object().unwrap()).await.unwrap();
            assert_eq!(tools.len(), count, "{config}");
        }
    }

    // El TS mandaría la carpeta en `null`.
    #[test]
    fn a_folder_that_is_not_a_number_is_refused() {
        let fields = [("folderId", "folder_id", Kind::Number)];
        let error = pick(&json!({ "folderId": "QA" }), &fields).unwrap_err();
        assert_eq!(error.to_string(), "folderId must be a number.");
    }
}
