//! `KRAVN_REDIS_URL`: el servidor donde varias réplicas comparten estado (Redis, Valkey o Dragonfly).

use super::Hidden;
use anyhow::{anyhow, bail, Result};
use percent_encoding::percent_decode_str;
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redis {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: Option<String>,
    pub password: Option<Hidden>,
    pub db: i64,
}

impl Redis {
    /// `redis://usuario:clave@host:puerto/base`, o `rediss://` con TLS. El error nunca repite la dirección:
    /// lleva la clave.
    pub fn parse(value: &str) -> Result<Option<Self>> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        let wrong = || {
            anyhow!("KRAVN_REDIS_URL must be a redis:// or rediss:// URL (redis://user:password@host:6379/0)")
        };
        let url = Url::parse(value).map_err(|_| wrong())?;
        let tls = match url.scheme() {
            "redis" => false,
            "rediss" => true,
            _ => bail!(wrong()),
        };
        let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(wrong)?;
        let decoded = |text: &str| -> Result<Option<String>> {
            let text = percent_decode_str(text).decode_utf8();
            let text = text.map_err(|_| wrong())?.into_owned();
            Ok(Some(text).filter(|t| !t.is_empty()))
        };
        let db = url.path().trim_start_matches('/');
        Ok(Some(Self {
            // Una IPv6 viene entre corchetes, que no son parte de la dirección.
            host: host.trim_matches(['[', ']']).to_owned(),
            port: url.port().unwrap_or(6379),
            tls,
            username: decoded(url.username())?,
            password: decoded(url.password().unwrap_or_default())?.map(Hidden),
            db: match db {
                "" => 0,
                db => db.parse().ok().filter(|n| *n >= 0).ok_or_else(wrong)?,
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_of_the_url_is_read() {
        let redis = Redis::parse(" rediss://kravn:p%40ss%2Fword@[::1]:7000/3 ").unwrap();
        let expected = Redis {
            host: "::1".into(),
            port: 7000,
            tls: true,
            username: Some("kravn".into()),
            password: Some(Hidden("p@ss/word".into())),
            db: 3,
        };
        assert_eq!(redis, Some(expected));
        let redis = Redis::parse("redis://:clave@cache").unwrap().unwrap();
        assert_eq!((redis.port, redis.tls, redis.db), (6379, false, 0));
        assert_eq!(
            (redis.username, redis.password),
            (None, Some(Hidden("clave".into())))
        );
        assert_eq!(Redis::parse("  ").unwrap(), None);
    }

    #[test]
    fn a_bad_url_is_refused_without_repeating_it() {
        for bad in [
            "http://:s3creta@cache",
            "cache:6379:s3creta",
            "redis://",
            "redis://:s3creta@cache/uno",
            "redis://:s3creta@cache:99999",
            "redis://:s3creta%ff@cache",
        ] {
            let error = format!("{:#}", Redis::parse(bad).unwrap_err());
            assert!(
                error.contains("KRAVN_REDIS_URL") && !error.contains("s3creta"),
                "{bad}: {error}"
            );
        }
    }

    #[test]
    fn the_password_does_not_show_up_when_printed() {
        let redis = Redis::parse("redis://kravn:s3creta@cache").unwrap();
        assert!(!format!("{redis:?}").contains("s3creta"));
    }
}
