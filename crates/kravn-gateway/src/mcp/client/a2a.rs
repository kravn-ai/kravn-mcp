//! Kravn como cliente de un agente A2A: cada habilidad del agente aparece como una herramienta. Espejo de
//! `mcp/a2a-client.ts`.
//!
//! Una llamada manda el mensaje y espera a que la tarea termine. Lo que un agente pide a mitad de camino
//! (más datos, o que alguien se autentique) no entra en una sola llamada, así que se devuelve como un aviso.

use super::{Remote, Upstream, MAX_MESSAGE};
use crate::outbound::{read, reason};
use crate::plugins::js::{list, truthy};
use crate::plugins::sdk::{Args, Call, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use reqwest::header::CONTENT_TYPE;
use reqwest::{Method, RequestBuilder, Url};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::time::Instant;

const POLL: Duration = Duration::from_secs(1);
const CARD_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Agent {
    remote: Remote,
    /// Adónde van los pedidos.
    url: String,
    timeout: Duration,
    next: AtomicU64,
    skills: Vec<Skill>,
}

struct Skill {
    id: String,
    /// Como la ve un cliente MCP.
    tool: Value,
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn tool_name(skill: &Value, taken: &[Skill]) -> String {
    let source = [string(skill, "id"), string(skill, "name"), "skill"];
    let source = source
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("skill");
    let mut base = String::new();
    for c in source.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            base.push(c);
        } else if !base.ends_with('_') {
            base.push('_');
        }
    }
    let base: String = base.trim_matches('_').chars().take(96).collect();
    let base = if base.is_empty() { "skill" } else { &base };
    let free = |name: &String| taken.iter().all(|s| s.tool["name"] != **name);
    let numbered = (2..).map(|n| format!("{base}_{n}"));
    let mut names = std::iter::once(base.to_owned()).chain(numbered);
    names.find(free).expect("siempre queda un número libre")
}

fn skills(card: &Value) -> Vec<Skill> {
    let mut out: Vec<Skill> = Vec::new();
    for skill in list(&card["skills"]) {
        let tool = tool_name(skill, &out);
        let name = string(skill, "name");
        let texts = [name, string(skill, "description")];
        let texts: Vec<_> = texts.into_iter().filter(|t| !t.is_empty()).collect();
        let description = match texts.is_empty() {
            true => tool.clone(),
            false => texts.join(" — "),
        };
        let examples = list(&skill["examples"]).iter().filter_map(Value::as_str);
        let examples: Vec<_> = examples.take(3).collect();
        let examples = match examples.is_empty() {
            true => String::new(),
            false => format!(" Examples: {}", examples.join(" · ")),
        };
        let help = format!("Task or prompt to delegate to the \"{name}\" skill.{examples}");
        out.push(Skill {
            id: string(skill, "id").into(),
            tool: json!({
                "name": tool,
                "description": description,
                "inputSchema": {
                    "type": "object",
                    "properties": { "message": { "type": "string", "description": help } },
                    "required": ["message"],
                },
            }),
        });
    }
    out
}

fn parts(parts: &Value) -> String {
    let text = |part: &Value| match string(part, "kind") {
        "text" => Some(string(part, "text").to_owned()),
        "data" => Some(part["data"].to_string()),
        "file" => {
            let file = &part["file"];
            let name = [string(file, "name"), string(file, "uri"), "attachment"];
            let name = name.into_iter().find(|n| !n.is_empty())?;
            Some(format!("[file: {name}]"))
        }
        _ => None,
    };
    let texts: Vec<_> = list(parts).iter().filter_map(text).collect();
    texts.join("\n").trim().to_owned()
}

fn finished(state: &str) -> bool {
    matches!(state, "completed" | "canceled" | "failed" | "rejected")
}

fn paused(state: &str) -> bool {
    matches!(state, "input-required" | "auth-required")
}

fn state(task: &Value) -> &str {
    task["status"]["state"].as_str().unwrap_or("unknown")
}

fn text(text: &str) -> ToolResult {
    ToolResult::text(if text.is_empty() {
        "(no content returned)"
    } else {
        text
    })
}

/// Lo que se le devuelve al cliente MCP de una tarea.
fn task_result(task: &Value) -> ToolResult {
    let artifacts = list(&task["artifacts"]).iter();
    let artifacts = artifacts.map(|a| parts(&a["parts"]));
    let status = parts(&task["status"]["message"]["parts"]);
    let texts: Vec<_> = artifacts
        .chain([status])
        .filter(|t| !t.is_empty())
        .collect();
    let body = texts.join("\n\n");
    let state = state(task);
    let id = string(task, "id");
    let note = match state {
        "completed" => return text(&body),
        "failed" | "rejected" | "canceled" if body.is_empty() => {
            return ToolResult::error(format!("The remote agent task {state}."))
        }
        "failed" | "rejected" | "canceled" => return ToolResult::error(body),
        "input-required" | "auth-required" => {
            let needs = match state {
                "auth-required" => "authentication",
                _ => "more input",
            };
            format!(
                "[The remote agent needs {needs} to continue. Multi-turn A2A delegation is not available \
                 through the tool bridge — task {id}.]"
            )
        }
        _ => format!(
            "[The remote agent task is still running ({state}) — task {id}. Try again shortly.]"
        ),
    };
    let gap = if body.is_empty() { "" } else { "\n\n" };
    text(&format!("{body}{gap}{note}"))
}

async fn fetch(call: RequestBuilder, url: &str, timeout: Duration) -> Result<Value> {
    let res = call.timeout(timeout).send().await;
    let res = res.map_err(|e| anyhow!("{}", reason(&e)))?;
    let status = res.status();
    let body = read(res, MAX_MESSAGE).await?;
    if !status.is_success() {
        let text: String = String::from_utf8_lossy(&body).chars().take(200).collect();
        bail!("HTTP {} from {url}: {text}", status.as_u16());
    }
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&body).map_err(|_| anyhow!("{url} did not answer with valid JSON"))
}

/// La ficha del agente. Lo cargado puede ser la dirección de la ficha o la del agente.
async fn card(remote: &Remote) -> Result<Value> {
    let base = remote.url.trim_end_matches('/');
    let places = if remote.url.ends_with(".json") {
        vec![remote.url.clone()]
    } else {
        vec![
            format!("{base}/.well-known/agent-card.json"),
            format!("{base}/.well-known/agent.json"),
            remote.url.clone(),
        ]
    };
    let mut last = anyhow!("no address to try");
    for url in places {
        match fetch(remote.request(Method::GET, &url)?, &url, CARD_TIMEOUT).await {
            Ok(card)
                if ["skills", "protocolVersion", "url"]
                    .iter()
                    .any(|k| card.get(k).is_some()) =>
            {
                return Ok(card)
            }
            Ok(_) => last = anyhow!("Response from {url} is not an A2A Agent Card"),
            Err(error) => last = error,
        }
    }
    bail!(
        "Could not fetch an A2A Agent Card from {}: {last}",
        remote.url
    )
}

fn same_origin(a: &str, b: &str) -> bool {
    matches!((Url::parse(a), Url::parse(b)), (Ok(a), Ok(b)) if a.origin() == b.origin())
}

pub(super) async fn connect(remote: Remote, timeout: Duration) -> Result<Agent> {
    let card = card(&remote).await?;
    // La ficha dice adónde mandar los pedidos, que llevan la credencial. Solo se le cree si es el mismo sitio.
    let own = string(&card, "url");
    let url = if same_origin(own, &remote.url) {
        own.to_owned()
    } else {
        if !own.is_empty() {
            tracing::warn!(
                agent = string(&card, "name"),
                "the A2A card points to another origin: using the registered URL"
            );
        }
        remote.url.clone()
    };
    Ok(Agent {
        remote,
        url,
        timeout,
        next: AtomicU64::new(1),
        skills: skills(&card),
    })
}

impl Agent {
    async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let call = self
            .remote
            .request(Method::POST, &self.url)?
            .header(CONTENT_TYPE, "application/json")
            .body(super::request(id, method, &params).to_string());
        let mut reply = fetch(call, &self.url, self.timeout).await?;
        let error = &reply["error"];
        if truthy(error) {
            let code = error["code"].as_i64().unwrap_or_default();
            bail!("A2A {method} error {code}: {}", string(error, "message"));
        }
        Ok(reply["result"].take())
    }
}

#[async_trait]
impl Upstream for Agent {
    async fn tools(&self) -> Result<Vec<Value>> {
        Ok(self.skills.iter().map(|s| s.tool.clone()).collect())
    }
    async fn resources(&self) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }
    async fn prompts(&self) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }

    async fn call(&self, tool: &str, args: &Args, _: &Call) -> Result<Value> {
        let started = Instant::now();
        let message = ["message", "text", "input", "prompt"]
            .iter()
            .find_map(|key| args.get(*key).filter(|v| !v.is_null()));
        let message = match message {
            Some(Value::String(text)) => text.clone(),
            _ => json!(args).to_string(),
        };
        let mut message = json!({
            "role": "user",
            "parts": [{ "kind": "text", "text": message }],
            "messageId": uuid::Uuid::new_v4().to_string(),
            "kind": "message",
        });
        if let Some(skill) = self.skills.iter().find(|s| s.tool["name"] == tool) {
            message["metadata"] = json!({ "kravn/skillId": skill.id });
        }
        let configuration =
            json!({ "blocking": true, "acceptedOutputModes": ["text/plain", "application/json"] });
        let params = json!({ "message": message, "configuration": configuration });
        let mut task = self.rpc("message/send", params).await?;
        let result = match string(&task, "kind") {
            "message" => text(&parts(&task["parts"])),
            "task" if !string(&task, "id").is_empty() => {
                // Queda margen para una consulta más antes de que venza el tiempo de la llamada.
                let margin = self
                    .timeout
                    .saturating_sub(POLL + Duration::from_millis(750));
                let deadline = started + margin.max(Duration::from_millis(1500));
                while !finished(state(&task)) && !paused(state(&task)) && Instant::now() < deadline
                {
                    tokio::time::sleep(POLL).await;
                    let next = self.rpc("tasks/get", json!({ "id": task["id"] })).await?;
                    if next["kind"] != "task" {
                        break;
                    }
                    task = next;
                }
                task_result(&task)
            }
            _ => match task.as_str() {
                Some(answer) => text(answer),
                None => text(&task.to_string()),
            },
        };
        Ok(serde_json::to_value(result)?)
    }

    async fn read(&self, _: &str) -> Result<Value> {
        bail!("A2A agents do not expose MCP resources")
    }
    async fn prompt(&self, _: &str, _: &Args) -> Result<Value> {
        bail!("A2A agents do not expose MCP prompts")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_skill_gets_its_own_safe_name() {
        let card = json!({ "skills": [
            { "id": "Buscar Vuelos!", "name": "Vuelos", "description": "Busca", "examples": ["a", "b", "c", "d"] },
            { "id": "buscar-vuelos", "name": "" },
            { "id": "buscar vuelos" },
            { "id": "***" },
        ]});
        let skills = skills(&card);
        let names: Vec<_> = skills.iter().map(|s| string(&s.tool, "name")).collect();
        assert_eq!(
            names,
            ["buscar_vuelos", "buscar-vuelos", "buscar_vuelos_2", "skill"]
        );
        assert_eq!(skills[0].tool["description"], "Vuelos — Busca");
        let help = &skills[0].tool["inputSchema"]["properties"]["message"]["description"];
        let expected = "Task or prompt to delegate to the \"Vuelos\" skill. Examples: a · b · c";
        assert_eq!(help, expected);
    }

    #[test]
    fn a_task_reads_as_a_tool_result() {
        let task = |state: &str| {
            json!({
                "kind": "task", "id": "t1",
                "status": { "state": state, "message": { "parts": [{ "kind": "text", "text": "listo" }] } },
                "artifacts": [{ "parts": [
                    { "kind": "text", "text": "uno" },
                    { "kind": "data", "data": { "a": 1 } },
                    { "kind": "file", "file": { "uri": "https://x/y" } },
                ]}],
            })
        };
        let read = |state: &str| {
            let result = task_result(&task(state));
            let text = result.content[0]["text"].as_str().unwrap().to_owned();
            (text, result.is_error.unwrap())
        };
        let body = "uno\n{\"a\":1}\n[file: https://x/y]\n\nlisto";
        assert_eq!(read("completed"), (body.into(), false));
        assert_eq!(read("failed"), (body.into(), true));
        assert!(read("input-required").0.contains("needs more input"));
        assert!(read("working")
            .0
            .ends_with("still running (working) — task t1. Try again shortly.]"));
        let empty = json!({ "kind": "task", "id": "t", "status": { "state": "canceled" } });
        assert_eq!(
            task_result(&empty),
            ToolResult::error("The remote agent task canceled.")
        );
    }
}
