//! Confluence Cloud. Espejo de `plugins/confluence.ts`.

use super::atlassian::{escape_html, storage_to_text, Site};
use crate::plugins::api::Host;
use crate::plugins::js::{arg, clip, encode, first, limit, list, raw_arg, text, text_or};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::Result;
use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};

const API: &str = "/wiki/rest/api";

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("confluence.json")));

pub struct Confluence(pub Arc<dyn Host>);

#[async_trait]
impl Server for Confluence {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        // Una falla es una respuesta para el modelo, no un error del gateway.
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Confluence {
    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let site = Site::read(config, "Confluence")?;
        match tool {
            "confluence_search" => self.search(&site, args).await,
            "confluence_get_page" => self.page(&site, args).await,
            "confluence_list_spaces" => self.spaces(&site, args).await,
            "confluence_create_page" => self.create(&site, args).await,
            "confluence_add_comment" => self.comment(&site, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn search(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let cql = arg(args, "cql");
        if cql.is_empty() {
            return Ok(ToolResult::error("Error: cql is required."));
        }
        let limit = limit(args, "limit", 25.0, 1.0, 50.0);
        let path = format!("{API}/search?cql={}&limit={limit}", encode(&cql));
        let data = site.get(&*self.0, &path).await?;
        let results = list(&data["results"]);
        let shown = clip(&cql, 200);
        if results.is_empty() {
            return Ok(ToolResult::text(format!(
                "No Confluence content matched: {shown}"
            )));
        }
        let lines: Vec<_> = results
            .iter()
            .map(|r| {
                let c = &r["content"];
                let or = |found: String, other: &str| {
                    if found.is_empty() {
                        other.to_owned()
                    } else {
                        found
                    }
                };
                let kind = or(first([&c["type"], &r["entityType"]]), "—");
                let title = or(first([&c["title"], &r["title"]]), "(untitled)");
                let space = first([&c["space"]["key"], &r["resultGlobalContainer"]["title"]]);
                let space = if space.is_empty() {
                    space
                } else {
                    format!("  ({space})")
                };
                let id = text(&c["id"]);
                let url = page_url(site, &first([&r["url"], &c["_links"]["webui"]]), &id);
                format!("• [{kind}] {title}{space}  —  id={id}\n  {url}")
            })
            .collect();
        Ok(ToolResult::text(format!(
            "{} result(s) for `{shown}`:\n\n{}",
            results.len(),
            lines.join("\n")
        )))
    }

    async fn page(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let id = arg(args, "pageId");
        if id.is_empty() {
            return Ok(ToolResult::error("Error: pageId is required."));
        }
        let path = format!(
            "{API}/content/{}?expand=body.storage,space,version",
            encode(&id)
        );
        let c = site.get(&*self.0, &path).await?;
        let body = storage_to_text(&text(&c["body"]["storage"]["value"]));
        let space = text_or(&c["space"]["name"], &text_or(&c["space"]["key"], "—"));
        let lines = [
            format!("# {}", text(&c["title"])),
            page_url(site, &text(&c["_links"]["webui"]), &text(&c["id"])),
            String::new(),
            format!("Space:   {space}"),
            format!("Type:    {}", text_or(&c["type"], "—")),
            format!("Version: {}", text_or(&c["version"]["number"], "—")),
            String::new(),
            if body.is_empty() {
                "(empty page)".into()
            } else {
                body
            },
        ];
        Ok(ToolResult::text(lines.join("\n")))
    }

    async fn spaces(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let query = arg(args, "query").to_lowercase();
        let data = site.get(&*self.0, &format!("{API}/space?limit=50")).await?;
        let names = list(&data["results"])
            .iter()
            .map(|s| (text(&s["key"]), text(&s["name"])));
        let lines: Vec<_> = names
            .filter(|(key, name)| format!("{key} {name}").to_lowercase().contains(&query))
            .map(|(key, name)| format!("• {key}  —  {name}"))
            .collect();
        if lines.is_empty() {
            return Ok(ToolResult::text("No spaces found."));
        }
        Ok(ToolResult::text(format!("Spaces:\n\n{}", lines.join("\n"))))
    }

    async fn create(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let (space, title) = (arg(args, "spaceKey"), arg(args, "title"));
        let (body, parent) = (raw_arg(args, "body"), arg(args, "parentId"));
        if space.is_empty() || title.is_empty() || body.trim().is_empty() {
            return Ok(ToolResult::error(
                "Error: spaceKey, title and body are required.",
            ));
        }
        let mut page = json!({
            "type": "page", "title": title, "space": { "key": space }, "body": storage(&body),
        });
        if !parent.is_empty() {
            page["ancestors"] = json!([{ "id": parent }]);
        }
        let made = site
            .post(&*self.0, &format!("{API}/content"), &page)
            .await?;
        let url = page_url(site, &text(&made["_links"]["webui"]), &text(&made["id"]));
        let title = text_or(&made["title"], &title);
        Ok(ToolResult::text(format!("Created page \"{title}\": {url}")))
    }

    async fn comment(&self, site: &Site, args: &Args) -> Result<ToolResult> {
        let (id, body) = (arg(args, "pageId"), raw_arg(args, "body"));
        if id.is_empty() || body.trim().is_empty() {
            return Ok(ToolResult::error("Error: pageId and body are required."));
        }
        let comment = json!({
            "type": "comment", "container": { "id": id, "type": "page" }, "body": storage(&body),
        });
        site.post(&*self.0, &format!("{API}/content"), &comment)
            .await?;
        let url = page_url(site, "", &id);
        Ok(ToolResult::text(format!(
            "Comment added to page {id}: {url}"
        )))
    }
}

fn page_url(site: &Site, webui: &str, id: &str) -> String {
    let base = &site.base_url;
    if !webui.is_empty() {
        format!("{base}/wiki{webui}")
    } else if !id.is_empty() {
        format!("{base}/wiki/pages/viewpage.action?pageId={}", encode(id))
    } else {
        base.clone()
    }
}

/// Texto común como cuerpo de página: un párrafo por bloque separado con una línea en blanco.
fn storage(body: &str) -> Value {
    static BLANK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{2,}").unwrap());
    let blocks = BLANK
        .split(body)
        .map(|p| format!("<p>{}</p>", escape_html(p).replace('\n', "<br/>")));
    json!({ "storage": { "value": blocks.collect::<String>(), "representation": "storage" } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/confluence.json");
        replay::check(recorded, |host| Box::new(Confluence(host))).await;
    }
}
