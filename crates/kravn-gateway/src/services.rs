//! Arma los servicios que comparten todas las rutas. Espejo de `services.ts`.

use crate::audit::Audit;
use crate::auth::upstream_oauth::UpstreamOAuth;
use crate::auth::{jwt::Jwt, rate_limit::RateLimiter, service::AuthService, sso::oidc::Oidc};
use crate::cluster::SharedStore;
use crate::config::{secret, Env};
use crate::crypto::Encryptor;
use crate::db::{teams, Store};
use crate::logstore::LogStore;
use crate::metrics::Metrics;
use crate::outbound::Outbound;
use crate::settings::Settings;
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
    pub shared: Arc<SharedStore>,
    pub oidc: Oidc,
    pub upstream_oauth: UpstreamOAuth,
    pub metrics: Metrics,
    pub logins: RateLimiter,
    pub audit: Audit,
    pub logs: LogStore,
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
        Ok(Arc::new(Self {
            logins: RateLimiter::new(shared.clone(), "login"),
            upstream_oauth: UpstreamOAuth::new(db.clone(), encryptor.clone(), outbound.clone()),
            encryptor,
            oidc: Oidc::new(outbound.clone()),
            metrics: Metrics::default(),
            shared,
            audit: Audit::load(db.clone(), settings.clone(), outbound.clone()).await?,
            logs: LogStore::default(),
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
}
