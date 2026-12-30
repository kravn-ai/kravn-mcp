//! Arma los servicios que comparten todas las rutas. Espejo de `services.ts`.

use crate::approvals::Approvals;
use crate::audit::Audit;
use crate::auth::{jwt::Jwt, rate_limit::RateLimiter, service::AuthService, sso::oidc::Oidc};
use crate::cluster::SharedStore;
use crate::config::{secret, Env};
use crate::crypto::Encryptor;
use crate::db::{teams, Store};
use crate::events::Events;
use crate::interpreter::{self, Interpreter};
use crate::logstore::LogStore;
use crate::mcp::registry::{Registry, Tokens};
use crate::metrics::Metrics;
use crate::outbound::Outbound;
use crate::plugins::api::{Host, Live};
use crate::plugins::approval_gate::ApprovalGate;
use crate::plugins::manager::{Code, Loader, Parts, Plugins};
use crate::plugins::native::{self, interpreter::Python};
use crate::settings::Settings;
use crate::usage::Usage;
use anyhow::{bail, Result};
use async_trait::async_trait;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

pub type App = Arc<Services>;

pub struct Services {
    pub env: Env,
    pub db: Store,
    pub settings: Arc<Settings>,
    pub outbound: Arc<Outbound>,
    pub jwt: Arc<Jwt>,
    pub auth: AuthService,
    pub encryptor: Encryptor,
    pub shared: Arc<SharedStore>,
    pub oidc: Oidc,
    pub metrics: Arc<Metrics>,
    pub logins: RateLimiter,
    pub audit: Arc<Audit>,
    pub logs: Arc<LogStore>,
    pub events: Arc<Events>,
    pub approvals: Arc<Approvals>,
    pub usage: Arc<Usage>,
    pub plugins: Arc<Plugins>,
    pub registry: Arc<Registry>,
    /// Los cambios de cuentas que pueden dejar a Kravn sin administradores se hacen de a uno.
    pub admin_changes: Mutex<()>,
    /// Se cancela al apagar: lo que transmite en vivo termina solo, y no demora el cierre.
    pub stopping: CancellationToken,
}

impl Services {
    pub async fn start(env: Env) -> Result<App> {
        let secret = secret::resolve(&env.raw_secret, &env.data_dir)?;
        let db = Store::open(&env.database).await?;
        tracing::info!(db = db.engine(), "schema migrations complete");
        Self::assemble(env, db, &secret).await
    }

    pub async fn assemble(env: Env, db: Store, secret: &str) -> Result<App> {
        let settings = Arc::new(Settings::load(db.clone()).await?);
        let outbound = Outbound::new(settings.clone()).trusting(env.extra_ca.clone());
        let outbound = Arc::new(outbound);
        let jwt = Arc::new(Jwt::new(secret));
        let auth = AuthService::new(db.clone(), settings.clone(), jwt.clone());
        auth.bootstrap(&env.admin_email, &env.admin_password)
            .await?;
        // Los administradores entran a la consola también por su rol: si esto falla, no se corta el arranque.
        if let Err(error) = teams::reconcile_admins(&db).await {
            tracing::error!(error = %format!("{error:#}"), "platform-admin reconciliation failed");
        }
        let shared = Arc::new(SharedStore::default());
        let encryptor = Encryptor::new(secret);
        let audit = Audit::load(db.clone(), settings.clone(), outbound.clone()).await?;
        let audit = Arc::new(audit);
        let (metrics, logs, events) = <(Arc<Metrics>, Arc<LogStore>, Arc<Events>)>::default();
        let approvals = Approvals::new(db.clone(), audit.clone(), events.clone());
        let approvals = Arc::new(approvals);
        let usage = Usage::new(db.clone(), settings.clone(), metrics.clone(), audit.clone());
        let usage = Arc::new(usage);

        let host: Arc<dyn Host> = Arc::new(Live(outbound.clone()));
        let python = Interpreter::new(env.python_dir.clone().unwrap_or_else(interpreter::beside));
        let mut included = vec![Code::Server(Arc::new(Python(python)))];
        included.extend(native::servers(&host));
        included.push(Code::Hook(Arc::new(ApprovalGate::new(approvals.clone()))));
        let parts = Parts {
            inbox: env.plugins_dir.clone(),
            native: included,
            examples: &[],
            loader: Arc::new(NoEngine),
        };
        let plugins = Plugins::new(db.clone(), encryptor.clone(), logs.clone(), parts);
        plugins.scan().await?;
        let plugins = Arc::new(plugins);
        let registry = Arc::new(Registry {
            db: db.clone(),
            crypto: encryptor.clone(),
            settings: settings.clone(),
            outbound: outbound.clone(),
            logs: logs.clone(),
            metrics: metrics.clone(),
            plugins: plugins.clone(),
            tokens: Arc::new(NoEngine),
            events: events.clone(),
            audit: audit.clone(),
            usage: usage.clone(),
            allow_stdio: env.allow_stdio,
            state: Default::default(),
        });
        Ok(Arc::new(Self {
            logins: RateLimiter::new(shared.clone(), "login"),
            encryptor,
            oidc: Oidc::new(outbound.clone()),
            metrics,
            shared,
            audit,
            logs,
            events,
            approvals,
            usage,
            plugins,
            registry,
            admin_changes: Mutex::new(()),
            stopping: CancellationToken::new(),
            env,
            db,
            settings,
            outbound,
            jwt,
            auth,
        }))
    }

    /// Lo que sigue corriendo mientras el gateway atiende.
    pub fn start_background(self: &Arc<Self>) {
        let app = self.clone();
        tokio::spawn(async move {
            if let Err(error) = app.registry.sync_all().await {
                tracing::warn!(error = %format!("{error:#}"), "initial upstream sync failed");
            }
        });
    }

    pub async fn shut_down(&self) {
        self.registry.disconnect_all().await;
        self.db.close().await;
    }
}

/// Lo que todavía no está portado.
struct NoEngine;

#[async_trait]
impl Loader for NoEngine {
    async fn load(&self, _: &str) -> Result<Code> {
        bail!("JavaScript plugins are not available yet.")
    }
}

#[async_trait]
impl Tokens for NoEngine {
    async fn access_token(&self, _: &str) -> Result<String> {
        bail!("OAuth servers are not available yet.")
    }
}
