//! Arma los servicios que comparten todas las rutas. Espejo de `services.ts`.

use crate::auth::{jwt::Jwt, rate_limit::RateLimiter, service::AuthService};
use crate::cluster::SharedStore;
use crate::config::{secret, Env};
use crate::db::{teams, Store};
use crate::settings::Settings;
use anyhow::Result;
use std::sync::Arc;

pub type App = Arc<Services>;

pub struct Services {
    pub env: Env,
    pub db: Store,
    pub settings: Arc<Settings>,
    pub jwt: Arc<Jwt>,
    pub auth: AuthService,
    pub logins: RateLimiter,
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
        let jwt = Arc::new(Jwt::new(secret));
        let auth = AuthService::new(db.clone(), settings.clone(), jwt.clone());
        auth.bootstrap(&env.admin_email, &env.admin_password)
            .await?;
        // Los administradores entran a la consola también por su rol: si esto falla, no se corta el arranque.
        if let Err(error) = teams::reconcile_admins(&db).await {
            tracing::error!(error = %format!("{error:#}"), "platform-admin reconciliation failed");
        }
        let shared = Arc::new(SharedStore::default());
        Ok(Arc::new(Self {
            logins: RateLimiter::new(shared, "login"),
            env,
            db,
            settings,
            jwt,
            auth,
        }))
    }
}
