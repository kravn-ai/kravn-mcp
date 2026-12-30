//! Pedidos que esperan el visto bueno de una persona. Espejo de `approvals/approval.service.ts`.
//!
//! La base es la que manda, así que se puede aprobar desde cualquier réplica. Si la decisión se toma en esta
//! misma, el pedido se entera en el momento; si no, en la próxima mirada.

use crate::audit::{Audit, Event};
use crate::auth::AuthUser;
use crate::crypto::new_id;
use crate::db::approvals::{self as store, Approval};
use crate::db::{servers, Store};
use crate::events::{Change, Events};
use crate::http::error::ApiError;
use crate::plugins::sdk::Actor;
use anyhow::Result;
use regex::RegexBuilder;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;

const POLL: Duration = Duration::from_millis(1500);
const TIMED_OUT: &str = "Timed out waiting for approval";

pub struct Approvals {
    db: Store,
    audit: Arc<Audit>,
    events: Arc<Events>,
    decided: Notify,
}

/// El pedido que queda en espera.
pub struct Held<'a> {
    pub server_id: &'a str,
    pub tool: &'a str,
    pub endpoint: Option<&'a str>,
    pub actor: Option<&'a Actor>,
    /// Los argumentos, para que los vea quien decide.
    pub preview: String,
}

/// `*` es cualquier cosa. No distingue mayúsculas.
fn matches(pattern: &str, text: &str) -> bool {
    let parts: Vec<_> = pattern.trim().split('*').map(regex::escape).collect();
    let pattern = RegexBuilder::new(&format!("^{}$", parts.join(".*")))
        .case_insensitive(true)
        .dot_matches_new_line(true)
        .build();
    // Un patrón que no se puede leer retiene el pedido: dejarlo pasar sería peor.
    pattern.map_or(true, |p| p.is_match(text))
}

impl Approvals {
    pub fn new(db: Store, audit: Arc<Audit>, events: Arc<Events>) -> Self {
        Self {
            db,
            audit,
            events,
            decided: Notify::new(),
        }
    }

    /// Los patrones se comparan con la herramienta, con el servidor (identificador, slug o nombre) y con
    /// `servidor/herramienta`.
    pub async fn needed(&self, server_id: &str, tool: &str, patterns: &[&str]) -> Result<bool> {
        if patterns.is_empty() {
            return Ok(false);
        }
        let mut names = vec![server_id.to_owned()];
        if let Some(server) = servers::by_id(&self.db, server_id).await? {
            names.extend([server.slug, server.name]);
        }
        let pairs: Vec<_> = names.iter().map(|n| format!("{n}/{tool}")).collect();
        names.extend(pairs);
        names.push(tool.to_owned());
        let hit = |pattern: &&str| names.iter().any(|name| matches(pattern, name));
        Ok(patterns.iter().any(hit))
    }

    pub async fn hold(&self, held: Held<'_>) -> Result<String> {
        let server = servers::by_id(&self.db, held.server_id).await?;
        let approval = Approval {
            id: new_id(),
            server_id: held.server_id.into(),
            server_name: server.map_or_else(|| held.server_id.into(), |s| s.name),
            tool_name: held.tool.into(),
            mcp_endpoint_id: held.endpoint.map(Into::into),
            actor_id: held.actor.map(|a| a.id.clone()),
            actor_email: held.actor.map(|a| a.email.clone()),
            args_preview: held.preview.chars().take(4000).collect(),
            ..Approval::default()
        };
        store::create(&self.db, &approval).await?;
        self.events.fire(Change::Approvals);
        tracing::info!(
            id = approval.id,
            tool = held.tool,
            actor = approval.actor_email,
            "tool call held for human approval"
        );
        Ok(approval.id)
    }

    /// Espera la decisión. Si no llega a tiempo, el pedido queda vencido y nadie más lo puede aprobar.
    pub async fn wait(&self, id: &str, limit: Duration) -> Result<Approval> {
        let deadline = Instant::now() + limit;
        loop {
            // Se anota antes de leer: una decisión tomada en el medio también lo despierta.
            let decided = self.decided.notified();
            tokio::pin!(decided);
            decided.as_mut().enable();
            let expired = Approval {
                id: id.into(),
                status: "expired".into(),
                ..Approval::default()
            };
            let Some(row) = store::by_id(&self.db, id).await? else {
                return Ok(expired);
            };
            if row.status != "pending" {
                return Ok(row);
            }
            if Instant::now() >= deadline {
                let mine = store::resolve(&self.db, id, "expired", "system", TIMED_OUT).await?;
                self.events.fire(Change::Approvals);
                if mine {
                    return Ok(expired);
                }
                // Alguien decidió justo ahora: vale lo que dijo.
                continue;
            }
            let next = deadline.min(Instant::now() + POLL);
            let _ = tokio::time::timeout_at(next, decided).await;
        }
    }

    pub async fn decide(
        &self,
        id: &str,
        approve: bool,
        user: &AuthUser,
        reason: &str,
    ) -> Result<Approval, ApiError> {
        let failed = |message: String| ApiError::bad_request("decision_failed", message);
        let missing = || failed("Approval request not found.".into());
        let already = |row: Approval| failed(format!("This request was already {}.", row.status));

        let row = store::by_id(&self.db, id).await?.ok_or_else(missing)?;
        if row.status != "pending" {
            return Err(already(row));
        }
        // Rechazar lo propio sí se puede.
        if approve && row.actor_id.as_deref() == Some(&user.id) {
            return Err(failed(
                "You cannot approve your own request (separation of duties).".into(),
            ));
        }
        let status = if approve { "approved" } else { "denied" };
        let mine = store::resolve(&self.db, id, status, &user.email, reason).await?;
        let row = store::by_id(&self.db, id).await?.ok_or_else(missing)?;
        if !mine {
            return Err(already(row));
        }
        self.decided.notify_waiters();
        self.events.fire(Change::Approvals);
        self.audit
            .record(Event {
                category: "access",
                action: format!("mcp.tool.approval_{status}"),
                actor: Some(user),
                resource_type: Some("tool".into()),
                resource_id: Some(row.tool_name.clone()),
                details: json!({
                    "approvalId": id, "server": row.server_name, "tool": row.tool_name,
                    "requestedBy": row.actor_email, "mcpEndpointId": row.mcp_endpoint_id, "reason": reason,
                }),
                ..Event::default()
            })
            .await;
        Ok(row)
    }

    pub async fn pending(&self) -> Result<Vec<Approval>> {
        store::pending(&self.db).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use crate::outbound::Outbound;
    use crate::settings::Settings;

    async fn approvals(db: &Store) -> Arc<Approvals> {
        let settings = Arc::new(Settings::load(db.clone()).await.unwrap());
        let outbound = Arc::new(Outbound::new(settings.clone()));
        let audit = Audit::load(db.clone(), settings, outbound).await.unwrap();
        Arc::new(Approvals::new(db.clone(), Arc::new(audit), Arc::default()))
    }

    fn user(id: &str) -> AuthUser {
        AuthUser {
            id: id.into(),
            email: format!("{id}@b.co"),
            role: "admin".into(),
            ..AuthUser::default()
        }
    }

    fn held<'a>(actor: &'a Actor) -> Held<'a> {
        Held {
            server_id: "s1",
            tool: "borrar",
            endpoint: Some("e1"),
            actor: Some(actor),
            preview: "ñ".repeat(5000),
        }
    }

    #[test]
    fn a_pattern_covers_the_whole_name() {
        for (pattern, text, hit) in [
            ("jira/*", "Jira/create", true),
            ("*delete*", "issue_DELETE_all", true),
            ("*delete*", "a\ndelete", true),
            ("delete", "delete_all", false),
            ("a.b", "axb", false),
            (" pay ", "pay", true),
            ("*", "", true),
        ] {
            assert_eq!(matches(pattern, text), hit, "{pattern} {text}");
        }
    }

    #[tokio::test]
    async fn a_decision_releases_the_call_at_once() {
        for db in stores().await {
            let approvals = approvals(&db).await;
            let actor = Actor::from(&user("ana"));
            for (approve, status) in [(true, "approved"), (false, "denied")] {
                let id = approvals.hold(held(&actor)).await.unwrap();
                assert_eq!(approvals.pending().await.unwrap().len(), 1);
                let waiting = tokio::spawn({
                    let (approvals, id) = (approvals.clone(), id.clone());
                    async move { approvals.wait(&id, Duration::from_secs(60)).await }
                });
                tokio::time::sleep(Duration::from_millis(100)).await;
                let started = Instant::now();
                let row = approvals.decide(&id, approve, &user("beto"), "ok").await;
                assert_eq!(row.unwrap().args_preview.chars().count(), 4000);
                let row = waiting.await.unwrap().unwrap();
                assert!(started.elapsed() < Duration::from_millis(1000));
                assert_eq!(
                    (row.status.as_str(), row.reason.as_deref()),
                    (status, Some("ok"))
                );
                assert_eq!(row.resolved_by.as_deref(), Some("beto@b.co"));
                let again = approvals.decide(&id, true, &user("beto"), "").await;
                let again = again.unwrap_err().message().to_owned();
                assert_eq!(again, format!("This request was already {status}."));
            }
        }
    }

    #[tokio::test]
    async fn nobody_approves_their_own_and_a_late_approval_is_worthless() {
        for db in stores().await {
            let approvals = approvals(&db).await;
            let actor = Actor::from(&user("ana"));
            let id = approvals.hold(held(&actor)).await.unwrap();
            let own = approvals.decide(&id, true, &user("ana"), "").await;
            assert!(own.unwrap_err().message().contains("your own request"));

            let row = approvals.wait(&id, Duration::ZERO).await.unwrap();
            assert_eq!(row.status, "expired");
            let late = approvals.decide(&id, true, &user("beto"), "").await;
            let late = late.unwrap_err().message().to_owned();
            assert_eq!(late, "This request was already expired.");
            assert!(approvals.pending().await.unwrap().is_empty());
            let lost = approvals.wait("otro", Duration::from_secs(9)).await;
            assert_eq!(lost.unwrap().status, "expired");
        }
    }
}
