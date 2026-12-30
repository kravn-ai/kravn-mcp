//! Tempo: el plan de capacidad del equipo y las horas cargadas. Espejo de `plugins/tempo.ts`.

use crate::plugins::api::{Host, Request};
use crate::plugins::js::{
    arg, clip, encode, first, fixed, flag, given, list, number, round, text, text_or, truthy,
};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use futures_util::future::join_all;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::{Arc, LazyLock};

const API: &str = "https://api.tempo.io/4";
const LIMIT: usize = 1000;
/// La capacidad de un equipo hace un pedido por persona: hasta acá.
const MAX_MEMBERS: usize = 40;

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("tempo.json")));

pub struct Tempo(pub Arc<dyn Host>);

#[async_trait]
impl Server for Tempo {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Tempo {
    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let token = arg(config, "apiToken");
        if token.is_empty() {
            bail!(
                "Tempo is not configured. Add an API token — create one in Tempo → Settings → Data Access → API \
                 integration → New token, then paste it here."
            );
        }
        let account = Account {
            host: &*self.0,
            token,
        };
        match tool {
            "tempo_get_plans" => account.plans(args).await,
            "tempo_get_plan" => account.plan(args).await,
            "tempo_get_allocations" => account.allocations(args).await,
            "tempo_create_plan" => account.create(args).await,
            "tempo_update_plan" => account.update(args).await,
            "tempo_delete_plan" => account.delete(args).await,
            "tempo_get_user_capacity" => account.user_capacity(args).await,
            "tempo_get_team_capacity" => account.team_capacity(args).await,
            "tempo_list_teams" => account.teams(args).await,
            "tempo_get_team_members" => account.team_members(args).await,
            "tempo_list_accounts" => account.accounts(args).await,
            "tempo_get_worklogs" => account.worklogs(args).await,
            "tempo_list_workload_schemes" => account.workload_schemes().await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }
}

struct Account<'a> {
    host: &'a dyn Host,
    token: String,
}

impl Account<'_> {
    async fn send(&self, method: &'static str, path: &str, body: Option<&Value>) -> Result<Value> {
        let request = Request::new(method, format!("{API}{path}"))
            .header("authorization", format!("Bearer {}", self.token))
            .header("accept", "application/json");
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let reply = self.host.send(request).await?;
        match reply.status {
            401 | 403 => bail!(
                "Tempo rejected the token (401/403). Check the API integration token and its scopes (Tempo → \
                 Settings → Data Access)."
            ),
            404 => bail!("Not found (check the id / accountId / teamId)."),
            _ => {}
        }
        let data = reply.json();
        if reply.ok() {
            return Ok(data);
        }
        let messages = list(&data["errors"]).iter().map(|e| text(&e["message"]));
        let messages: Vec<_> = messages.filter(|m| !m.is_empty()).collect();
        let message = if messages.is_empty() {
            text_or(&data["message"], &format!("Tempo HTTP {}", reply.status))
        } else {
            messages.join("; ")
        };
        Err(anyhow!(clip(&message, 500)))
    }

    async fn get(&self, path: &str) -> Result<Value> {
        self.send("GET", path, None).await
    }

    async fn plans(&self, args: &Args) -> Result<ToolResult> {
        let (from, to) = range(args)?;
        let person = arg(args, "assigneeId");
        let data = if person.is_empty() {
            let query = json!({ "from": from, "to": to, "offset": 0, "limit": LIMIT });
            self.send("POST", "/plans/search", Some(&query)).await?
        } else {
            let person = encode(&person);
            let page = format!("from={from}&to={to}&offset=0&limit={LIMIT}");
            self.get(&format!("/plans/user/{person}?{page}")).await?
        };
        let plans = rows(&data);
        if plans.is_empty() {
            let who = named(" for ", &person);
            return Ok(ToolResult::text(format!(
                "No plans between {from} and {to}{who}."
            )));
        }
        Ok(ToolResult::text(format!(
            "{} plan(s) {from} → {to}:\n\n{}{}",
            plans.len(),
            lines(plans, plan_line),
            more(&data)
        )))
    }

    async fn plan(&self, args: &Args) -> Result<ToolResult> {
        let id = arg(args, "id");
        if id.is_empty() {
            return Ok(ToolResult::error("Error: id is required."));
        }
        let p = self.get(&format!("/plans/{}", encode(&id))).await?;
        let (item, who) = (&p["planItem"], &p["assignee"]);
        let mut out = vec![
            format!("# Plan {}", text_or(&p["id"], &id)),
            format!(
                "Work item: {} {}",
                text_or(&item["type"], "?"),
                text_or(&item["id"], "?")
            ),
            format!(
                "Assignee:  {} ({})",
                text_or(&who["id"], "—"),
                text_or(&who["type"], "—")
            ),
            format!(
                "Dates:     {} → {}",
                text_or(&p["startDate"], "?"),
                text_or(&p["endDate"], "?")
            ),
            format!("Per day:   {}", hours(per_day(&p))),
        ];
        if truthy(&p["includeNonWorkingDays"]) {
            out.push("Includes non-working days: yes".into());
        }
        if truthy(&p["description"]) {
            out.push(format!("\nDescription: {}", text(&p["description"])));
        }
        Ok(ToolResult::text(out.join("\n")))
    }

    async fn allocations(&self, args: &Args) -> Result<ToolResult> {
        let item = arg(args, "planItemId");
        let kind = arg(args, "planItemType").to_uppercase();
        let (from, to) = range(args)?;
        if item.is_empty() || !["ISSUE", "PROJECT"].contains(&kind.as_str()) {
            return Ok(ToolResult::error(
                "Error: planItemId and planItemType (ISSUE|PROJECT) are required.",
            ));
        }
        let query = json!({
            "from": from, "to": to, "offset": 0, "limit": LIMIT, "planItemIds": [item], "planItemTypes": [kind],
        });
        let data = self.send("POST", "/plans/search", Some(&query)).await?;
        let plans = rows(&data);
        if plans.is_empty() {
            return Ok(ToolResult::text(format!(
                "No one is allocated to {kind} {item} between {from} and {to}."
            )));
        }
        Ok(ToolResult::text(format!(
            "{} allocation(s) on {kind} {item} ({from} → {to}):\n\n{}{}",
            plans.len(),
            lines(plans, plan_line),
            more(&data)
        )))
    }

    async fn create(&self, args: &Args) -> Result<ToolResult> {
        let mut plan = Map::new();
        plan.insert("assigneeType".into(), "USER".into());
        change(&mut plan, args)?;
        for (field, name) in [
            ("assigneeId", "assigneeId"),
            ("planItemId", "planItemId"),
            ("planItemType", "planItemType"),
            ("startDate", "startDate"),
            ("endDate", "endDate"),
            ("plannedSecondsPerDay", "hoursPerDay"),
        ] {
            if plan.get(field).is_none_or(|v| v == "") {
                return Ok(ToolResult::error(format!("Error: {name} is required.")));
            }
        }
        let plan = Value::Object(plan);
        let made = self.send("POST", "/plans", Some(&plan)).await?;
        let id = text_or(&made["id"], "(unknown)");
        Ok(ToolResult::text(format!(
            "Created plan {id}: {}",
            summary(&plan)
        )))
    }

    async fn update(&self, args: &Args) -> Result<ToolResult> {
        let id = arg(args, "id");
        if id.is_empty() {
            return Ok(ToolResult::error("Error: id is required."));
        }
        // Tempo pide el plan entero: se parte del que está.
        let path = format!("/plans/{}", encode(&id));
        let now = self.get(&path).await?;
        let mut plan = Map::new();
        let mut keep = |name: &str, value: Value| {
            if !value.is_null() {
                plan.insert(name.into(), value);
            }
        };
        let (who, item) = (&now["assignee"], &now["planItem"]);
        keep("assigneeId", who["id"].clone());
        keep("assigneeType", text_or(&who["type"], "USER").into());
        if !item["id"].is_null() {
            keep("planItemId", text(&item["id"]).into());
        }
        keep("planItemType", item["type"].clone());
        keep("startDate", now["startDate"].clone());
        keep("endDate", now["endDate"].clone());
        keep("plannedSecondsPerDay", per_day(&now).clone());
        if truthy(&now["description"]) {
            keep("description", now["description"].clone());
        }
        keep(
            "includeNonWorkingDays",
            now["includeNonWorkingDays"].clone(),
        );
        change(&mut plan, args)?;
        let plan = Value::Object(plan);
        let made = self.send("PUT", &path, Some(&plan)).await?;
        let id = text_or(&made["id"], &id);
        Ok(ToolResult::text(format!(
            "Updated plan {id}: {}",
            summary(&plan)
        )))
    }

    async fn delete(&self, args: &Args) -> Result<ToolResult> {
        let id = arg(args, "id");
        if id.is_empty() {
            return Ok(ToolResult::error("Error: id is required."));
        }
        let path = format!("/plans/{}", encode(&id));
        self.send("DELETE", &path, None).await?;
        Ok(ToolResult::text(format!("Deleted plan {id}.")))
    }

    /// Los días de trabajo de una persona, con los segundos que le tocan en cada uno.
    async fn schedule(&self, person: &str, from: &str, to: &str) -> Result<Vec<Value>> {
        let person = encode(person);
        let path = format!("/user-schedule/{person}?from={from}&to={to}");
        Ok(rows(&self.get(&path).await?).to_vec())
    }

    async fn user_capacity(&self, args: &Args) -> Result<ToolResult> {
        let person = arg(args, "accountId");
        let (from, to) = range(args)?;
        if person.is_empty() {
            return Ok(ToolResult::error("Error: accountId is required."));
        }
        let days = self.schedule(&person, &from, &to).await?;
        let total = required(&days);
        let working = days.iter().filter(|d| seconds(&d["requiredSeconds"]) > 0.0);
        let working: Vec<_> = working
            .map(|d| {
                let kind = named("  (", &text(&d["type"]).to_lowercase());
                let kind = if kind.is_empty() { kind } else { kind + ")" };
                let date = text_or(&d["date"], "?");
                format!("  {date}: {}{kind}", hours(&d["requiredSeconds"]))
            })
            .collect();
        let shown = if working.is_empty() {
            "  (no working days in range)".into()
        } else {
            working.join("\n")
        };
        Ok(ToolResult::text(format!(
            "Capacity for {person}, {from} → {to}:\nRequired total: {} across {} working day(s).\n\n{shown}",
            hours(&total.into()),
            working.len()
        )))
    }

    async fn team(&self, id: &str) -> Result<(Vec<String>, String)> {
        let path = format!("/teams/{}/members", encode(id));
        let data = self.get(&path).await?;
        let members = rows(&data).iter().filter_map(|m| {
            let person = &m["member"];
            let id = given([
                &person["accountId"],
                &m["accountId"],
                &person["id"],
                &m["id"],
            ]);
            id.as_str().filter(|id| !id.is_empty()).map(String::from)
        });
        Ok((members.collect(), more(&data)))
    }

    async fn team_capacity(&self, args: &Args) -> Result<ToolResult> {
        let id = arg(args, "teamId");
        let (from, to) = range(args)?;
        if id.is_empty() {
            return Ok(ToolResult::error("Error: teamId is required."));
        }
        let (members, unseen) = self.team(&id).await?;
        if members.is_empty() {
            return Ok(nobody(&id));
        }
        let shown = &members[..members.len().min(MAX_MEMBERS)];
        // Si la agenda de una persona falla, se muestra el resto del equipo.
        let each = shown.iter().map(|person| async {
            let days = self.schedule(person, &from, &to).await;
            days.map_or(0.0, |days| required(&days))
        });
        let each = join_all(each).await;
        let total: f64 = each.iter().sum();
        let people = shown.iter().zip(&each);
        let people: Vec<_> = people
            .map(|(person, seconds)| format!("  {person}: {}", hours(&(*seconds).into())))
            .collect();
        let note = if members.len() > shown.len() {
            format!(
                "\n\n(showing the first {} of {} members)",
                shown.len(),
                members.len()
            )
        } else {
            unseen
        };
        Ok(ToolResult::text(format!(
            "Team {id} capacity, {from} → {to}:\nTeam required total: {} across {} member(s).\n\n{}{note}",
            hours(&total.into()),
            shown.len(),
            people.join("\n")
        )))
    }

    async fn teams(&self, args: &Args) -> Result<ToolResult> {
        let query = arg(args, "query").to_lowercase();
        let data = self.get("/teams").await?;
        let found = rows(&data).iter();
        let found: Vec<_> = found
            .filter(|t| text(&t["name"]).to_lowercase().contains(&query))
            .collect();
        if found.is_empty() {
            return Ok(ToolResult::text(format!("No teams found.{}", more(&data))));
        }
        let shown = lines(found, |t| {
            let name = text_or(&t["name"], "(unnamed)");
            format!("{}  —  {name}", text_or(&t["id"], "?"))
        });
        Ok(ToolResult::text(format!(
            "Teams:\n\n{shown}{}",
            more(&data)
        )))
    }

    async fn team_members(&self, args: &Args) -> Result<ToolResult> {
        let id = arg(args, "teamId");
        if id.is_empty() {
            return Ok(ToolResult::error("Error: teamId is required."));
        }
        let (members, unseen) = self.team(&id).await?;
        if members.is_empty() {
            return Ok(nobody(&id));
        }
        let shown: Vec<_> = members.iter().map(|m| format!("• {m}")).collect();
        Ok(ToolResult::text(format!(
            "Team {id} members ({}):\n\n{}{unseen}",
            members.len(),
            shown.join("\n")
        )))
    }

    async fn accounts(&self, args: &Args) -> Result<ToolResult> {
        let query = arg(args, "query").to_lowercase();
        let data = self.get("/accounts").await?;
        let matches = |a: &&Value| {
            let name = format!("{} {}", text(&a["key"]), text(&a["name"]));
            name.to_lowercase().contains(&query)
        };
        let found: Vec<_> = rows(&data).iter().filter(matches).collect();
        if found.is_empty() {
            return Ok(ToolResult::text(format!(
                "No accounts found.{}",
                more(&data)
            )));
        }
        let shown = lines(found, |a| {
            let key = text_or(given([&a["key"], &a["id"]]), "?");
            let status = named("  [", &text(&a["status"]));
            let status = if status.is_empty() {
                status
            } else {
                status + "]"
            };
            format!("{key}  —  {}{status}", text_or(&a["name"], "(unnamed)"))
        });
        Ok(ToolResult::text(format!(
            "Accounts:\n\n{shown}{}",
            more(&data)
        )))
    }

    async fn worklogs(&self, args: &Args) -> Result<ToolResult> {
        let (from, to) = range(args)?;
        let person = arg(args, "accountId");
        let of = if person.is_empty() {
            String::new()
        } else {
            format!("/user/{}", encode(&person))
        };
        let path = format!("/worklogs{of}?from={from}&to={to}&offset=0&limit={LIMIT}");
        let data = self.get(&path).await?;
        let logs = rows(&data);
        if logs.is_empty() {
            let who = named(" for ", &person);
            return Ok(ToolResult::text(format!(
                "No worklogs between {from} and {to}{who}."
            )));
        }
        let total: f64 = logs.iter().map(|w| seconds(&w["timeSpentSeconds"])).sum();
        let shown = lines(logs.iter().take(100), |w| {
            format!(
                "{}  {}  issue {}  by {}{}",
                text_or(&w["startDate"], "?"),
                hours(&w["timeSpentSeconds"]),
                text_or(&w["issue"]["id"], "—"),
                text_or(&w["author"]["accountId"], "—"),
                quoted(&w["description"], 60)
            )
        });
        let hidden = if logs.len() > 100 {
            format!("\n\n(showing 100 of {})", logs.len())
        } else {
            String::new()
        };
        Ok(ToolResult::text(format!(
            "{} worklog(s) {from} → {to} — logged total {}:\n\n{shown}{hidden}{}",
            logs.len(),
            hours(&total.into()),
            more(&data)
        )))
    }

    async fn workload_schemes(&self) -> Result<ToolResult> {
        let data = self.get("/workload-schemes").await?;
        let schemes = rows(&data);
        if schemes.is_empty() {
            return Ok(ToolResult::text("No workload schemes found."));
        }
        let shown = lines(schemes, |s| {
            let default = if truthy(&s["defaultScheme"]) {
                "  [default]"
            } else {
                ""
            };
            let name = text_or(&s["name"], "(unnamed)");
            format!("{}  —  {name}{default}", text_or(&s["id"], "?"))
        });
        Ok(ToolResult::text(format!(
            "Workload schemes:\n\n{shown}{}",
            more(&data)
        )))
    }
}

/// Las filas de una lista: Tempo las pone en `results`.
fn rows(data: &Value) -> &[Value] {
    match &data["results"] {
        Value::Array(rows) => rows,
        _ => list(data),
    }
}

/// Tempo corta las listas largas. Sin este aviso, un total parcial parecería completo.
fn more(data: &Value) -> String {
    if truthy(&data["metadata"]["next"]) {
        "\n\n(Tempo has more results than these — narrow the search.)".into()
    } else {
        String::new()
    }
}

fn lines<'a>(rows: impl IntoIterator<Item = &'a Value>, line: impl Fn(&Value) -> String) -> String {
    let lines: Vec<_> = rows
        .into_iter()
        .map(|row| format!("• {}", line(row)))
        .collect();
    lines.join("\n")
}

/// `before` y el texto, o nada si no hay texto.
fn named(before: &str, text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!("{before}{text}")
    }
}

fn quoted(description: &Value, max: usize) -> String {
    let description = clip(&first([description]), max);
    if description.is_empty() {
        description
    } else {
        format!("  “{description}”")
    }
}

fn nobody(team: &str) -> ToolResult {
    ToolResult::text(format!(
        "Team {team} has no members (or none visible to this token)."
    ))
}

fn seconds(value: &Value) -> f64 {
    number(Some(value))
}

fn hours(value: &Value) -> String {
    format!("{}h", fixed(seconds(value) / 3600.0, 1))
}

fn required(days: &[Value]) -> f64 {
    days.iter().map(|d| seconds(&d["requiredSeconds"])).sum()
}

fn per_day(plan: &Value) -> &Value {
    given([&plan["plannedSecondsPerDay"], &plan["secondsPerDay"]])
}

fn plan_line(p: &Value) -> String {
    let item = &p["planItem"];
    format!(
        "plan {}  {} {}  assignee {}  {} → {}  {}/day{}",
        text_or(&p["id"], "?"),
        text_or(&item["type"], "?"),
        text_or(&item["id"], "?"),
        text_or(&p["assignee"]["id"], "—"),
        text_or(&p["startDate"], "?"),
        text_or(&p["endDate"], "?"),
        hours(per_day(p)),
        quoted(&p["description"], 80)
    )
}

fn summary(plan: &Value) -> String {
    let get = |name: &str| text(&plan[name]);
    format!(
        "{} {} → {}, {}–{}, {}/day.",
        get("planItemType"),
        get("planItemId"),
        get("assigneeId"),
        get("startDate"),
        get("endDate"),
        hours(&plan["plannedSecondsPerDay"])
    )
}

fn date(args: &Args, name: &str) -> Result<String> {
    static DATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$").unwrap());
    let text = arg(args, name);
    if !DATE.is_match(&text) {
        bail!("{name} must be a date as YYYY-MM-DD.");
    }
    Ok(text)
}

fn range(args: &Args) -> Result<(String, String)> {
    Ok((date(args, "from")?, date(args, "to")?))
}

/// Pone en el plan lo que pidió quien llama. Un `null` es lo mismo que no pasarlo.
fn change(plan: &mut Map<String, Value>, args: &Args) -> Result<()> {
    let given = |name: &str| args.get(name).filter(|v| !v.is_null());
    for (name, upper) in [
        ("assigneeId", false),
        ("assigneeType", true),
        ("planItemId", false),
        ("planItemType", true),
    ] {
        if given(name).is_some() {
            let value = arg(args, name);
            let value = if upper { value.to_uppercase() } else { value };
            plan.insert(name.into(), value.into());
        }
    }
    for name in ["startDate", "endDate"] {
        if given(name).is_some() {
            plan.insert(name.into(), date(args, name)?.into());
        }
    }
    if let Some(value) = given("hoursPerDay") {
        let seconds = round(number(Some(value)) * 3600.0);
        if !seconds.is_finite() {
            bail!("hoursPerDay must be a number.");
        }
        plan.insert("plannedSecondsPerDay".into(), (seconds as i64).into());
    }
    if let Some(value) = given("description") {
        plan.insert("description".into(), text(value).into());
    }
    if let Some(value) = given("includeNonWorkingDays") {
        plan.insert("includeNonWorkingDays".into(), flag(value).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/tempo.json");
        replay::check(recorded, |host| Box::new(Tempo(host))).await;
    }

    // Diferencias a propósito con el TS, que en estos casos manda "null" como texto o un dato vacío.
    #[test]
    fn a_plan_only_changes_what_was_asked() {
        let change = |args: Value| {
            let mut plan = json!({ "assigneeId": "a" }).as_object().unwrap().clone();
            change(&mut plan, args.as_object().unwrap()).map(|()| Value::Object(plan))
        };
        let nothing = change(json!({ "assigneeId": null, "hoursPerDay": null, "endDate": null }));
        assert_eq!(nothing.unwrap(), json!({ "assigneeId": "a" }));
        let no = change(json!({ "includeNonWorkingDays": "false" })).unwrap();
        assert_eq!(no["includeNonWorkingDays"], false);
        let error = change(json!({ "hoursPerDay": "ocho" })).unwrap_err();
        assert_eq!(error.to_string(), "hoursPerDay must be a number.");
    }

    #[test]
    fn a_partial_list_says_so() {
        assert_eq!(more(&json!({ "metadata": { "count": 50 } })), "");
        assert!(more(&json!({ "metadata": { "next": "https://…" } })).contains("more results"));
    }
}
