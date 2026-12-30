//! El registro de auditoría. Espejo de `AuditLogRepo`: solo agrega y lee. No hay forma de cambiar ni borrar
//! un evento, a propósito.

use super::{Param, Row, Store};
use crate::params;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub seq: i64,
    pub id: String,
    pub ts: String,
    pub category: String,
    pub action: String,
    pub actor_id: Option<String>,
    pub actor_email: Option<String>,
    pub actor_role: Option<String>,
    pub resource_type: Option<String>,
    pub resource_id: Option<String>,
    pub outcome: String,
    pub ip: Option<String>,
    /// JSON en texto, ya sin secretos.
    pub details: String,
    pub prev_hash: String,
    pub hash: String,
}

fn from_row(row: &Row) -> Result<Record> {
    Ok(Record {
        seq: row.int("seq")?,
        id: row.text("id")?,
        ts: row.text("ts")?,
        category: row.text("category")?,
        action: row.text("action")?,
        actor_id: row.opt_text("actor_id")?,
        actor_email: row.opt_text("actor_email")?,
        actor_role: row.opt_text("actor_role")?,
        resource_type: row.opt_text("resource_type")?,
        resource_id: row.opt_text("resource_id")?,
        outcome: row.text("outcome")?,
        ip: row.opt_text("ip")?,
        details: row.opt_text("details")?.unwrap_or_else(|| "{}".into()),
        prev_hash: row.text("prev_hash")?,
        hash: row.text("hash")?,
    })
}

pub async fn append(db: &Store, r: &Record) -> Result<()> {
    db.run(
        "INSERT INTO audit_log (id, ts, category, action, actor_id, actor_email, actor_role, resource_type,
           resource_id, outcome, ip, details, prev_hash, hash)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            &r.id,
            &r.ts,
            &r.category,
            &r.action,
            r.actor_id.as_deref(),
            r.actor_email.as_deref(),
            r.actor_role.as_deref(),
            r.resource_type.as_deref(),
            r.resource_id.as_deref(),
            &r.outcome,
            r.ip.as_deref(),
            &r.details,
            &r.prev_hash,
            &r.hash
        ],
    )
    .await?;
    Ok(())
}

/// El hash del último evento, para seguir la cadena después de reiniciar.
pub async fn last_hash(db: &Store) -> Result<Option<String>> {
    let row = db
        .get("SELECT hash FROM audit_log ORDER BY seq DESC LIMIT 1", &[])
        .await?;
    row.map(|row| row.text("hash")).transpose()
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub category: Option<String>,
    pub action: Option<String>,
    pub actor: Option<String>,
    /// `Some(false)`: solo los eventos del sistema, que no tienen autor.
    pub has_actor: Option<bool>,
    pub resource_type: Option<String>,
    pub resource: Option<String>,
    pub outcome: Option<String>,
    /// Desde esa hora, incluida.
    pub from: Option<String>,
    /// Hasta esa hora, sin incluirla.
    pub to: Option<String>,
}

impl Filter {
    /// Los valores van siempre como parámetros, nunca dentro del SQL.
    fn conditions(&self) -> (String, Vec<Param>) {
        let mut sql: Vec<&str> = Vec::new();
        let mut params: Vec<Param> = Vec::new();
        for (condition, value) in [
            ("category = ?", &self.category),
            ("outcome = ?", &self.outcome),
            ("resource_type = ?", &self.resource_type),
            ("ts >= ?", &self.from),
            ("ts < ?", &self.to),
        ] {
            if let Some(value) = value {
                sql.push(condition);
                params.push(value.into());
            }
        }
        // LOWER y ESCAPE: así busca igual en los dos motores, y un `%` escrito por el usuario es un `%`.
        for (condition, value) in [
            ("LOWER(action) LIKE ? ESCAPE '!'", &self.action),
            ("LOWER(resource_id) LIKE ? ESCAPE '!'", &self.resource),
            (
                "(LOWER(actor_email) LIKE ? ESCAPE '!' OR LOWER(actor_id) LIKE ? ESCAPE '!')",
                &self.actor,
            ),
        ] {
            if let Some(value) = value {
                sql.push(condition);
                let pattern = Param::Text(contains(value));
                params.extend(vec![pattern; condition.matches('?').count()]);
            }
        }
        match self.has_actor {
            Some(true) => sql.push("actor_id IS NOT NULL"),
            Some(false) => sql.push("actor_id IS NULL"),
            None => {}
        }
        let sql = if sql.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", sql.join(" AND "))
        };
        (sql, params)
    }
}

fn contains(text: &str) -> String {
    let mut out = String::from("%");
    for c in text.to_lowercase().chars() {
        if matches!(c, '!' | '%' | '_') {
            out.push('!');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// Una página de eventos, del más nuevo al más viejo.
pub async fn search(db: &Store, filter: &Filter, limit: u32, offset: u64) -> Result<Vec<Record>> {
    let (conditions, mut params) = filter.conditions();
    params.extend([
        Param::Int(limit.into()),
        Param::Int(offset.min(i64::MAX as u64) as i64),
    ]);
    let sql = format!("SELECT * FROM audit_log{conditions} ORDER BY seq DESC LIMIT ? OFFSET ?");
    let rows = db.all(&sql, &params).await?;
    rows.iter().map(from_row).collect()
}

/// Cuántos eventos cumplen el filtro.
pub async fn count(db: &Store, filter: &Filter) -> Result<i64> {
    let (conditions, params) = filter.conditions();
    let sql = format!("SELECT COUNT(*) AS n FROM audit_log{conditions}");
    let row = db.get(&sql, &params).await?;
    row.map_or(Ok(0), |row| row.int("n"))
}

/// Las categorías y los tipos de recurso que hay, para no ofrecer filtros que no encuentran nada.
pub async fn facets(db: &Store) -> Result<(Vec<String>, Vec<String>)> {
    let categories = db
        .all(
            "SELECT DISTINCT category AS v FROM audit_log ORDER BY category",
            &[],
        )
        .await?;
    let types = db
        .all(
            "SELECT DISTINCT resource_type AS v FROM audit_log WHERE resource_type IS NOT NULL ORDER BY resource_type",
            &[],
        )
        .await?;
    let texts = |rows: Vec<Row>| -> Result<Vec<String>> {
        let all: Result<Vec<_>> = rows.iter().map(|row| row.text("v")).collect();
        Ok(all?.into_iter().filter(|v| !v.is_empty()).collect())
    };
    Ok((texts(categories)?, texts(types)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;

    async fn event(db: &Store, id: &str, action: &str, actor: Option<&str>, ts: &str) {
        let record = Record {
            id: id.into(),
            ts: ts.into(),
            category: "config".into(),
            action: action.into(),
            actor_id: actor.map(str::to_owned),
            actor_email: actor.map(|a| format!("{a}@B.co")),
            resource_type: actor.map(|_| "users".into()),
            outcome: "success".into(),
            hash: format!("h{id}"),
            ..Record::default()
        };
        append(db, &record).await.unwrap();
    }

    async fn ids(db: &Store, filter: Filter) -> Vec<String> {
        let found = search(db, &filter, 100, 0).await.unwrap();
        assert_eq!(count(db, &filter).await.unwrap(), found.len() as i64);
        found.into_iter().map(|r| r.id).collect()
    }

    #[tokio::test]
    async fn each_filter_finds_its_events_newest_first() {
        for db in stores().await {
            event(
                &db,
                "1",
                "PUT /api/a_b",
                Some("Ana"),
                "2026-01-01T10:00:00.000Z",
            )
            .await;
            event(
                &db,
                "2",
                "PUT /api/axb",
                Some("Beto"),
                "2026-01-02T00:00:00.000Z",
            )
            .await;
            event(&db, "3", "tool.changed", None, "2026-01-03T10:00:00.000Z").await;
            assert_eq!(ids(&db, Filter::default()).await, ["3", "2", "1"]);
            let text = |t: &str| Some(t.to_owned());
            // El guion bajo se busca tal cual: no es un comodín.
            let action = Filter {
                action: text("A_B"),
                ..Filter::default()
            };
            assert_eq!(ids(&db, action).await, ["1"]);
            let actor = Filter {
                actor: text("ana@b"),
                ..Filter::default()
            };
            assert_eq!(ids(&db, actor).await, ["1"]);
            let system = Filter {
                has_actor: Some(false),
                ..Filter::default()
            };
            assert_eq!(ids(&db, system).await, ["3"]);
            let range = Filter {
                from: text("2026-01-01T00:00:00.000Z"),
                to: text("2026-01-02T00:00:00.000Z"),
                ..Filter::default()
            };
            assert_eq!(ids(&db, range).await, ["1"]);
            let injected = Filter {
                category: text("' OR 1=1 --"),
                ..Filter::default()
            };
            assert!(ids(&db, injected).await.is_empty());
            assert_eq!(last_hash(&db).await.unwrap().as_deref(), Some("h3"));
            let (categories, types) = facets(&db).await.unwrap();
            assert_eq!(
                (categories, types),
                (vec!["config".into()], vec!["users".into()])
            );
            let page = search(&db, &Filter::default(), 1, 1).await.unwrap();
            assert_eq!(page[0].id, "2");
        }
    }
}
