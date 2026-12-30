//! `DATABASE_URL`: qué base se usa.

use anyhow::{bail, Result};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Database {
    /// Embebida, en un archivo. La que se usa sin configurar nada.
    Sqlite {
        file: PathBuf,
    },
    Postgres {
        url: String,
        schema: Option<String>,
    },
}

impl Database {
    /// Vacía es SQLite en `<dataDir>/kravn.sqlite`. Acepta también las formas `dialecto+driver://` de
    /// SQLAlchemy y una ruta suelta a un archivo SQLite.
    pub fn resolve(url: &str, schema: &str, data_dir: &Path) -> Result<Self> {
        static SCHEME: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^([a-z][a-z0-9.-]*)(\+\w+)?://(.*)$").unwrap());
        let schema = schema_name(schema)?;
        let url = url.trim();
        let file = |path: &str| -> Result<Self> {
            Ok(Self::Sqlite {
                file: std::path::absolute(path)?,
            })
        };
        let default_file = data_dir.join("kravn.sqlite");
        if url.is_empty() {
            return Ok(Self::Sqlite { file: default_file });
        }
        let Some(parts) = SCHEME.captures(url) else {
            return file(url);
        };
        let rest = &parts[3];
        match parts[1].to_lowercase().as_str() {
            "postgres" | "postgresql" => Ok(Self::Postgres {
                url: format!("postgres://{rest}"),
                schema,
            }),
            "sqlite" | "file" if rest.is_empty() => Ok(Self::Sqlite { file: default_file }),
            "sqlite" | "file" => file(rest),
            other @ ("mysql" | "mariadb" | "sqlserver" | "mssql") => bail!(
                "DATABASE_URL uses {other}://, which the Rust version does not support yet. Use postgres:// or sqlite://"
            ),
            other => bail!("Unsupported DATABASE_URL scheme \"{other}://\". Use postgres:// or sqlite://"),
        }
    }
}

/// El nombre entra en el SQL que crea el esquema, así que solo puede ser un identificador simple.
fn schema_name(value: &str) -> Result<Option<String>> {
    let name = value.trim();
    if name.is_empty() {
        return Ok(None);
    }
    let valid = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    if !valid {
        bail!("KRAVN_DB_SCHEMA must be a simple identifier [A-Za-z0-9_] (got: {value:?})");
    }
    Ok(Some(name.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(url: &str) -> Result<Database> {
        Database::resolve(url, "", Path::new("/datos"))
    }
    fn sqlite(file: &str) -> Database {
        Database::Sqlite { file: file.into() }
    }

    #[test]
    fn empty_is_the_embedded_sqlite() {
        assert_eq!(resolve("  ").unwrap(), sqlite("/datos/kravn.sqlite"));
        assert_eq!(resolve("sqlite://").unwrap(), sqlite("/datos/kravn.sqlite"));
    }

    #[test]
    fn a_path_is_a_sqlite_file() {
        assert_eq!(resolve("/x/k.db").unwrap(), sqlite("/x/k.db"));
        assert_eq!(resolve("sqlite:///x/k.db").unwrap(), sqlite("/x/k.db"));
        assert_eq!(resolve("file:///x/k.db").unwrap(), sqlite("/x/k.db"));
    }

    #[test]
    fn every_postgres_form_ends_in_the_same_url() {
        for url in [
            "postgres://u:p@h/d",
            "postgresql://u:p@h/d",
            "postgresql+psycopg://u:p@h/d",
            "POSTGRES://u:p@h/d",
        ] {
            let expected = Database::Postgres {
                url: "postgres://u:p@h/d".into(),
                schema: None,
            };
            assert_eq!(resolve(url).unwrap(), expected, "{url}");
        }
    }

    #[test]
    fn an_unsupported_engine_is_a_clear_error_and_not_a_file() {
        for (url, name) in [
            ("mysql://h/d", "mysql"),
            ("mssql+pyodbc://h/d", "mssql"),
            ("oracle://h", "oracle"),
        ] {
            assert!(resolve(url).unwrap_err().to_string().contains(name));
        }
    }

    #[test]
    fn the_schema_cannot_carry_sql() {
        let with = |schema| Database::resolve("postgres://h/d", schema, Path::new("/"));
        assert!(
            matches!(with(" kravn_1 ").unwrap(), Database::Postgres { schema: Some(s), .. } if s == "kravn_1")
        );
        for bad in ["a;drop", "1a", "a b", "a\"b", "ñ"] {
            assert!(with(bad).is_err(), "{bad}");
        }
    }
}
