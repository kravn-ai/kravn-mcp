//! Arma los servicios que comparten todas las rutas. Espejo de `services.ts`.

use crate::approvals::Approvals;
use crate::audit::Audit;
use crate::auth::upstream_oauth::UpstreamOAuth;
use crate::auth::{jwt::Jwt, rate_limit::RateLimiter, service::AuthService, sso::oidc::Oidc};
use crate::automations::runner;
use crate::cluster::SharedStore;
use crate::config::{secret, Env};
use crate::crypto::{kms, Encryptor};
use crate::db::{teams, Store};
use crate::events::Events;
use crate::interpreter::{self, Interpreter};
use crate::llm::Models;
use crate::logstore::LogStore;
use crate::mcp::registry::Registry;
use crate::metrics::Metrics;
use crate::outbound::Outbound;
use crate::plugins::api::{Host, Live};
use crate::plugins::approval_gate::ApprovalGate;
use crate::plugins::engine::{self, Engine};
use crate::plugins::manager::{Code, Parts, Plugins};
use crate::plugins::native::{self, interpreter::Python};
use crate::plugins::native_hooks;
use crate::settings::Settings;
use crate::usage::Usage;
use anyhow::Result;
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
    pub models: Models,
    pub shared: Arc<SharedStore>,
    pub oidc: Oidc,
    pub upstream_oauth: Arc<UpstreamOAuth>,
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
        let shared = SharedStore::open(env.redis.clone(), env.extra_ca.as_deref()).await?;
        let shared = Arc::new(shared);
        let encryptor = kms::encryptor(env.kms.as_ref(), secret, &db, &outbound).await?;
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
        included.extend(native_hooks::all(&logs, secret));
        let models = Models::new(host.clone(), encryptor.clone());
        let engine = Engine::new(host, logs.clone(), engine::Limits::default());
        let parts = Parts {
            inbox: env.plugins_dir.clone(),
            native: included,
            examples: engine::EXAMPLES,
            loader: Arc::new(engine),
        };
        let plugins = Plugins::new(db.clone(), encryptor.clone(), logs.clone(), parts);
        plugins.scan().await?;
        let plugins = Arc::new(plugins);
        let upstream_oauth = UpstreamOAuth::new(db.clone(), encryptor.clone(), outbound.clone());
        let upstream_oauth = Arc::new(upstream_oauth);
        let registry = Arc::new(Registry {
            db: db.clone(),
            crypto: encryptor.clone(),
            settings: settings.clone(),
            outbound: outbound.clone(),
            logs: logs.clone(),
            metrics: metrics.clone(),
            plugins: plugins.clone(),
            oauth: upstream_oauth.clone(),
            events: events.clone(),
            audit: audit.clone(),
            usage: usage.clone(),
            allow_stdio: env.allow_stdio,
            state: Default::default(),
        });
        Ok(Arc::new(Self {
            logins: RateLimiter::new(shared.clone(), "login"),
            encryptor,
            models,
            oidc: Oidc::new(outbound.clone()),
            upstream_oauth,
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
        if self.env.role.serves_chat() {
            tokio::spawn(runner::schedule(self.clone()));
        }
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
