//! Las automatizaciones, sus corridas y los avisos que les llegan. Espejo de `AutomationsRepo`.
//!
//! Las consultas de una persona la llevan en el SQL. Las que no, son del planificador, de quien las corre y de los
//! avisos de afuera, que no tienen a nadie con sesión: lo dicen en su comentario.

use super::{now, Change, Param, Row, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};
use serde::{Serialize, Serializer};
use serde_json::json;

/// Lo que elige su dueño.
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub name: String,
    pub prompt: String,
    pub provider_id: String,
    pub model: String,
    pub vserver_slug: String,
    pub project_id: Option<String>,
    pub agent_id: Option<String>,
    /// `cron`, `once` o `event`.
    pub kind: String,
    pub cron: String,
    pub run_at: String,
    pub timezone: String,
    pub enabled: bool,
    /// Lo que identifica a esta automatización en la dirección que recibe los avisos.
    pub event_token: String,
    /// `none`, `secret` o `hmac`.
    pub event_auth: String,
    /// Cifrado. Afuera solo se ve si hay uno.
    #[serde(rename = "hasEventSecret", serialize_with = "is_set")]
    pub event_secret: String,
    pub payload_template: String,
    pub event_filter: String,
    pub max_runs_per_hour: i64,
    pub history_limit: i64,
    pub memory_enabled: bool,
    pub tool_ids: Vec<String>,
    /// Vacío si no vuelve a correr sola.
    pub next_run_at: Option<String>,
}

fn is_set<S: Serializer>(secret: &str, out: S) -> Result<S::Ok, S::Error> {
    out.serialize_bool(!secret.is_empty())
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    pub id: String,
    /// Las corridas se hacen a su nombre y con sus permisos.
    #[serde(skip)]
    pub user_id: String,
    #[serde(flatten)]
    pub config: Config,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
    pub last_conversation_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub automation_id: String,
    /// `cron`, `once`, `event` o `manual`.
    pub trigger: String,
    pub status: String,
    pub error: Option<String>,
    pub conversation_id: Option<String>,
    /// La nota que dejó para la corrida siguiente.
    pub summary: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

/// Un aviso recibido, haya arrancado algo o no.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub id: String,
    pub automation_id: String,
    pub received_at: String,
    /// `accepted`, `filtered`, `disabled` o `rate_limited`.
    pub outcome: String,
    pub reason: Option<String>,
    pub payload: String,
    pub truncated: bool,
}

pub struct NewDelivery<'a> {
    pub outcome: &'a str,
    pub reason: Option<&'a str>,
    pub payload: &'a str,
    pub truncated: bool,
}

fn from_row(row: &Row) -> Result<Automation> {
    Ok(Automation {
        id: row.text("id")?,
        user_id: row.text("user_id")?,
        config: Config {
            name: row.text("name")?,
            prompt: row.text("prompt")?,
            provider_id: row.text("provider_id")?,
            model: row.text("model")?,
            vserver_slug: row.text("vserver_slug")?,
            project_id: row.opt_text("project_id")?,
            agent_id: row.opt_text("agent_id")?,
            kind: row.text("kind")?,
            cron: row.text("cron")?,
            run_at: row.text("run_at")?,
            timezone: row.text("timezone")?,
            enabled: row.flag("enabled")?,
            event_token: row.text("event_token")?,
            event_auth: row.text("event_auth")?,
            event_secret: row.text("event_secret")?,
            payload_template: row.text("payload_template")?,
            event_filter: row.text("event_filter")?,
            max_runs_per_hour: row.int("max_runs_per_hour")?,
            history_limit: row.int("history_limit")?,
            memory_enabled: row.flag("memory_enabled")?,
            tool_ids: row.json("tool_ids")?,
            next_run_at: row.opt_text("next_run_at")?,
        },
        last_run_at: row.opt_text("last_run_at")?,
        last_status: row.opt_text("last_status")?,
        last_error: row.opt_text("last_error")?,
        last_conversation_id: row.opt_text("last_conversation_id")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

fn columns(config: Config) -> Vec<(&'static str, Param)> {
    vec![
        ("name", config.name.into()),
        ("prompt", config.prompt.into()),
        ("provider_id", config.provider_id.into()),
        ("model", config.model.into()),
        ("vserver_slug", config.vserver_slug.into()),
        ("project_id", config.project_id.into()),
        ("agent_id", config.agent_id.into()),
        ("kind", config.kind.into()),
        ("cron", config.cron.into()),
        ("run_at", config.run_at.into()),
        ("timezone", config.timezone.into()),
        ("enabled", config.enabled.into()),
        ("event_token", config.event_token.into()),
        ("event_auth", config.event_auth.into()),
        ("event_secret", config.event_secret.into()),
        ("payload_template", config.payload_template.into()),
        ("event_filter", config.event_filter.into()),
        ("max_runs_per_hour", config.max_runs_per_hour.into()),
        ("history_limit", config.history_limit.into()),
        ("memory_enabled", config.memory_enabled.into()),
        ("tool_ids", json!(config.tool_ids).to_string().into()),
        ("next_run_at", config.next_run_at.into()),
    ]
}

pub async fn list(db: &Store, user_id: &str) -> Result<Vec<Automation>> {
    let rows = db
        .all(
            "SELECT * FROM chat_automations WHERE user_id = ? ORDER BY created_at DESC, id DESC",
            params![user_id],
        )
        .await?;
    rows.iter().map(from_row).collect()
}

pub async fn by_id(db: &Store, user_id: &str, id: &str) -> Result<Option<Automation>> {
    let row = db
        .get(
            "SELECT * FROM chat_automations WHERE id = ? AND user_id = ?",
            params![id, user_id],
        )
        .await?;
    row.as_ref().map(from_row).transpose()
}

/// La de un aviso que llega de afuera, sin sesión: solo se la encuentra por lo que lleva su dirección.
pub async fn by_event_token(db: &Store, token: &str) -> Result<Option<Automation>> {
    if token.is_empty() {
        return Ok(None);
    }
    let row = db
        .get(
            "SELECT * FROM chat_automations WHERE event_token = ?",
            params![token],
        )
        .await?;
    row.as_ref().map(from_row).transpose()
}

pub async fn create(db: &Store, user_id: &str, config: Config) -> Result<Automation> {
    let (id, at) = (new_id(), now());
    let mut columns = columns(config);
    columns.extend([
        ("id", (&id).into()),
        ("user_id", user_id.into()),
        ("created_at", (&at).into()),
        ("updated_at", (&at).into()),
    ]);
    let (names, values): (Vec<_>, Vec<_>) = columns.into_iter().unzip();
    let sql = format!(
        "INSERT INTO chat_automations ({}) VALUES ({})",
        names.join(", "),
        vec!["?"; names.len()].join(", ")
    );
    db.run(&sql, &values).await?;
    by_id(db, user_id, &id)
        .await?
        .context("the automation just created is gone")
}

pub async fn update(db: &Store, user_id: &str, id: &str, config: Config) -> Result<()> {
    let mut columns = columns(config);
    columns.push(("updated_at", now().into()));
    let whose = params![id, user_id];
    db.update_where("chat_automations", columns, "id = ? AND user_id = ?", whose)
        .await?;
    Ok(())
}

/// Se va con su historial: las conversaciones que abrió solo se veían desde ahí. Las que su dueño contestó ya son
/// chats suyos, y quedan.
pub async fn delete(db: &Store, user_id: &str, id: &str) -> Result<()> {
    let opened = "SELECT id FROM chat_conversations WHERE automation_id = ? AND user_id = ?";
    let changes = [
        format!("DELETE FROM chat_messages WHERE conversation_id IN ({opened})"),
        format!("DELETE FROM chat_attachments WHERE conversation_id IN ({opened})"),
        "DELETE FROM chat_conversations WHERE automation_id = ? AND user_id = ?".into(),
        "DELETE FROM chat_automation_runs WHERE automation_id = ? AND user_id = ?".into(),
        "DELETE FROM chat_automation_deliveries WHERE automation_id = ? AND user_id = ?".into(),
        "DELETE FROM chat_automations WHERE id = ? AND user_id = ?".into(),
    ];
    let changes: Vec<_> = changes
        .iter()
        .map(|sql| Change::new(sql, params![id, user_id]))
        .collect();
    db.batch(&changes).await?;
    Ok(())
}

/// Las que ya tenían que correr, de todos. Para el planificador.
pub async fn due(db: &Store, at: &str) -> Result<Vec<Automation>> {
    let rows = db
        .all(
            "SELECT * FROM chat_automations WHERE kind <> 'event' AND next_run_at IS NOT NULL AND next_run_at <= ?
             ORDER BY next_run_at ASC",
            params![at],
        )
        .await?;
    let due: Result<Vec<_>> = rows.iter().map(from_row).collect();
    Ok(due?.into_iter().filter(|a| a.config.enabled).collect())
}

/// Anota que empieza a correr, y cuándo le toca de nuevo. `false` si ya no le tocaba en `was`: se la quedó otro. Para el
/// planificador.
pub async fn advance(
    db: &Store,
    id: &str,
    was: &str,
    next: Option<&str>,
    at: &str,
) -> Result<bool> {
    let columns = vec![
        ("next_run_at", next.into()),
        ("last_run_at", at.into()),
        ("last_status", "running".into()),
        ("last_error", Param::Null),
    ];
    let mine = "id = ? AND next_run_at = ?";
    let done = db
        .update_where("chat_automations", columns, mine, params![id, was])
        .await?;
    Ok(done > 0)
}

/// Abre una corrida, y devuelve su identificador. Para quien las corre.
pub async fn start_run(db: &Store, automation: &Automation, trigger: &str) -> Result<String> {
    let id = new_id();
    db.run(
        "INSERT INTO chat_automation_runs (id, automation_id, user_id, trigger, status, started_at)
         VALUES (?,?,?,?,'running',?)",
        params![&id, &automation.id, &automation.user_id, trigger, now()],
    )
    .await?;
    Ok(id)
}

/// Une la conversación a su corrida apenas se abre: así se puede mirar mientras corre.
pub async fn attach_conversation(db: &Store, run_id: &str, conversation_id: &str) -> Result<()> {
    db.run(
        "UPDATE chat_automation_runs SET conversation_id = ? WHERE id = ?",
        params![conversation_id, run_id],
    )
    .await?;
    Ok(())
}

/// Cómo terminó una corrida. `Ok` trae la nota que dejó para la siguiente, si dejó una.
pub type Outcome<'a> = Result<Option<&'a str>, &'a str>;

/// Cierra una corrida, y la anota como la última de su automatización.
pub async fn finish_run(
    db: &Store,
    automation_id: &str,
    run_id: &str,
    conversation_id: Option<&str>,
    outcome: Outcome<'_>,
) -> Result<()> {
    let (status, error, summary) = match outcome {
        Ok(summary) => ("ok", None, summary),
        Err(error) => ("error", Some(error), None),
    };
    let at = now();
    let changes = [
        Change::new(
            "UPDATE chat_automation_runs SET status = ?, error = ?, conversation_id = ?, summary = ?, finished_at = ?
             WHERE id = ?",
            params![status, error, conversation_id, summary, &at, run_id],
        ),
        Change::new(
            "UPDATE chat_automations SET last_status = ?, last_error = ?, last_conversation_id = ?, updated_at = ?
             WHERE id = ?",
            params![status, error, conversation_id, &at, automation_id],
        ),
    ];
    db.batch(&changes).await?;
    Ok(())
}

/// Las notas de las últimas corridas que salieron bien, la más nueva primero.
pub async fn recent_summaries(db: &Store, automation_id: &str, limit: i64) -> Result<Vec<String>> {
    let rows = db
        .all(
            "SELECT summary FROM chat_automation_runs
             WHERE automation_id = ? AND status = 'ok' AND summary IS NOT NULL
             ORDER BY started_at DESC, id DESC LIMIT ?",
            params![automation_id, limit],
        )
        .await?;
    let mut out = Vec::new();
    for row in &rows {
        let summary = row.text("summary")?.trim().to_owned();
        if !summary.is_empty() {
            out.push(summary);
        }
    }
    Ok(out)
}

/// Deja las últimas `keep` corridas, y borra las otras con las conversaciones que abrieron. Las que siguen corriendo no
/// se tocan, ni las conversaciones que su dueño contestó: esas ya son suyas.
pub async fn prune_runs(db: &Store, automation_id: &str, keep: i64) -> Result<()> {
    // El límite se fija antes: si no, una corrida nueva lo movería entre un borrado y el siguiente.
    let oldest = db
        .get(
            "SELECT id, started_at FROM chat_automation_runs WHERE automation_id = ?
             ORDER BY started_at DESC, id DESC LIMIT 1 OFFSET ?",
            params![automation_id, keep.max(1) - 1],
        )
        .await?;
    let Some(oldest) = oldest else {
        return Ok(());
    };
    let (id, at) = (oldest.text("id")?, oldest.text("started_at")?);
    let stale = "automation_id = ? AND status <> 'running' AND (started_at < ? OR (started_at = ? AND id < ?))";
    let opened = format!(
        "SELECT c.id FROM chat_conversations c WHERE c.automation_id = ? AND c.id IN
           (SELECT conversation_id FROM chat_automation_runs WHERE {stale})"
    );
    let conversations = params![automation_id, automation_id, &at, &at, &id];
    let changes = [
        (
            format!("DELETE FROM chat_messages WHERE conversation_id IN ({opened})"),
            conversations,
        ),
        (
            format!("DELETE FROM chat_attachments WHERE conversation_id IN ({opened})"),
            conversations,
        ),
        (
            format!("DELETE FROM chat_conversations WHERE id IN ({opened})"),
            conversations,
        ),
        (
            format!("DELETE FROM chat_automation_runs WHERE {stale}"),
            &conversations[1..],
        ),
    ];
    let changes: Vec<_> = changes.iter().map(|(sql, p)| Change::new(sql, p)).collect();
    db.batch(&changes).await?;
    Ok(())
}

/// Las últimas corridas.
pub async fn runs(db: &Store, user_id: &str, automation_id: &str) -> Result<Vec<Run>> {
    let rows = db
        .all(
            "SELECT * FROM chat_automation_runs WHERE automation_id = ? AND user_id = ?
             ORDER BY started_at DESC, id DESC LIMIT 50",
            params![automation_id, user_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Run {
                id: row.text("id")?,
                automation_id: row.text("automation_id")?,
                trigger: row.text("trigger")?,
                status: row.text("status")?,
                error: row.opt_text("error")?,
                conversation_id: row.opt_text("conversation_id")?,
                summary: row.opt_text("summary")?,
                started_at: row.text("started_at")?,
                finished_at: row.opt_text("finished_at")?,
            })
        })
        .collect()
}

/// Guarda un aviso, y deja solo los últimos que pide la automatización. Para los avisos de afuera.
pub async fn record_delivery(
    db: &Store,
    automation: &Automation,
    new: NewDelivery<'_>,
) -> Result<()> {
    let changes = [
        Change::new(
            "INSERT INTO chat_automation_deliveries (id, automation_id, user_id, received_at, outcome, reason, payload, truncated)
             VALUES (?,?,?,?,?,?,?,?)",
            params![
                new_id(),
                &automation.id,
                &automation.user_id,
                now(),
                new.outcome,
                new.reason,
                new.payload,
                new.truncated,
            ],
        ),
        Change::new(
            "DELETE FROM chat_automation_deliveries WHERE automation_id = ? AND id NOT IN
               (SELECT id FROM chat_automation_deliveries WHERE automation_id = ?
                ORDER BY received_at DESC, id DESC LIMIT ?)",
            params![
                &automation.id,
                &automation.id,
                automation.config.history_limit.max(1),
            ],
        ),
    ];
    db.batch(&changes).await?;
    Ok(())
}

/// Los últimos avisos.
pub async fn deliveries(db: &Store, user_id: &str, automation_id: &str) -> Result<Vec<Delivery>> {
    let rows = db
        .all(
            "SELECT * FROM chat_automation_deliveries WHERE automation_id = ? AND user_id = ?
             ORDER BY received_at DESC, id DESC LIMIT 20",
            params![automation_id, user_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Delivery {
                id: row.text("id")?,
                automation_id: row.text("automation_id")?,
                received_at: row.text("received_at")?,
                outcome: row.text("outcome")?,
                reason: row.opt_text("reason")?,
                payload: row.text("payload")?,
                truncated: row.flag("truncated")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::conversations::{self, NewConversation};
    use crate::db::testing::stores;

    fn config(kind: &str) -> Config {
        Config {
            name: "A".into(),
            kind: kind.into(),
            enabled: true,
            history_limit: 2,
            event_secret: "enc:v1:x".into(),
            next_run_at: (kind != "event").then(|| "2026-01-01T00:00:00.000Z".into()),
            ..Config::default()
        }
    }

    /// Una corrida terminada, con su conversación y un mensaje.
    async fn ran(db: &Store, task: &Automation) -> (String, String) {
        let run = start_run(db, task, "cron").await.unwrap();
        let new = NewConversation {
            automation_id: Some(task.id.clone()),
            ..NewConversation::default()
        };
        let chat = conversations::create(db, &task.user_id, new)
            .await
            .unwrap()
            .id;
        attach_conversation(db, &run, &chat).await.unwrap();
        let said = conversations::add_message(db, &task.user_id, &chat, "user", "x", None).await;
        assert!(said.unwrap().is_some());
        finish_run(db, &task.id, &run, Some(&chat), Ok(Some(" nota ")))
            .await
            .unwrap();
        // Dos corridas en el mismo milisegundo no tienen orden.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        (run, chat)
    }

    #[tokio::test]
    async fn the_secret_is_never_shown_and_the_rest_is_read_back() {
        for db in stores().await {
            let made = create(&db, "ana", config("cron")).await.unwrap();
            let shown = json!(made);
            assert_eq!(shown["hasEventSecret"], true);
            assert_eq!(shown["historyLimit"], 2);
            assert!(!shown.to_string().contains("enc:v1") && shown.get("userId").is_none());
            let changed = Config {
                event_secret: String::new(),
                memory_enabled: true,
                ..made.config
            };
            update(&db, "ana", &made.id, changed).await.unwrap();
            let after = by_id(&db, "ana", &made.id).await.unwrap().unwrap();
            assert!(after.config.memory_enabled);
            assert_eq!(json!(after)["hasEventSecret"], false);
        }
    }

    #[tokio::test]
    async fn nobody_reaches_the_automations_of_another() {
        for db in stores().await {
            let task = create(&db, "ana", config("cron")).await.unwrap();
            let (_, chat) = ran(&db, &task).await;
            record_delivery(&db, &task, delivery("1")).await.unwrap();
            assert!(by_id(&db, "beto", &task.id).await.unwrap().is_none());
            assert!(list(&db, "beto").await.unwrap().is_empty());
            assert!(runs(&db, "beto", &task.id).await.unwrap().is_empty());
            assert!(deliveries(&db, "beto", &task.id).await.unwrap().is_empty());
            update(&db, "beto", &task.id, Config::default())
                .await
                .unwrap();
            delete(&db, "beto", &task.id).await.unwrap();
            let same = by_id(&db, "ana", &task.id).await.unwrap().unwrap();
            assert_eq!(same.config.name, "A");
            assert_eq!(runs(&db, "ana", &task.id).await.unwrap().len(), 1);
            assert_eq!(deliveries(&db, "ana", &task.id).await.unwrap().len(), 1);
            assert!(conversations::by_id(&db, "ana", &chat)
                .await
                .unwrap()
                .is_some());
        }
    }

    #[tokio::test]
    async fn only_the_ones_that_are_due_and_on_run() {
        for db in stores().await {
            let task = create(&db, "ana", config("cron")).await.unwrap();
            create(&db, "ana", config("event")).await.unwrap();
            let off = Config {
                enabled: false,
                ..config("cron")
            };
            create(&db, "beto", off).await.unwrap();
            assert!(due(&db, "2025-12-31T00:00:00.000Z")
                .await
                .unwrap()
                .is_empty());
            let at = "2026-01-01T00:00:00.000Z";
            let now_due = due(&db, at).await.unwrap();
            assert_eq!(now_due.len(), 1);
            assert_eq!(
                (&now_due[0].id, now_due[0].user_id.as_str()),
                (&task.id, "ana")
            );
            let was = now_due[0].config.next_run_at.as_deref().unwrap();
            assert!(advance(&db, &task.id, was, None, at).await.unwrap());
            assert!(!advance(&db, &task.id, was, None, at).await.unwrap());
            assert!(due(&db, at).await.unwrap().is_empty());
            let running = by_id(&db, "ana", &task.id).await.unwrap().unwrap();
            assert_eq!(running.last_status.as_deref(), Some("running"));
        }
    }

    #[tokio::test]
    async fn an_empty_token_finds_nothing() {
        for db in stores().await {
            create(&db, "ana", config("event")).await.unwrap();
            assert!(by_event_token(&db, "").await.unwrap().is_none());
            let own = Config {
                event_token: "tok".into(),
                ..config("event")
            };
            let made = create(&db, "ana", own).await.unwrap();
            let found = by_event_token(&db, "tok").await.unwrap().unwrap();
            assert_eq!(
                (found.id, found.config.event_secret.as_str()),
                (made.id, "enc:v1:x")
            );
        }
    }

    #[tokio::test]
    async fn old_runs_go_with_their_chats_but_not_the_ones_answered_or_running() {
        for db in stores().await {
            let task = create(&db, "ana", config("cron")).await.unwrap();
            let stuck = start_run(&db, &task, "cron").await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            let (_, dropped) = ran(&db, &task).await;
            let (_, answered) = ran(&db, &task).await;
            conversations::adopt(&db, "ana", &answered).await.unwrap();
            let kept = [ran(&db, &task).await, ran(&db, &task).await];

            prune_runs(&db, &task.id, 2).await.unwrap();
            let left = runs(&db, "ana", &task.id).await.unwrap();
            let left: Vec<_> = left.into_iter().map(|r| r.id).collect();
            assert_eq!(left, [&*kept[1].0, &*kept[0].0, &*stuck]);
            for (chat, stays) in [(&dropped, false), (&answered, true), (&kept[0].1, true)] {
                let found = conversations::by_id(&db, "ana", chat).await.unwrap();
                assert_eq!(found.is_some(), stays);
            }
            let orphans = db.all("SELECT id FROM chat_messages", &[]).await.unwrap();
            assert_eq!(orphans.len(), 3);
            assert_eq!(recent_summaries(&db, &task.id, 1).await.unwrap(), ["nota"]);

            delete(&db, "ana", &task.id).await.unwrap();
            assert!(runs(&db, "ana", &task.id).await.unwrap().is_empty());
            assert!(conversations::by_id(&db, "ana", &answered)
                .await
                .unwrap()
                .is_some());
            assert!(conversations::by_id(&db, "ana", &kept[0].1)
                .await
                .unwrap()
                .is_none());
        }
    }

    fn delivery(payload: &str) -> NewDelivery<'_> {
        NewDelivery {
            outcome: "accepted",
            reason: None,
            payload,
            truncated: true,
        }
    }

    #[tokio::test]
    async fn only_the_last_deliveries_are_kept() {
        for db in stores().await {
            let task = create(&db, "ana", config("event")).await.unwrap();
            let other = create(&db, "ana", config("event")).await.unwrap();
            record_delivery(&db, &other, delivery("otra"))
                .await
                .unwrap();
            for payload in ["1", "2", "3"] {
                record_delivery(&db, &task, delivery(payload))
                    .await
                    .unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            let kept = deliveries(&db, "ana", &task.id).await.unwrap();
            let kept: Vec<_> = kept.iter().map(|d| d.payload.as_str()).collect();
            assert_eq!(kept, ["3", "2"]);
            assert_eq!(deliveries(&db, "ana", &other.id).await.unwrap().len(), 1);
        }
    }
}
