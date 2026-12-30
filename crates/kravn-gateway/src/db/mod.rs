//! Acceso a la base. Los repositorios escriben un solo SQL, con `?`, que corre igual en SQLite y
//! PostgreSQL. Espejo de `db/store.ts` y `db/knex.ts`.

pub mod a2a;
pub mod agents;
pub mod approvals;
pub mod attachments;
pub mod audit;
pub mod automations;
pub mod catalog;
pub mod conversations;
pub mod endpoints;
pub mod fingerprints;
pub mod llm;
pub mod memory;
pub mod oauth;
pub mod pipeline;
pub mod plugins;
pub mod projects;
pub mod prompts;
pub mod server_oauth;
pub mod servers;
pub mod sessions;
pub mod settings;
pub mod teams;
pub mod tokens;
pub mod usage;
pub mod user_prompts;
pub mod users;

use crate::config::Database;
use crate::crypto::slugify;
use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgArguments, PgConnectOptions, PgPool, PgPoolOptions, PgRow};
use sqlx::query::Query;
use sqlx::sqlite::{
    SqliteArguments, SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
    SqliteRow, SqliteSynchronous,
};
use sqlx::{AssertSqlSafe, Postgres, Row as _, Sqlite};
use std::str::FromStr;
use std::time::Duration;

static SQLITE: Migrator = sqlx::migrate!("migrations/sqlite");
static POSTGRES: Migrator = sqlx::migrate!("migrations/postgres");

const MAX_CONNECTIONS: u32 = 10;

/// Un valor para un `?`.
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Null,
    Int(i64),
    Bool(bool),
    Text(String),
}

impl From<i64> for Param {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}
impl From<bool> for Param {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}
impl From<&str> for Param {
    fn from(v: &str) -> Self {
        Self::Text(v.to_owned())
    }
}
impl From<&String> for Param {
    fn from(v: &String) -> Self {
        Self::Text(v.clone())
    }
}
impl From<String> for Param {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}
impl<T: Into<Param>> From<Option<T>> for Param {
    fn from(v: Option<T>) -> Self {
        v.map_or(Self::Null, Into::into)
    }
}

/// `params![a, b]`: los valores de los `?`, en orden.
#[macro_export]
macro_rules! params {
    ($($value:expr),* $(,)?) => { &[$($crate::db::Param::from($value)),*][..] };
}

/// Un cambio de los que `Store::batch` hace juntos.
pub struct Change<'a> {
    pub sql: &'a str,
    pub params: Vec<Param>,
    pub must_match: bool,
}

impl<'a> Change<'a> {
    pub fn new(sql: &'a str, params: &[Param]) -> Self {
        Self {
            sql,
            params: params.to_vec(),
            must_match: false,
        }
    }
}

/// Una fila de cualquiera de los dos motores.
pub enum Row {
    Sqlite(SqliteRow),
    Postgres(PgRow),
}

impl Row {
    /// Vacío si la columna es nula.
    pub fn text(&self, column: &str) -> Result<String> {
        Ok(self.opt_text(column)?.unwrap_or_default())
    }

    pub fn opt_text(&self, column: &str) -> Result<Option<String>> {
        Ok(match self {
            Self::Sqlite(row) => row.try_get(column)?,
            Self::Postgres(row) => row.try_get(column)?,
        })
    }

    /// Una columna con JSON adentro. Vacía es el valor vacío de su tipo.
    pub fn json<T: DeserializeOwned + Default>(&self, column: &str) -> Result<T> {
        match self.opt_text(column)? {
            Some(text) if !text.is_empty() => serde_json::from_str(&text)
                .with_context(|| format!("column {column} does not hold the expected JSON")),
            _ => Ok(T::default()),
        }
    }

    /// Enteros de cualquier tamaño: en PostgreSQL hay columnas de 32 bits y cuentas de 64.
    pub fn int(&self, column: &str) -> Result<i64> {
        Ok(match self {
            Self::Sqlite(row) => row.try_get::<Option<i64>, _>(column)?,
            Self::Postgres(row) => row.try_get::<Option<i64>, _>(column).or_else(|_| {
                row.try_get::<Option<i32>, _>(column)
                    .map(|v| v.map(i64::from))
            })?,
        }
        .unwrap_or(0))
    }

    /// Algunas banderas son enteros y otras booleanos de PostgreSQL.
    pub fn flag(&self, column: &str) -> Result<bool> {
        let native = match self {
            Self::Sqlite(row) => row.try_get::<Option<bool>, _>(column),
            Self::Postgres(row) => row.try_get::<Option<bool>, _>(column),
        };
        match native {
            Ok(value) => Ok(value.unwrap_or(false)),
            Err(_) => Ok(self.int(column)? != 0),
        }
    }
}

/// `datos`, `datos-2`, `datos-3`… hasta uno que no tenga otra fila de la tabla. `own` es la que se está
/// cambiando.
pub async fn free_slug(
    db: &Store,
    table: &'static str,
    name: &str,
    own: Option<&str>,
) -> Result<String> {
    let base = slugify(name);
    let sql = format!("SELECT id FROM {table} WHERE slug = ? AND id <> ?");
    let mut slug = base.clone();
    let mut n = 1;
    while db
        .get(&sql, params![&slug, own.unwrap_or_default()])
        .await?
        .is_some()
    {
        n += 1;
        slug = format!("{base}-{n}");
    }
    Ok(slug)
}

/// Un valor repetido en una columna única. Los repositorios lo distinguen de una falla de la base.
pub fn is_duplicate(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<sqlx::Error>()
        .and_then(sqlx::Error::as_database_error)
        .is_some_and(|e| e.is_unique_violation())
}

#[derive(Clone)]
pub enum Store {
    Sqlite(SqlitePool),
    Postgres(PgPool),
}

impl Store {
    /// Conecta y deja las tablas al día.
    pub async fn open(database: &Database) -> Result<Self> {
        match database {
            Database::Sqlite { file } => {
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("cannot create {}", parent.display()))?;
                }
                let options = SqliteConnectOptions::new()
                    .filename(file)
                    .create_if_missing(true)
                    .journal_mode(SqliteJournalMode::Wal)
                    .synchronous(SqliteSynchronous::Normal)
                    .foreign_keys(true)
                    .busy_timeout(Duration::from_secs(5));
                let pool = SqlitePoolOptions::new()
                    .max_connections(MAX_CONNECTIONS)
                    .connect_with(options)
                    .await
                    .with_context(|| format!("cannot open {}", file.display()))?;
                SQLITE.run(&pool).await.context("schema migration failed")?;
                Self::Sqlite(pool).filled().await
            }
            Database::Postgres { url, schema } => {
                // El error de una URL inválida puede repetirla entera, con la contraseña: no se encadena.
                let mut options = PgConnectOptions::from_str(url)
                    .map_err(|_| anyhow::anyhow!("DATABASE_URL is not a valid postgres:// URL"))?;
                if let Some(schema) = schema {
                    options = options.options([("search_path", schema)]);
                }
                let pool = PgPoolOptions::new()
                    .max_connections(MAX_CONNECTIONS)
                    .connect_with(options)
                    .await
                    .context("cannot connect to PostgreSQL")?;
                if let Some(schema) = schema {
                    create_schema(&pool, schema)
                        .await
                        .context("cannot create KRAVN_DB_SCHEMA")?;
                }
                POSTGRES
                    .run(&pool)
                    .await
                    .context("schema migration failed")?;
                Self::Postgres(pool).filled().await
            }
        }
    }

    /// Completa lo que una migración en SQL no puede calcular.
    async fn filled(self) -> Result<Self> {
        let done = fingerprints::identify(&self).await;
        done.context("schema migration failed")?;
        Ok(self)
    }

    pub fn engine(&self) -> &'static str {
        match self {
            Self::Sqlite(_) => "sqlite",
            Self::Postgres(_) => "pg",
        }
    }

    /// Devuelve cuántas filas cambió.
    pub async fn run(&self, sql: &str, params: &[Param]) -> Result<u64> {
        Ok(match self {
            Self::Sqlite(pool) => bind_sqlite(sql, params)
                .execute(pool)
                .await?
                .rows_affected(),
            Self::Postgres(pool) => {
                let sql = numbered(sql, params);
                bind_postgres(&sql, params)
                    .execute(pool)
                    .await?
                    .rows_affected()
            }
        })
    }

    /// Hace varios cambios juntos: quedan todos o ninguno. Si uno marcado con `must_match` no encuentra su
    /// fila, no se hace nada y devuelve `false`: otro la cambió antes, y hay que volver a leer.
    pub async fn batch(&self, changes: &[Change<'_>]) -> Result<bool> {
        match self {
            Self::Sqlite(pool) => {
                let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                for change in changes {
                    let done = bind_sqlite(change.sql, &change.params)
                        .execute(&mut *tx)
                        .await?;
                    if change.must_match && done.rows_affected() == 0 {
                        return Ok(false);
                    }
                }
                tx.commit().await?;
            }
            Self::Postgres(pool) => {
                let mut tx = pool.begin().await?;
                for change in changes {
                    let sql = numbered(change.sql, &change.params);
                    let done = bind_postgres(&sql, &change.params)
                        .execute(&mut *tx)
                        .await?;
                    if change.must_match && done.rows_affected() == 0 {
                        return Ok(false);
                    }
                }
                tx.commit().await?;
            }
        }
        Ok(true)
    }

    pub async fn get(&self, sql: &str, params: &[Param]) -> Result<Option<Row>> {
        Ok(match self {
            Self::Sqlite(pool) => bind_sqlite(sql, params)
                .fetch_optional(pool)
                .await?
                .map(Row::Sqlite),
            Self::Postgres(pool) => {
                let sql = numbered(sql, params);
                bind_postgres(&sql, params)
                    .fetch_optional(pool)
                    .await?
                    .map(Row::Postgres)
            }
        })
    }

    pub async fn all(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>> {
        Ok(match self {
            Self::Sqlite(pool) => {
                let rows = bind_sqlite(sql, params).fetch_all(pool).await?;
                rows.into_iter().map(Row::Sqlite).collect()
            }
            Self::Postgres(pool) => {
                let sql = numbered(sql, params);
                let rows = bind_postgres(&sql, params).fetch_all(pool).await?;
                rows.into_iter().map(Row::Postgres).collect()
            }
        })
    }

    /// Cambia las columnas dadas de una fila, y su `updated_at`. Sin columnas no hace nada. La tabla y los
    /// nombres de columna son del código, nunca de un pedido.
    pub async fn update(
        &self,
        table: &'static str,
        id: &str,
        mut changes: Vec<(&'static str, Param)>,
    ) -> Result<()> {
        if !changes.is_empty() {
            changes.push(("updated_at", now().into()));
        }
        self.update_where(table, changes, "id = ?", &[id.into()])
            .await?;
        Ok(())
    }

    /// Lo mismo, en las filas que cumplen una condición y sin tocar `updated_at`. Devuelve cuántas cambió.
    pub async fn update_where(
        &self,
        table: &'static str,
        changes: Vec<(&'static str, Param)>,
        condition: &str,
        values: &[Param],
    ) -> Result<u64> {
        if changes.is_empty() {
            return Ok(0);
        }
        let (columns, mut params): (Vec<_>, Vec<_>) = changes.into_iter().unzip();
        let columns: Vec<String> = columns.iter().map(|c| format!("{c} = ?")).collect();
        params.extend_from_slice(values);
        let sql = format!(
            "UPDATE {table} SET {} WHERE {condition}",
            columns.join(", ")
        );
        self.run(&sql, &params).await
    }

    pub async fn close(&self) {
        match self {
            Self::Sqlite(pool) => pool.close().await,
            Self::Postgres(pool) => pool.close().await,
        }
    }
}

/// `IF NOT EXISTS` no alcanza: pide permiso para crear aunque ya exista, y a la cuenta de la aplicación le suelen dar
/// solo su esquema.
async fn create_schema(pool: &PgPool, schema: &str) -> Result<()> {
    let known = sqlx::query("SELECT 1 FROM pg_namespace WHERE nspname = $1");
    if known.bind(schema).fetch_optional(pool).await?.is_none() {
        // `schema` ya pasó por el filtro de identificadores de `config`.
        let sql = format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\"");
        sqlx::query(AssertSqlSafe(sql)).execute(pool).await?;
    }
    Ok(())
}

// Lo que viene de afuera va siempre en los parámetros: el SQL lo escribe solo este programa.

fn bind_sqlite(sql: &str, params: &[Param]) -> Query<'static, Sqlite, SqliteArguments> {
    let query = sqlx::query(AssertSqlSafe(sql.to_owned()));
    params.iter().fold(query, |q, p| match p {
        Param::Null => q.bind(None::<String>),
        Param::Int(v) => q.bind(*v),
        Param::Bool(v) => q.bind(*v),
        Param::Text(v) => q.bind(v.clone()),
    })
}

fn bind_postgres(sql: &str, params: &[Param]) -> Query<'static, Postgres, PgArguments> {
    let query = sqlx::query(AssertSqlSafe(sql.to_owned()));
    params.iter().fold(query, |q, p| match p {
        // Va escrito en el SQL: ver `numbered`.
        Param::Null => q,
        Param::Int(v) => q.bind(*v),
        Param::Bool(v) => q.bind(*v),
        Param::Text(v) => q.bind(v.clone()),
    })
}

/// Pasa los `?` a `$1, $2…`. Un nulo se escribe `NULL`: un parámetro nulo necesitaría el tipo de la columna.
/// Los `?` dentro de un texto entre comillas no se tocan.
fn numbered(sql: &str, params: &[Param]) -> String {
    let mut out = String::with_capacity(sql.len() + params.len() * 2);
    let (mut next, mut bound, mut quoted) = (0, 0, false);
    for c in sql.chars() {
        match c {
            '\'' => {
                quoted = !quoted;
                out.push(c);
            }
            '?' if !quoted => {
                if params.get(next) == Some(&Param::Null) {
                    out.push_str("NULL");
                } else {
                    bound += 1;
                    out.push_str(&format!("${bound}"));
                }
                next += 1;
            }
            _ => out.push(c),
        }
    }
    out
}

/// La hora como la escribe `toISOString()`: UTC, con milisegundos. Las fechas se guardan como texto y se
/// comparan como texto, así que el formato no puede variar.
pub fn timestamp(at: time::OffsetDateTime) -> String {
    const FORMAT: &[time::format_description::BorrowedFormatItem<'_>] = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    );
    // Al borde del año 9999 el cambio a UTC no entra en el calendario: queda la hora sin convertir.
    at.checked_to_offset(time::UtcOffset::UTC)
        .unwrap_or(at)
        .format(FORMAT)
        .expect("la fecha entra en el formato")
}

pub fn now() -> String {
    timestamp(time::OffsetDateTime::now_utc())
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// Una base por prueba. SQLite en memoria siempre; y PostgreSQL, en un esquema propio, si
    /// `KRAVN_TEST_POSTGRES` trae la dirección de un servidor de pruebas.
    pub async fn stores() -> Vec<Store> {
        let options = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        // Una sola conexión: en memoria, cada conexión es una base distinta.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await
            .unwrap();
        SQLITE.run(&pool).await.unwrap();
        let mut out = vec![Store::Sqlite(pool)];
        if let Ok(url) = std::env::var("KRAVN_TEST_POSTGRES") {
            let schema = Some(format!("t_{}", crate::crypto::new_id()));
            let store = Store::open(&Database::Postgres { url, schema }).await;
            out.push(store.unwrap());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_numbered_and_nulls_written_out() {
        let params = params!["a", None::<&str>, 3_i64];
        assert_eq!(
            numbered("SET a = ?, b = ? WHERE c = ? AND d = '?'", params),
            "SET a = $1, b = NULL WHERE c = $2 AND d = '?'"
        );
    }

    #[test]
    fn dates_are_written_like_javascript() {
        let at = time::macros::datetime!(2026-01-02 03:04:05.6 -3);
        assert_eq!(timestamp(at), "2026-01-02T06:04:05.600Z");
    }

    #[tokio::test]
    async fn an_account_that_only_owns_its_schema_is_enough() {
        let Ok(url) = std::env::var("KRAVN_TEST_POSTGRES") else {
            return;
        };
        let admin = PgPool::connect(&url).await.unwrap();
        let name = format!("t_{}", crate::crypto::new_id());
        for sql in [
            format!("CREATE ROLE {name} LOGIN PASSWORD 'clave'"),
            format!("CREATE SCHEMA {name} AUTHORIZATION {name}"),
        ] {
            sqlx::query(AssertSqlSafe(sql))
                .execute(&admin)
                .await
                .unwrap();
        }
        let mut url = url::Url::parse(&url).unwrap();
        url.set_username(&name).unwrap();
        url.set_password(Some("clave")).unwrap();
        let (url, schema) = (url.to_string(), Some(name.clone()));
        let store = Store::open(&Database::Postgres { url, schema }).await;
        store.unwrap().close().await;
        for sql in [
            format!("DROP SCHEMA {name} CASCADE"),
            format!("DROP ROLE {name}"),
        ] {
            sqlx::query(AssertSqlSafe(sql))
                .execute(&admin)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn every_value_survives_the_round_trip() {
        for store in testing::stores().await {
            store
                .run(
                    "INSERT INTO sessions (jti, user_id, created_at, last_seen_at, expires_at, revoked, ip, user_agent)
                     VALUES (?,?,?,?,?,?,?,?)",
                    params!["j", "u", "a", "b", "c", 1_i64, None::<&str>, "ñ '?' 😀"],
                )
                .await
                .unwrap();
            let row = store
                .get("SELECT * FROM sessions WHERE jti = ?", params!["j"])
                .await
                .unwrap()
                .unwrap();
            assert!(row.flag("revoked").unwrap());
            assert_eq!(row.opt_text("ip").unwrap(), None);
            assert_eq!(row.text("ip").unwrap(), "");
            assert_eq!(row.text("user_agent").unwrap(), "ñ '?' 😀");
            let count = store
                .get("SELECT COUNT(*) AS c FROM sessions", &[])
                .await
                .unwrap()
                .unwrap();
            assert_eq!(count.int("c").unwrap(), 1);
        }
    }

    #[tokio::test]
    async fn a_native_boolean_reads_like_a_flag() {
        for store in testing::stores().await {
            store
                .run(
                    "INSERT INTO chat_automation_deliveries (id, automation_id, user_id, received_at, outcome, truncated)
                     VALUES (?,?,?,?,?,?)",
                    params!["d", "a", "u", "t", "ok", true],
                )
                .await
                .unwrap();
            let row = store
                .get("SELECT truncated FROM chat_automation_deliveries", &[])
                .await
                .unwrap()
                .unwrap();
            assert!(row.flag("truncated").unwrap());
        }
    }

    #[tokio::test]
    async fn opening_twice_keeps_the_data() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/k.sqlite");
        let database = Database::Sqlite { file };
        let store = Store::open(&database).await.unwrap();
        store
            .run(
                "INSERT INTO settings (id, data, updated_at) VALUES (?,?,?)",
                params!["app", "{}", "t"],
            )
            .await
            .unwrap();
        // Como la que deja el TS: sin el identificador de la herramienta.
        let old = "INSERT INTO tool_fingerprints (id, server_id, tool_name, approved_hash, approved_at, approved_by,
                     first_seen_at, updated_at) VALUES ('fp_1','s1','read_file','h','t','ana','t','t')";
        store.run(old, &[]).await.unwrap();
        store.close().await;
        let store = Store::open(&database).await.unwrap();
        let known = fingerprints::by_id(&store, "fp_1").await.unwrap().unwrap();
        assert_eq!(known.tool_id.as_deref(), Some("tl_s1_read-file"));
        assert_eq!(
            store
                .all("SELECT * FROM settings", &[])
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn a_repeated_key_is_told_apart_from_other_failures() {
        for store in testing::stores().await {
            let insert = "INSERT INTO token_revocations (jti, revoked_at) VALUES (?, ?)";
            store.run(insert, params!["a", "t"]).await.unwrap();
            let repeated = store.run(insert, params!["a", "t"]).await.unwrap_err();
            assert!(is_duplicate(&repeated));
            let broken = store.run("INSERT INTO no_existe VALUES (1)", &[]).await;
            assert!(!is_duplicate(&broken.unwrap_err()));
        }
    }
}
