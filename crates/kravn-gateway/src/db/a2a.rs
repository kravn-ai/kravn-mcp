//! Las tareas que otros agentes le piden a Kravn por A2A, y a dónde avisar cuando cambian. Espejo de `A2aTasksRepo` y
//! `A2aPushRepo`.

use super::{now, Param, Row, Store};
use crate::crypto::new_id;
use crate::params;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Task {
    pub id: String,
    pub context_id: String,
    /// El agente, por identificador, o el endpoint MCP, por su nombre corto.
    pub skill_id: String,
    /// `agent` o `endpoint`.
    pub skill_kind: String,
    pub actor_id: String,
    pub actor_email: String,
    pub state: String,
    pub input_message: Value,
    pub status_message: Option<Value>,
    pub artifacts: Vec<Value>,
    pub history: Vec<Value>,
    pub error: Option<String>,
    pub conversation_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Una tarea en la lista del panel.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    pub context_id: String,
    pub skill_id: String,
    pub actor_email: Option<String>,
    pub state: String,
    pub created_at: String,
    pub updated_at: String,
    pub error: Option<String>,
}

pub struct NewTask<'a> {
    pub context_id: &'a str,
    pub skill_id: &'a str,
    pub skill_kind: &'a str,
    /// Quien la pide: solo esa persona la vuelve a ver.
    pub actor: (&'a str, &'a str),
    pub input_message: &'a Value,
}

#[derive(Default)]
pub struct Changes<'a> {
    pub state: Option<&'a str>,
    pub status_message: Option<&'a Value>,
    pub artifacts: Option<&'a [Value]>,
    pub error: Option<&'a str>,
    pub conversation_id: Option<&'a str>,
}

pub struct Push {
    pub id: String,
    pub url: String,
    /// Cifrado.
    pub token: Option<String>,
}

fn from_row(row: &Row) -> Result<Task> {
    Ok(Task {
        id: row.text("id")?,
        context_id: row.text("context_id")?,
        skill_id: row.text("skill_id")?,
        skill_kind: row.text("skill_kind")?,
        actor_id: row.text("actor_id")?,
        actor_email: row.text("actor_email")?,
        state: row.text("state")?,
        input_message: row.json("input_message")?,
        status_message: row.json("status_message")?,
        artifacts: row.json("artifacts")?,
        history: row.json("history")?,
        error: row.opt_text("error")?,
        conversation_id: row.opt_text("conversation_id")?,
        created_at: row.text("created_at")?,
        updated_at: row.text("updated_at")?,
    })
}

pub async fn create(db: &Store, new: NewTask<'_>) -> Result<Task> {
    let (id, at) = (new_id(), now());
    let (actor_id, email) = new.actor;
    db.run(
        "INSERT INTO a2a_tasks (id, context_id, skill_id, skill_kind, actor_id, actor_email, state, input_message,
           artifacts, history, created_at, updated_at)
         VALUES (?,?,?,?,?,?,'submitted',?,'[]','[]',?,?)",
        params![
            &id,
            new.context_id,
            new.skill_id,
            new.skill_kind,
            actor_id,
            email,
            new.input_message.to_string(),
            &at,
            &at,
        ],
    )
    .await?;
    by_id(db, actor_id, &id)
        .await?
        .context("the task just created is gone")
}

/// Una tarea de quien la pidió. Las de otros no existen.
pub async fn by_id(db: &Store, actor_id: &str, id: &str) -> Result<Option<Task>> {
    let row = db
        .get(
            "SELECT * FROM a2a_tasks WHERE id = ? AND actor_id = ?",
            params![id, actor_id],
        )
        .await?;
    row.as_ref().map(from_row).transpose()
}

/// Las últimas, de todos. Para el panel.
pub async fn recent(db: &Store, limit: i64) -> Result<Vec<Summary>> {
    let rows = db
        .all(
            "SELECT id, context_id, skill_id, actor_email, state, created_at, updated_at, error
             FROM a2a_tasks ORDER BY created_at DESC, id DESC LIMIT ?",
            params![limit.clamp(1, 500)],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Summary {
                id: row.text("id")?,
                context_id: row.text("context_id")?,
                skill_id: row.text("skill_id")?,
                actor_email: row.opt_text("actor_email")?,
                state: row.text("state")?,
                created_at: row.text("created_at")?,
                updated_at: row.text("updated_at")?,
                error: row.opt_text("error")?,
            })
        })
        .collect()
}

/// Cambia una tarea que no terminó. `false` si ya había terminado: una que se canceló mientras corría sigue cancelada.
pub async fn update(db: &Store, id: &str, changes: Changes<'_>) -> Result<bool> {
    let columns = [
        ("state", changes.state.map(str::to_owned)),
        (
            "status_message",
            changes.status_message.map(Value::to_string),
        ),
        (
            "artifacts",
            changes.artifacts.map(|a| Value::from(a).to_string()),
        ),
        ("error", changes.error.map(str::to_owned)),
        (
            "conversation_id",
            changes.conversation_id.map(str::to_owned),
        ),
    ];
    let mut columns: Vec<_> = columns
        .into_iter()
        .filter_map(|(c, v)| Some((c, Param::Text(v?))))
        .collect();
    columns.push(("updated_at", now().into()));
    let open = "id = ? AND state NOT IN ('completed', 'canceled', 'failed', 'rejected')";
    let done = db
        .update_where("a2a_tasks", columns, open, params![id])
        .await?;
    Ok(done > 0)
}

/// Si todavía hay que hacerla. Para quien la está haciendo.
pub async fn is_open(db: &Store, id: &str) -> Result<bool> {
    let sql = "SELECT id FROM a2a_tasks
        WHERE id = ? AND state NOT IN ('completed', 'canceled', 'failed', 'rejected')";
    Ok(db.get(sql, params![id]).await?.is_some())
}

/// Registra a dónde avisar, o lo reemplaza. `token` va cifrado. `false` si ese identificador es de otra tarea.
pub async fn set_push(
    db: &Store,
    task_id: &str,
    id: &str,
    url: &str,
    token: Option<&str>,
) -> Result<bool> {
    let done = db
        .run(
            "INSERT INTO a2a_push_configs (id, task_id, url, token_enc, created_at) VALUES (?,?,?,?,?)
             ON CONFLICT (id) DO UPDATE SET url = excluded.url, token_enc = excluded.token_enc, created_at = excluded.created_at
             WHERE a2a_push_configs.task_id = excluded.task_id",
            params![id, task_id, url, token, now()],
        )
        .await?;
    Ok(done > 0)
}

pub async fn pushes(db: &Store, task_id: &str) -> Result<Vec<Push>> {
    let rows = db
        .all(
            "SELECT id, url, token_enc FROM a2a_push_configs WHERE task_id = ? ORDER BY created_at ASC, id ASC",
            params![task_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Push {
                id: row.text("id")?,
                url: row.text("url")?,
                token: row.opt_text("token_enc")?,
            })
        })
        .collect()
}

pub async fn delete_push(db: &Store, task_id: &str, id: &str) -> Result<()> {
    db.run(
        "DELETE FROM a2a_push_configs WHERE task_id = ? AND id = ?",
        params![task_id, id],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use serde_json::json;

    async fn task(db: &Store, actor: &str) -> Task {
        let message = json!({ "role": "user", "parts": [] });
        let new = NewTask {
            context_id: "c",
            skill_id: "s",
            skill_kind: "agent",
            actor: (actor, "a@b.co"),
            input_message: &message,
        };
        create(db, new).await.unwrap()
    }

    fn to(state: &str) -> Changes<'_> {
        Changes {
            state: Some(state),
            ..Changes::default()
        }
    }

    #[tokio::test]
    async fn a_task_is_only_for_who_asked_for_it() {
        for db in stores().await {
            let task = task(&db, "ana").await;
            assert_eq!(task.state, "submitted");
            assert_eq!(task.input_message["role"], "user");
            assert!(by_id(&db, "ana", &task.id).await.unwrap().is_some());
            assert!(by_id(&db, "beto", &task.id).await.unwrap().is_none());
            assert_eq!(recent(&db, 0).await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn a_canceled_task_does_not_finish_later() {
        for db in stores().await {
            let task = task(&db, "ana").await;
            let done = json!([{ "parts": [] }]);
            assert!(update(&db, &task.id, to("working")).await.unwrap());
            assert!(update(&db, &task.id, to("canceled")).await.unwrap());
            let finish = Changes {
                artifacts: done.as_array().map(Vec::as_slice),
                ..to("completed")
            };
            assert!(!update(&db, &task.id, finish).await.unwrap());
            let after = by_id(&db, "ana", &task.id).await.unwrap().unwrap();
            assert_eq!(
                (after.state.as_str(), after.artifacts.len()),
                ("canceled", 0)
            );
        }
    }

    #[tokio::test]
    async fn a_push_target_is_replaced_only_by_its_own_task() {
        for db in stores().await {
            assert!(set_push(&db, "t1", "p", "http://a", Some("x"))
                .await
                .unwrap());
            assert!(set_push(&db, "t1", "p", "http://b", None).await.unwrap());
            assert!(!set_push(&db, "t2", "p", "http://c", None).await.unwrap());
            delete_push(&db, "t2", "p").await.unwrap();
            let left = pushes(&db, "t1").await.unwrap();
            assert_eq!((left.len(), left[0].url.as_str()), (1, "http://b"));
            assert_eq!(left[0].token, None);
        }
    }
}
