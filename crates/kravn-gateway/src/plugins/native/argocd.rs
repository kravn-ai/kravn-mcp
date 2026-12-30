//! Argo CD: aplicaciones, sincronización e historia, por su API. Espejo de `plugins/argocd.ts`.

use crate::outbound::Tls;
use crate::plugins::api::{form, segment, Host, Request};
use crate::plugins::js::{arg, clip, encode, first, flag, list, object, pretty, shown};
use crate::plugins::js::{stringify, text, text_or, truthy, whole};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};

const APPS: &str = "/api/v1/applications";

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("argocd.json")));

pub struct ArgoCd(pub Arc<dyn Host>);

struct Site {
    url: String,
    token: String,
    ca: Option<String>,
}

#[async_trait]
impl Server for ArgoCd {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Site {
    fn read(config: &Config) -> Result<Self> {
        let get = |name| arg(config, name);
        let url = get("serverUrl").trim_end_matches('/').to_owned();
        let token = get("token");
        if url.is_empty() || token.is_empty() {
            bail!(
                "Argo CD is not configured: set the server URL (https://argocd.example.com) and an API token."
            );
        }
        if !url.starts_with("https://") {
            bail!("Argo CD server URL must be https.");
        }
        let ca = Some(get("caCert")).filter(|ca| !ca.is_empty());
        Ok(Self { url, token, ca })
    }
}

impl ArgoCd {
    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let site = Site::read(config)?;
        match tool {
            "argocd_list_apps" => self.apps(&site, args).await,
            "argocd_get_app" => self.app(&site, args).await,
            "argocd_clone_app" => self.clone_app(&site, args).await,
            "argocd_create_app" => self.create(&site, args).await,
            "argocd_update_app" => self.update(&site, args).await,
            "argocd_sync_app" => self.sync(&site, args).await,
            "argocd_delete_app" => self.delete(&site, args).await,
            "argocd_get_manifests" => self.manifests(&site, args).await,
            "argocd_app_history" => self.history(&site, args).await,
            "argocd_rollback_app" => self.rollback(&site, args).await,
            "argocd_list_projects" => self.projects(&site).await,
            "argocd_list_clusters" => self.clusters(&site).await,
            "argocd_create_appset" => self.create_set(&site, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn get(&self, site: &Site, path: &str) -> Result<Value> {
        self.send(site, "GET", path, None).await
    }

    async fn post(&self, site: &Site, path: &str, body: &Value) -> Result<Value> {
        self.send(site, "POST", path, Some(body)).await
    }

    async fn send(
        &self,
        site: &Site,
        method: &'static str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let mut request = Request::new(method, format!("{}{path}", site.url))
            .header("authorization", format!("Bearer {}", site.token))
            .header("accept", "application/json")
            .timeout(30);
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(stringify(body));
        }
        request.tls = Tls {
            ca: site.ca.clone(),
            ..Tls::default()
        };
        let reply = self.0.send(request).await?;
        let data = reply.json_or_message();
        if matches!(reply.status, 401 | 403) {
            bail!(
                "Argo CD rejected the request ({}). Check the API token and its RBAC. ({})",
                reply.status,
                clip(&text(&data["message"]), 200)
            );
        }
        if !reply.ok() {
            let why = first([&data["error"], &data["message"]]);
            if why.is_empty() {
                bail!("Argo CD HTTP {}", reply.status);
            }
            bail!("{}", clip(&why, 600));
        }
        Ok(data)
    }

    async fn apps(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let mut query = Vec::new();
        for (name, asked) in [("projects", "project"), ("selector", "selector")] {
            if let Some(value) = args.get(asked).filter(|v| truthy(v)) {
                query.push((name, text(value)));
            }
        }
        let path = format!("{APPS}?{}", form(&query));
        let data = self.get(site, &path).await?;
        let items = list(&data["items"]);
        if items.is_empty() {
            return Ok(ToolResult::text("No applications found."));
        }
        let lines: Vec<_> = items.iter().map(app_line).collect();
        Ok(ToolResult::text(format!(
            "{} application(s):\n\n{}",
            items.len(),
            lines.join("\n")
        )))
    }

    async fn app(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let Some(name) = name(args) else {
            return Ok(ToolResult::error("Error: name is required."));
        };
        let mut path = format!("{APPS}/{}", segment(&name)?);
        if let Some(namespace) = args.get("appNamespace").filter(|v| truthy(v)) {
            path += &format!("?appNamespace={}", encode(&text(namespace)));
        }
        let app = self.get(site, &path).await?;
        let (meta, status) = (&app["metadata"], &app["status"]);
        let meta = object(["name", "namespace", "labels"].map(|name| (name, meta.get(name))));
        let status = object([
            ("sync", status["sync"].get("status")),
            ("health", status["health"].get("status")),
            ("revision", status["sync"].get("revision")),
        ]);
        let view = object([
            ("metadata", Some(&meta)),
            ("spec", app.get("spec")),
            ("status", Some(&status)),
        ]);
        Ok(ToolResult::text(format!(
            "# {name}\n{}\n\n```json\n{}\n```",
            source_line(&app),
            clip(&pretty(&view), 20_000)
        )))
    }

    async fn clone_app(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let source = arg(args, "source");
        let targets = args.get("targets").map_or(&[][..], list);
        if source.is_empty() || targets.is_empty() {
            return Ok(ToolResult::error(
                "Error: source and a non-empty targets[] are required.",
            ));
        }
        let path = format!("{APPS}/{}", segment(&source)?);
        let found = self.get(site, &path).await?;
        let path = format!("{APPS}?upsert={}", flag(args, "upsert"));
        let (mut created, mut failed) = (Vec::new(), Vec::new());
        for target in targets {
            if !truthy(&target["name"]) {
                failed.push("(missing name)".to_owned());
                continue;
            }
            let name = text(&target["name"]);
            match self.post(site, &path, &clone_of(&found, target)).await {
                Ok(_) => created.push(name),
                Err(e) => failed.push(format!("{name} ({e})")),
            }
        }
        let mut lines = vec![format!(
            "Cloned \"{source}\" → {}/{} created.",
            created.len(),
            targets.len()
        )];
        if !created.is_empty() {
            lines.push(format!("Created: {}", created.join(", ")));
        }
        if !failed.is_empty() {
            lines.push(format!("Failed: {}", failed.join("; ")));
        }
        let lines = lines.join("\n");
        Ok(if created.is_empty() {
            ToolResult::error(lines)
        } else {
            ToolResult::text(lines)
        })
    }

    async fn create(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let app = manifest(args, "application")?;
        if !truthy(&app["metadata"]["name"]) {
            return Ok(ToolResult::error(
                "Error: application.metadata.name is required.",
            ));
        }
        let path = format!("{APPS}?upsert={}", flag(args, "upsert"));
        let made = self.post(site, &path, &app).await?;
        let name = shown(made["metadata"].get("name"));
        Ok(ToolResult::text(format!("Created application {name}.")))
    }

    async fn update(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let app = manifest(args, "application")?;
        let name = text(&app["metadata"]["name"]).trim().to_owned();
        if name.is_empty() {
            return Ok(ToolResult::error(
                "Error: application.metadata.name is required.",
            ));
        }
        let path = format!("{APPS}/{}", segment(&name)?);
        self.send(site, "PUT", &path, Some(&app)).await?;
        Ok(ToolResult::text(format!("Updated application {name}.")))
    }

    async fn sync(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let Some(name) = name(args) else {
            return Ok(ToolResult::error("Error: name is required."));
        };
        let dry = flag(args, "dryRun");
        let body = json!({ "prune": flag(args, "prune"), "dryRun": dry });
        let path = format!("{APPS}/{}/sync", segment(&name)?);
        let made = self.post(site, &path, &body).await?;
        let status = &made["status"];
        Ok(ToolResult::text(format!(
            "Sync requested for {name} — sync {} / health {}{}.",
            text_or(&status["sync"]["status"], "?"),
            text_or(&status["health"]["status"], "?"),
            if dry { " (dry run)" } else { "" }
        )))
    }

    async fn delete(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let Some(name) = name(args) else {
            return Ok(ToolResult::error("Error: name is required."));
        };
        let cascade = !args.contains_key("cascade") || flag(args, "cascade");
        let path = format!("{APPS}/{}?cascade={cascade}", segment(&name)?);
        self.send(site, "DELETE", &path, None).await?;
        let also = if cascade { " (and its resources)" } else { "" };
        Ok(ToolResult::text(format!(
            "Deleted application {name}{also}."
        )))
    }

    async fn manifests(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let Some(name) = name(args) else {
            return Ok(ToolResult::error("Error: name is required."));
        };
        let mut path = format!("{APPS}/{}/manifests", segment(&name)?);
        if let Some(revision) = args.get("revision").filter(|v| truthy(v)) {
            path += &format!("?revision={}", encode(&text(revision)));
        }
        let data = self.get(site, &path).await?;
        let manifests: Vec<_> = list(&data["manifests"]).iter().map(text).collect();
        if manifests.is_empty() {
            return Ok(ToolResult::text(format!(
                "No manifests rendered for {name}."
            )));
        }
        Ok(ToolResult::text(format!(
            "```yaml\n{}\n```",
            clip(&manifests.join("\n---\n"), 20_000)
        )))
    }

    async fn history(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let Some(name) = name(args) else {
            return Ok(ToolResult::error("Error: name is required."));
        };
        let app = self
            .get(site, &format!("{APPS}/{}", segment(&name)?))
            .await?;
        let lines: Vec<_> = list(&app["status"]["history"])
            .iter()
            .rev()
            .map(|h| {
                let revision: String = text(&h["revision"]).chars().take(12).collect();
                let (id, when) = (shown(h.get("id")), text(&h["deployedAt"]));
                format!("• id {id}  rev {revision}  {when}")
            })
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text(format!(
                "No deployment history for {name}."
            )));
        }
        Ok(ToolResult::text(format!(
            "History for {name} (newest first):\n\n{}",
            lines.join("\n")
        )))
    }

    async fn rollback(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let (Some(name), Some(id)) = (name(args), whole(args, "id")) else {
            return Ok(ToolResult::error(
                "Error: name and a numeric history id are required.",
            ));
        };
        let path = format!("{APPS}/{}/rollback", segment(&name)?);
        self.post(site, &path, &json!({ "id": id })).await?;
        Ok(ToolResult::text(format!(
            "Rolled {name} back to history id {id}."
        )))
    }

    async fn projects(&self, site: &Site) -> Result<ToolResult> {
        let data = self.get(site, "/api/v1/projects").await?;
        let lines: Vec<_> = list(&data["items"])
            .iter()
            .map(|p| {
                let name = shown(p["metadata"].get("name"));
                match text(&p["spec"]["description"]) {
                    about if about.is_empty() => format!("• {name}"),
                    about => format!("• {name} — {about}"),
                }
            })
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text("No projects found."));
        }
        Ok(ToolResult::text(format!(
            "Projects:\n\n{}",
            lines.join("\n")
        )))
    }

    async fn clusters(&self, site: &Site) -> Result<ToolResult> {
        let data = self.get(site, "/api/v1/clusters").await?;
        let lines: Vec<_> = list(&data["items"])
            .iter()
            .map(|c| {
                let name = first([&c["name"], &json!("(in-cluster)")]);
                format!("• {name} — {}", shown(c.get("server")))
            })
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text("No clusters found."));
        }
        Ok(ToolResult::text(format!(
            "Clusters:\n\n{}",
            lines.join("\n")
        )))
    }

    async fn create_set(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let set = manifest(args, "applicationSet")?;
        if !truthy(&set["metadata"]["name"]) {
            return Ok(ToolResult::error(
                "Error: applicationSet.metadata.name is required.",
            ));
        }
        let made = self.post(site, "/api/v1/applicationsets", &set).await?;
        let name = shown(made["metadata"].get("name"));
        Ok(ToolResult::text(format!("Created ApplicationSet {name}.")))
    }
}

fn name(args: &Args) -> Option<String> {
    Some(arg(args, "name")).filter(|name| !name.is_empty())
}

/// Un objeto, que puede venir como JSON escrito en un texto.
fn manifest(args: &Args, name: &str) -> Result<Value> {
    match args.get(name) {
        Some(Value::String(text)) => {
            serde_json::from_str(text).map_err(|_| anyhow!("{name} must be a JSON object."))
        }
        given => Ok(given.cloned().unwrap_or_default()),
    }
}

/// Una aplicación nueva a partir de otra: su `spec`, con los cambios pedidos, y sin su estado.
fn clone_of(found: &Value, target: &Value) -> Value {
    let given = |name: &str| target.get(name).filter(|v| truthy(v)).map(text);
    let object_or_new = |value: &Value| match value {
        Value::Object(_) => value.clone(),
        _ => json!({}),
    };
    let mut spec = object_or_new(&found["spec"]);
    if let Some(project) = given("project") {
        spec["project"] = project.into();
    }
    let mut destination = object_or_new(&spec["destination"]);
    if let Some(namespace) = given("destinationNamespace") {
        destination["namespace"] = namespace.into();
    }
    // El cluster se da por dirección o por nombre, nunca por los dos.
    for (asked, field, other) in [
        ("destinationServer", "server", "name"),
        ("destinationName", "name", "server"),
    ] {
        if let Some(value) = given(asked) {
            destination[field] = value.into();
            destination.as_object_mut().map(|d| d.shift_remove(other));
        }
    }
    spec["destination"] = destination;
    let sources: Vec<&mut Value> = if truthy(&spec["source"]) {
        vec![&mut spec["source"]]
    } else {
        let many = spec.get_mut("sources").and_then(Value::as_array_mut);
        many.into_iter().flatten().collect()
    };
    for source in sources.into_iter().filter(|source| source.is_object()) {
        for field in ["targetRevision", "path"] {
            if let Some(value) = given(field) {
                source[field] = value.into();
            }
        }
    }
    let name = json!(text(&target["name"]));
    let meta = object([
        ("name", Some(&name)),
        ("labels", found["metadata"].get("labels")),
    ]);
    json!({ "metadata": meta, "spec": spec })
}

fn source_line(app: &Value) -> String {
    let spec = &app["spec"];
    let source = if spec["source"].is_null() {
        &spec["sources"][0]
    } else {
        &spec["source"]
    };
    let mut line = format!(
        "{} @ {}",
        text_or(&source["repoURL"], "?"),
        text_or(&source["targetRevision"], "HEAD")
    );
    if truthy(&source["path"]) {
        line += &format!(" ({})", text(&source["path"]));
    }
    if truthy(&source["chart"]) {
        line += &format!(" chart {}", text(&source["chart"]));
    }
    line
}

fn app_line(app: &Value) -> String {
    let (status, to) = (&app["status"], &app["spec"]["destination"]);
    let or = |value: &Value| text_or(value, "?");
    format!(
        "• {}  [sync {} / health {}]  proj {}  → {}@{}",
        shown(app["metadata"].get("name")),
        or(&status["sync"]["status"]),
        or(&status["health"]["status"]),
        or(&app["spec"]["project"]),
        or(&to["namespace"]),
        first([&to["name"], &to["server"], &json!("?")])
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay::{self, ask, Canned};

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/argocd.json");
        replay::check(recorded, |host| Box::new(ArgoCd(host))).await;
    }

    fn config() -> Value {
        json!({ "serverUrl": "https://argo", "token": "x" })
    }

    #[tokio::test]
    async fn a_name_cannot_leave_its_place_in_the_api() {
        let host = Canned::new(|_| (200, "{}".into()));
        let plugin = ArgoCd(host.clone());
        for (tool, args) in [
            ("argocd_get_app", json!({ "name": ".." })),
            ("argocd_delete_app", json!({ "name": "." })),
            ("argocd_sync_app", json!({ "name": ".." })),
            ("argocd_get_manifests", json!({ "name": ".." })),
            ("argocd_app_history", json!({ "name": ".." })),
            ("argocd_rollback_app", json!({ "name": "..", "id": 1 })),
            (
                "argocd_clone_app",
                json!({ "source": "..", "targets": [{ "name": "a" }] }),
            ),
            (
                "argocd_update_app",
                json!({ "application": { "metadata": { "name": ".." } } }),
            ),
        ] {
            let said = ask(&plugin, tool, args, &config()).await;
            assert!(said.starts_with("Invalid name"), "{tool}: {said}");
        }
        assert!(host.urls().is_empty());
    }

    // Para JavaScript el texto "false" es verdadero: el TS borraría también los recursos.
    #[tokio::test]
    async fn a_false_written_as_text_is_false() {
        let host = Canned::new(|_| (200, "{}".into()));
        let plugin = ArgoCd(host.clone());
        let args = json!({ "name": "web", "cascade": "false" });
        ask(&plugin, "argocd_delete_app", args, &config()).await;
        assert_eq!(
            host.urls(),
            ["https://argo/api/v1/applications/web?cascade=false"]
        );
    }
}
