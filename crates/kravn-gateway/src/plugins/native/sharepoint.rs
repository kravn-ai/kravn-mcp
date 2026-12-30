//! SharePoint y OneDrive, por Microsoft Graph. Espejo de `plugins/sharepoint.ts`.

use super::microsoft::{error_of, url, Application};
use super::oauth::Tokens;
use crate::plugins::api::{Host, Redirect, Request};
use crate::plugins::js::{arg, encode, first, limit, list, template, text, text_or, truthy};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use crate::text::extract::extract;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};

const MAX_FILE: usize = 25 * 1024 * 1024;

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("sharepoint.json")));

pub struct Sharepoint {
    host: Arc<dyn Host>,
    tokens: Tokens,
}

#[async_trait]
impl Server for Sharepoint {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Sharepoint {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            tokens: Tokens::default(),
        }
    }

    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let app = Application::read(config).context(
            "SharePoint is not configured. Set Tenant ID, Client ID and Client Secret in the plugin config \
             (an Entra app registration with Application permissions Sites.Read.All or Sites.Selected + Files.Read.All).",
        )?;
        match tool {
            "sharepoint_search" => self.search(&app, &arg(config, "region"), args).await,
            "sharepoint_list_sites" => self.sites(&app, args).await,
            "sharepoint_list_documents" => self.documents(&app, args).await,
            "sharepoint_read_document" => self.document(&app, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn request(
        &self,
        app: &Application,
        method: &'static str,
        path: &str,
    ) -> Result<Request> {
        let url = url(path)?;
        let token = app.token(&*self.host, &self.tokens, "").await?;
        let request = Request::new(method, url).timeout(30);
        Ok(request.header("authorization", format!("Bearer {token}")))
    }

    async fn graph(&self, app: &Application, path: &str, body: Option<&Value>) -> Result<Value> {
        let method = if body.is_some() { "POST" } else { "GET" };
        let mut request = self.request(app, method, path).await?;
        if let Some(body) = body {
            request = request.json(body);
        }
        let reply = self.host.send(request).await?;
        if reply.status == 404 {
            bail!("Not found (check the site/item id).");
        }
        let data = reply.json();
        if !reply.ok() {
            bail!("{}", error_of(&data, reply.status));
        }
        Ok(data)
    }

    async fn search(&self, app: &Application, region: &str, args: &Args) -> Result<ToolResult> {
        let query = arg(args, "query");
        if query.is_empty() {
            return Ok(ToolResult::error("Error: query is required."));
        }
        if region.is_empty() {
            return Ok(ToolResult::error(
                "Search needs a Region. The Microsoft Graph Search API requires a \"region\" for app-only requests — \
                 set the Region field in the plugin config to your M365 tenant's geo (e.g. NAM, EUR, BRA, APC, GBR, IND).",
            ));
        }
        let body = json!({ "requests": [{
            "entityTypes": ["driveItem"],
            "query": { "queryString": query },
            "from": 0,
            "size": limit(args, "size", 10.0, 1.0, 25.0) as u32,
            "region": region.to_uppercase(),
        }] });
        let data = self.graph(app, "/search/query", Some(&body)).await?;
        let hits = list(&data["value"][0]["hitsContainers"][0]["hits"]);
        if hits.is_empty() {
            return Ok(ToolResult::text(format!(
                "No SharePoint files matched \"{query}\"."
            )));
        }
        let rows = hits.iter().map(|hit| {
            let file = &hit["resource"];
            format!(
                "• {}  —  {}\n  driveId={} itemId={}",
                text_or(&file["name"], "(unnamed)"),
                text(&file["webUrl"]),
                text(&file["parentReference"]["driveId"]),
                text(&file["id"]),
            )
        });
        let rows = rows.collect::<Vec<_>>().join("\n");
        Ok(ToolResult::text(format!(
            "Top {} matches for \"{query}\":\n\n{rows}",
            hits.len()
        )))
    }

    async fn sites(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let path = match &*arg(args, "search") {
            "" => "/sites?$top=25".to_owned(),
            search => format!("/sites?search={}", encode(search)),
        };
        let data = self.graph(app, &path, None).await?;
        let sites = list(&data["value"]);
        if sites.is_empty() {
            return Ok(ToolResult::text("No sites found."));
        }
        let rows = sites.iter().map(|site| {
            let name = first([&site["displayName"], &site["name"]]);
            let name = if name.is_empty() { "(site)" } else { &name };
            let id = template(site.get("id"));
            format!("• {name}  —  {}\n  siteId={id}", text(&site["webUrl"]))
        });
        let rows = rows.collect::<Vec<_>>().join("\n");
        Ok(ToolResult::text(format!("Sites:\n\n{rows}")))
    }

    async fn documents(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let site = arg(args, "siteId");
        if site.is_empty() {
            return Ok(ToolResult::error("Error: siteId is required."));
        }
        let folder = path_of(args);
        let root = format!("/sites/{}/drive/root", encode(&site));
        let path = match &*folder {
            "" => format!("{root}/children"),
            folder => format!("{root}:/{}:/children", encode_path(folder)),
        };
        let data = self.graph(app, &path, None).await?;
        let items = list(&data["value"]);
        if items.is_empty() {
            return Ok(ToolResult::text("This folder is empty."));
        }
        let rows = items.iter().map(|item| {
            let kind = if truthy(&item["folder"]) {
                "DIR "
            } else {
                "FILE"
            };
            let size = match &item["size"] {
                Value::Null => String::new(),
                size => format!(" ({} bytes)", text(size)),
            };
            format!(
                "• [{kind}] {}{size}  —  {}\n  driveId={} itemId={}",
                template(item.get("name")),
                text(&item["webUrl"]),
                text(&item["parentReference"]["driveId"]),
                template(item.get("id")),
            )
        });
        let rows = rows.collect::<Vec<_>>().join("\n");
        let place = if folder.is_empty() {
            "document library root"
        } else {
            &folder
        };
        Ok(ToolResult::text(format!("Contents of {place}:\n\n{rows}")))
    }

    async fn document(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let get = |name| encode(&arg(args, name));
        let (drive, item, site) = (get("driveId"), get("itemId"), get("siteId"));
        let path = encode_path(&path_of(args));
        let (about, content) = if !drive.is_empty() && !item.is_empty() {
            let about = format!("/drives/{drive}/items/{item}");
            let content = format!("{about}/content");
            (about, content)
        } else if !site.is_empty() && !path.is_empty() {
            let about = format!("/sites/{site}/drive/root:/{path}");
            let content = format!("{about}:/content");
            (about, content)
        } else {
            return Ok(ToolResult::error(
                "Error: provide either {driveId,itemId} or {siteId,path}.",
            ));
        };

        let about = self.graph(app, &about, None).await?;
        let name = text_or(&about["name"], "file");
        let mime = text(&about["file"]["mimeType"]);
        let link = text(&about["webUrl"]);
        let size = text_or(&about["size"], "0");
        if about["size"].as_f64() > Some(MAX_FILE as f64) {
            return Ok(ToolResult::error(format!(
                "\"{name}\" is too large to read inline ({size} bytes). Open it at: {link}"
            )));
        }

        // Graph contesta con una redirección a donde está el archivo. La credencial no viaja hasta ahí.
        let mut request = self.request(app, "GET", &content).await?.timeout(120);
        request.redirect = Redirect::Follow;
        request.max_bytes = MAX_FILE;
        let reply = self.host.send(request).await?;
        if !reply.ok() {
            bail!("Could not download file: HTTP {}", reply.status);
        }
        let found = match extract(&name, &mime, reply.body).await {
            Ok(found) => found.text,
            Err(e) => {
                return Ok(ToolResult::error(format!(
                    "Could not read \"{name}\": {e}. Open it at: {link}"
                )))
            }
        };
        if found.trim().is_empty() {
            let mime = if mime.is_empty() {
                "unknown type"
            } else {
                &mime
            };
            return Ok(ToolResult::text(format!(
                "\"{name}\" ({mime}, {size} bytes) has no extractable text — it may be an image or a scanned PDF \
                 (no text layer). Open it at: {link}"
            )));
        }
        Ok(ToolResult::text(format!("# {name}\n{link}\n\n{found}")))
    }
}

fn path_of(args: &Args) -> String {
    arg(args, "path").trim_matches('/').to_owned()
}

fn encode_path(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/sharepoint.json");
        replay::check(recorded, |host| Box::new(Sharepoint::new(host))).await;
    }

    /// El TS no lo revisa: con `../../../users/x/messages` se leía el correo de otro.
    #[tokio::test]
    async fn a_path_cannot_leave_its_site() {
        let sharepoint = Sharepoint::new(Arc::new(replay::Replay::at(0)));
        let config = json!({ "tenantId": "t", "clientId": "c", "clientSecret": "s" });
        for (tool, args) in [
            (
                "sharepoint_list_documents",
                json!({ "siteId": "a", "path": "x/../../y" }),
            ),
            ("sharepoint_list_documents", json!({ "siteId": ".." })),
            (
                "sharepoint_read_document",
                json!({ "siteId": "a", "path": ".." }),
            ),
            (
                "sharepoint_read_document",
                json!({ "driveId": "a", "itemId": ".." }),
            ),
        ] {
            let (args, config) = (args.as_object().unwrap(), config.as_object().unwrap());
            let got = sharepoint.run(tool, args, config).await;
            assert_eq!(got.unwrap_err().to_string(), "Not a valid id or path.");
        }
    }
}
