//! La configuración de la aplicación en marcha. Espejo de `SettingsService`: se guarda en la base, se lee de
//! memoria y se aplica sin reiniciar.

use crate::contracts::settings::AppSettings;
use crate::db::settings::{read, write, Document};
use crate::db::Store;
use crate::outbound::Network;
use anyhow::Result;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::{watch, Mutex};

pub struct Settings {
    db: Store,
    current: watch::Sender<Arc<AppSettings>>,
    /// Un cambio por vez: cada uno parte del resultado del anterior.
    writing: Mutex<()>,
}

/// Lo que guarda la base ya no cumple el contrato: se intenta rescatar sobre los valores por defecto.
fn recover(stored: &str) -> Option<AppSettings> {
    let stored: Value = serde_json::from_str(stored).ok()?;
    AppSettings::default().merged(&stored).ok()
}

/// Lo que se elige en el panel vale enseguida para toda conexión hacia afuera.
impl Network for Settings {
    fn private_allowed(&self) -> bool {
        self.get().security.ssrf_allow_private_networks
    }

    fn blocked(&self, host: &str) -> bool {
        let blocked = &self.get().security.ssrf_blocked_hosts;
        blocked.iter().any(|b| b.eq_ignore_ascii_case(host))
    }
}

impl Settings {
    pub async fn load(db: Store) -> Result<Self> {
        let current = match read(&db, Document::App).await? {
            Some(stored) => recover(&stored).unwrap_or_else(|| {
                tracing::warn!("stored settings failed validation; using the defaults");
                AppSettings::default()
            }),
            None => {
                let defaults = AppSettings::default();
                write(&db, Document::App, &serde_json::to_string(&defaults)?).await?;
                defaults
            }
        };
        Ok(Self {
            db,
            current: watch::Sender::new(Arc::new(current)),
            writing: Mutex::new(()),
        })
    }

    pub fn get(&self) -> Arc<AppSettings> {
        self.current.borrow().clone()
    }

    /// Avisa cada cambio, para lo que tiene que reaccionar en vez de leer en cada pedido.
    pub fn watch(&self) -> watch::Receiver<Arc<AppSettings>> {
        self.current.subscribe()
    }

    /// Suma un cambio parcial. El error de adentro es un dato inválido; el de afuera, una falla de la base.
    pub async fn update(
        &self,
        patch: &Value,
    ) -> Result<Result<Arc<AppSettings>, crate::contracts::schema::Issues>> {
        let _turn = self.writing.lock().await;
        let next = match self.get().merged(patch) {
            Ok(next) => Arc::new(next),
            Err(issues) => return Ok(Err(issues)),
        };
        write(&self.db, Document::App, &serde_json::to_string(&*next)?).await?;
        self.current.send_replace(next.clone());
        tracing::info!("application settings updated");
        Ok(Ok(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use serde_json::json;

    #[tokio::test]
    async fn a_change_is_saved_and_announced() {
        for db in stores().await {
            let settings = Settings::load(db.clone()).await.unwrap();
            let mut changes = settings.watch();
            let patch = json!({ "general": { "instanceName": "Otra" } });
            settings.update(&patch).await.unwrap().unwrap();
            assert!(changes.has_changed().unwrap());
            assert_eq!(changes.borrow_and_update().general.instance_name, "Otra");
            let again = Settings::load(db).await.unwrap();
            assert_eq!(again.get().general.instance_name, "Otra");
        }
    }

    #[tokio::test]
    async fn an_invalid_change_leaves_everything_as_it_was() {
        for db in stores().await {
            let settings = Settings::load(db.clone()).await.unwrap();
            let before = read(&db, Document::App).await.unwrap();
            let patch = json!({ "auth": { "sessionTtlMinutes": 0 } });
            assert!(settings.update(&patch).await.unwrap().is_err());
            assert_eq!(settings.get().auth.session_ttl_minutes, 720);
            assert_eq!(read(&db, Document::App).await.unwrap(), before);
        }
    }

    #[tokio::test]
    async fn a_field_added_later_gets_its_default() {
        for db in stores().await {
            write(
                &db,
                Document::App,
                r#"{"general":{"instanceName":"Vieja"}}"#,
            )
            .await
            .unwrap();
            let settings = Settings::load(db).await.unwrap().get();
            assert_eq!(settings.general.instance_name, "Vieja");
            assert_eq!(settings.mcp.request_timeout_ms, 30_000);
        }
    }

    #[tokio::test]
    async fn damaged_settings_do_not_stop_the_boot() {
        for db in stores().await {
            write(&db, Document::App, "{roto").await.unwrap();
            let settings = Settings::load(db).await.unwrap().get();
            assert_eq!(settings.general.instance_name, "Kravn");
        }
    }
}
