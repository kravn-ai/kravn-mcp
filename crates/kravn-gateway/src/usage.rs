//! Cuánto se usa por día y hasta dónde se puede. Espejo de `usage/usage.service.ts`.
//!
//! Contar nunca corta un pedido. El tope diario se mira antes de empezar, así que lo que ya está en curso
//! termina.

use crate::audit::{Audit, Event};
use crate::auth::AuthUser;
use crate::db::{endpoints, now, usage as store, users, Store};
use crate::metrics::Metrics;
use crate::settings::Settings;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub struct Usage {
    db: Store,
    settings: Arc<Settings>,
    metrics: Arc<Metrics>,
    audit: Arc<Audit>,
}

/// Se llegó al tope del día, y está puesto que frene. El texto es para quien hizo el pedido.
#[derive(Debug)]
pub struct BudgetExceeded(String);

impl std::fmt::Display for BudgetExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BudgetExceeded {}

/// El día en UTC: todas las réplicas cuentan sobre el mismo.
fn today() -> String {
    now()[..10].to_owned()
}

fn short(id: &str) -> String {
    id.chars().take(64).collect()
}

impl Usage {
    pub fn new(
        db: Store,
        settings: Arc<Settings>,
        metrics: Arc<Metrics>,
        audit: Arc<Audit>,
    ) -> Self {
        Self {
            db,
            settings,
            metrics,
            audit,
        }
    }

    async fn add(&self, scopes: &[(&str, &str)], calls: i64, tokens: (i64, i64)) {
        let day = today();
        for scope in scopes {
            if let Err(error) = store::add(&self.db, &day, *scope, calls, tokens).await {
                tracing::warn!(error = %format!("{error:#}"), "cannot record usage");
            }
        }
    }

    pub async fn count_call(&self, user: Option<&AuthUser>, endpoint: Option<&str>) {
        let mut scopes = vec![("global", "")];
        scopes.extend(user.map(|u| ("user", u.id.as_str())));
        scopes.extend(endpoint.map(|id| ("endpoint", id)));
        self.add(&scopes, 1, (0, 0)).await;
    }

    pub async fn count_tokens(&self, user_id: Option<&str>, model: &str, input: i64, output: i64) {
        let (input, output) = (input.max(0), output.max(0));
        if input == 0 && output == 0 {
            return;
        }
        for (kind, amount) in [("input", input), ("output", output)] {
            if amount > 0 {
                let labels = [kind, model];
                self.metrics.llm_tokens.add(&labels, amount as f64);
            }
        }
        let model = short(model);
        let mut scopes = vec![("global", "")];
        scopes.extend(user_id.map(|id| ("user", id)));
        scopes.extend((!model.is_empty()).then_some(("model", model.as_str())));
        self.add(&scopes, 0, (input, output)).await;
    }

    pub async fn check_calls(&self) -> Result<()> {
        let budget = self.settings.get().governance.daily_call_budget;
        if budget == 0 || self.total().await.calls < budget as i64 {
            return Ok(());
        }
        let message = format!("Daily tool-call budget of {budget} reached.");
        self.exceeded("calls", message).await
    }

    pub async fn check_tokens(&self) -> Result<()> {
        let budget = self.settings.get().governance.daily_token_budget;
        if budget == 0 {
            return Ok(());
        }
        let used = self.total().await;
        if used.input_tokens + used.output_tokens < budget as i64 {
            return Ok(());
        }
        let message = format!("Daily LLM token budget of {budget} reached.");
        self.exceeded("tokens", message).await
    }

    /// Si no se puede leer cuánto se usó, se sigue: el tope cuida un gasto, no un acceso.
    async fn total(&self) -> store::Usage {
        let total = store::total(&self.db, &today()).await;
        total.unwrap_or_else(|error| {
            tracing::warn!(error = %format!("{error:#}"), "cannot read today's usage");
            store::Usage::default()
        })
    }

    async fn exceeded(&self, kind: &str, message: String) -> Result<()> {
        let action = self.settings.get().governance.budget_action.clone();
        let blocks = action == "block";
        self.metrics.budget_blocks.add(&[kind, &action], 1.0);
        self.audit
            .record(Event {
                category: "system",
                action: "governance.budget_exceeded".into(),
                failed: blocks,
                details: json!({ "kind": kind, "action": action, "message": message }),
                ..Event::default()
            })
            .await;
        if blocks {
            return Err(BudgetExceeded(message).into());
        }
        tracing::warn!(
            kind,
            message,
            "cost budget exceeded (warn mode — not blocking)"
        );
        Ok(())
    }

    /// Lo contado hoy, con el correo de cada persona y el nombre de cada endpoint. Los que se borraron quedan
    /// sin nombre.
    pub async fn report(&self) -> Result<Vec<Value>> {
        let rows = store::list(&self.db, &today()).await?;
        let mut names: HashMap<(&str, &str), String> = HashMap::new();
        for row in &rows {
            let name = match row.scope_type.as_str() {
                "user" => users::by_id(&self.db, &row.scope_id).await?.map(|u| {
                    if u.email.is_empty() {
                        u.name
                    } else {
                        u.email
                    }
                }),
                "endpoint" => endpoints::by_id(&self.db, &row.scope_id)
                    .await?
                    .map(|e| e.name),
                _ => None,
            };
            if let Some(name) = name {
                names.insert((&row.scope_type, &row.scope_id), name);
            }
        }
        let rows = rows.iter().map(|row| {
            let mut out = json!(row);
            if let Some(name) = names.get(&(row.scope_type.as_str(), row.scope_id.as_str())) {
                out["name"] = name.as_str().into();
            }
            out
        });
        Ok(rows.collect())
    }
}
