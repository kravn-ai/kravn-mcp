//! Tokens anulados o ya usados. Espejo de `TokensRepo`.

use super::{is_duplicate, now, Store};
use crate::params;
use anyhow::Result;

const INSERT: &str = "INSERT INTO token_revocations (jti, revoked_at) VALUES (?, ?)";

/// Anula un token. Repetirlo no es un error.
pub async fn revoke(db: &Store, jti: &str) -> Result<()> {
    match db.run(INSERT, params![jti, now()]).await {
        Err(e) if is_duplicate(&e) => Ok(()),
        other => other.map(drop),
    }
}

/// Reclama un token de un solo uso. Es verdadero para un único pedido: la clave primaria rechaza a los que
/// llegan después o a la vez. Una falla de la base también niega.
pub async fn consume(db: &Store, jti: &str) -> bool {
    db.run(INSERT, params![jti, now()]).await.is_ok()
}

pub async fn is_revoked(db: &Store, jti: &str) -> Result<bool> {
    let row = db
        .get(
            "SELECT jti FROM token_revocations WHERE jti = ?",
            params![jti],
        )
        .await?;
    Ok(row.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;

    #[tokio::test]
    async fn a_single_use_token_is_consumed_once() {
        for db in stores().await {
            assert!(consume(&db, "a").await);
            assert!(!consume(&db, "a").await);
            assert!(is_revoked(&db, "a").await.unwrap());
        }
    }

    #[tokio::test]
    async fn revoking_twice_is_fine() {
        for db in stores().await {
            assert!(!is_revoked(&db, "a").await.unwrap());
            revoke(&db, "a").await.unwrap();
            revoke(&db, "a").await.unwrap();
            assert!(is_revoked(&db, "a").await.unwrap());
        }
    }

    #[tokio::test]
    async fn a_broken_database_denies() {
        for db in stores().await {
            db.close().await;
            assert!(!consume(&db, "a").await);
            assert!(is_revoked(&db, "a").await.is_err());
            assert!(revoke(&db, "a").await.is_err());
        }
    }
}
