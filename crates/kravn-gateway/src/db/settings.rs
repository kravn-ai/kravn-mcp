//! Las configuraciones guardadas, cada una como un JSON en su fila. Espejo de `SettingsRepo` y
//! `AuthConfigRepo`.

use super::{now, Store};
use crate::params;
use anyhow::Result;

/// Las de ingreso y las del directorio van aparte porque llevan secretos: así nunca salen por
/// `/api/settings`.
#[derive(Debug, Clone, Copy)]
pub enum Document {
    App,
    Auth,
    Scim,
}

impl Document {
    fn id(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Auth => "auth",
            Self::Scim => "scim",
        }
    }
}

pub async fn read(db: &Store, document: Document) -> Result<Option<String>> {
    db.get(
        "SELECT data FROM settings WHERE id = ?",
        params![document.id()],
    )
    .await?
    .map(|row| row.text("data"))
    .transpose()
}

pub async fn write(db: &Store, document: Document, data: &str) -> Result<()> {
    db.run(
        "INSERT INTO settings (id, data, updated_at) VALUES (?, ?, ?)
         ON CONFLICT (id) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
        params![document.id(), data, now()],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;

    #[tokio::test]
    async fn each_document_is_written_over_without_touching_the_other() {
        for db in stores().await {
            assert_eq!(read(&db, Document::App).await.unwrap(), None);
            write(&db, Document::App, "1").await.unwrap();
            write(&db, Document::Auth, "secreto").await.unwrap();
            write(&db, Document::App, "2").await.unwrap();
            let app = read(&db, Document::App).await.unwrap();
            assert_eq!(app.as_deref(), Some("2"));
            let auth = read(&db, Document::Auth).await.unwrap();
            assert_eq!(auth.as_deref(), Some("secreto"));
        }
    }
}
