//! Corre una automatización. Espejo de `automations/runner.service.ts` y `scheduler.service.ts`.
//!
//! Lo que la dispare —el reloj, un aviso de afuera o una persona— pasa por acá, y queda como una conversación de su
//! dueño: con sus permisos, y a la vista.

use super::{next_run, rules};
use crate::auth::AuthUser;
use crate::chat::turn::{self, Turn};
use crate::db::automations::{self as store, Automation};
use crate::db::conversations::{self, NewConversation};
use crate::db::{now, teams, users};
use crate::mcp::registry::describe;
use crate::services::App;
use anyhow::{bail, Context, Result};
use jiff::Timestamp;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

const TICK: Duration = Duration::from_secs(30);
/// Cuántas corridas por reloj puede haber a la vez. Las demás esperan su turno, acá o en otra réplica.
const AT_ONCE: usize = 8;

/// Corre una vez y lo anota. No falla: quien la disparó ya no está esperando. Lo que salga mal queda en la corrida.
pub async fn run(app: &App, automation: &Automation, trigger: &str, payload: Option<&Value>) {
    let id = &automation.id;
    let failed = |error: &anyhow::Error, what: &str| {
        tracing::warn!(automation = id, trigger, error = %format!("{error:#}"), "{what}");
    };
    let run_id = match store::start_run(&app.db, automation, trigger).await {
        Ok(run_id) => run_id,
        Err(error) => return failed(&error, "automation run could not start"),
    };
    // Se sabe aunque falle después: esa es la conversación que conviene abrir.
    let mut conversation = None;
    let done = attempt(
        app,
        automation,
        trigger,
        payload,
        &run_id,
        &mut conversation,
    )
    .await;
    let error = done.as_ref().err().map(|error| {
        failed(error, "automation run failed");
        describe(error).chars().take(500).collect::<String>()
    });
    let outcome = match (&done, &error) {
        (Ok(memo), _) => Ok(memo.as_deref()),
        (Err(_), error) => Err(error.as_deref().unwrap_or_default()),
    };
    let conversation = conversation.as_deref();
    if let Err(error) = store::finish_run(&app.db, id, &run_id, conversation, outcome).await {
        failed(&error, "automation run could not be recorded");
    }
    let keep = automation.config.history_limit;
    if let Err(error) = store::prune_runs(&app.db, id, keep).await {
        failed(&error, "could not prune automation history");
    }
}

/// Devuelve la nota que dejó para la próxima.
async fn attempt(
    app: &App,
    automation: &Automation,
    trigger: &str,
    payload: Option<&Value>,
    run_id: &str,
    opened: &mut Option<String>,
) -> Result<Option<String>> {
    let config = &automation.config;
    let owner = owner(app, &automation.user_id).await?;
    let stamp = now()[..16].replace('T', " ");
    let icon = if trigger == "event" { "⚡" } else { "⏱" };
    let new = NewConversation {
        project_id: config.project_id.clone(),
        title: format!("{icon} {} · {stamp}", config.name),
        provider_id: config.provider_id.clone(),
        model: config.model.clone(),
        vserver_slug: config.vserver_slug.clone(),
        agent_id: config.agent_id.clone(),
        automation_id: Some(automation.id.clone()),
        tool_ids: config.tool_ids.clone(),
    };
    let conversation = conversations::create(&app.db, &owner.id, new).await?;
    let conversation = &*opened.insert(conversation.id);
    store::attach_conversation(&app.db, run_id, conversation).await?;
    let memory = if config.memory_enabled {
        store::recent_summaries(&app.db, &automation.id, rules::RECALL).await?
    } else {
        Vec::new()
    };
    let content = rules::prompt(config, payload, &memory);
    let turn = Turn {
        conversation_id: conversation,
        content: &content,
        attachments: &[],
        automated: true,
    };
    let reply = turn::send(app, &owner, turn, &|_| {}).await?;
    let memo = config.memory_enabled.then(|| rules::memo(&reply.content));
    Ok(memo.flatten())
}

/// Corre como quien la creó: su rol y sus equipos de hoy son el tope de lo que alcanza.
async fn owner(app: &App, id: &str) -> Result<AuthUser> {
    let user = users::by_id(&app.db, id).await?;
    let user = user.context("Automation owner no longer exists.")?;
    if user.disabled {
        bail!("Automation owner is disabled.");
    }
    let teams = teams::ids_for_user(&app.db, &user.id).await?;
    Ok(AuthUser::new(&user, teams))
}

/// Dispara las que corren por reloj. Todas las réplicas miran, y una sola se queda con cada vez.
pub async fn schedule(app: App) {
    tracing::info!("automation scheduler started");
    let turns = Arc::new(Semaphore::new(AT_ONCE));
    let watch = async {
        loop {
            if let Err(error) = tick(&app, &turns).await {
                tracing::warn!(error = %format!("{error:#}"), "scheduler tick failed");
            }
            tokio::time::sleep(TICK).await;
        }
    };
    tokio::select! {
        () = app.stopping.cancelled() => {}
        () = watch => {}
    }
}

async fn tick(app: &App, turns: &Arc<Semaphore>) -> Result<()> {
    for automation in store::due(&app.db, &now()).await? {
        // El turno se pide antes de quedarse con ella: si acá no hay lugar, la puede correr otra.
        let turn = turns.clone().acquire_owned().await?;
        let at = automation.config.next_run_at.as_deref().unwrap_or_default();
        let key = format!("sched:{}:{at}", automation.id);
        let claim = app.shared.increment(&key, Duration::from_secs(300)).await;
        if claim.count != 1 {
            continue;
        }
        // La próxima vez se anota antes de correr: aunque tarde, no se dispara dos veces.
        let config = &automation.config;
        let next = next_run(
            &config.kind,
            &config.cron,
            &config.run_at,
            &config.timezone,
            Timestamp::now(),
        );
        let next = next.unwrap_or_else(|error| {
            tracing::warn!(
                automation = automation.id,
                error,
                "automation will not run again"
            );
            None
        });
        store::advance(&app.db, &automation.id, next.as_deref(), &now()).await?;
        let app = app.clone();
        tokio::spawn(async move {
            run(&app, &automation, &automation.config.kind, None).await;
            drop(turn);
        });
    }
    Ok(())
}
