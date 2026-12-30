//! Tokens firmados con HS256. Espejo de `auth/jwt.ts`.

use crate::crypto::new_jti;
use anyhow::Result;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

const ISSUER: &str = "kravn";

/// Para qué sirve un token. El de una sesión no lleva ninguno: es el único que entra a la API de control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Emitido por OAuth: solo endpoints MCP.
    Mcp,
    /// Código de un solo uso con el que termina el ingreso por SSO.
    Handoff,
    /// Un solo uso: abre la pantalla de registros en vivo, que no puede mandar encabezados.
    LogStream,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Handoff => "handoff",
            Self::LogStream => "logstream",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub email: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub sub: String,
    pub jti: String,
    pub iat: i64,
    pub exp: i64,
    pub iss: String,
}

impl Claims {
    /// Un alcance vacío es lo mismo que ninguno.
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref().filter(|s| !s.is_empty())
    }
}

pub struct Subject<'a> {
    pub user_id: &'a str,
    pub email: &'a str,
    pub role: &'a str,
}

pub struct Jwt {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
}

impl Jwt {
    pub fn new(secret: &str) -> Self {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&[ISSUER]);
        validation.set_required_spec_claims(&["exp", "iss", "sub"]);
        validation.leeway = 0;
        validation.validate_nbf = true;
        validation.validate_aud = false;
        Self {
            encoding: EncodingKey::from_secret(secret.as_bytes()),
            decoding: DecodingKey::from_secret(secret.as_bytes()),
            validation,
        }
    }

    /// Firma un token y devuelve también su `jti`, con el que se lo sigue y se lo anula.
    pub fn sign(
        &self,
        subject: Subject<'_>,
        scope: Option<Scope>,
        ttl: time::Duration,
    ) -> Result<(String, String)> {
        let iat = OffsetDateTime::now_utc().unix_timestamp();
        let jti = new_jti();
        let claims = Claims {
            email: subject.email.to_owned(),
            role: subject.role.to_owned(),
            scope: scope.map(|s| s.name().to_owned()),
            sub: subject.user_id.to_owned(),
            jti: jti.clone(),
            iat,
            exp: iat + ttl.whole_seconds(),
            iss: ISSUER.to_owned(),
        };
        Ok((
            encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)?,
            jti,
        ))
    }

    /// Falla con cualquier token inválido, vencido o de otro emisor.
    pub fn verify(&self, token: &str) -> Result<Claims> {
        let claims = decode::<Claims>(token, &self.decoding, &self.validation)?.claims;
        anyhow::ensure!(
            !claims.sub.is_empty() && !claims.jti.is_empty(),
            "token missing sub/jti"
        );
        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Duration;

    const ANA: Subject<'static> = Subject {
        user_id: "u1",
        email: "ana@b.co",
        role: "admin",
    };

    #[test]
    fn a_signed_token_comes_back_with_its_data() {
        let jwt = Jwt::new("secreto-de-prueba");
        let (token, jti) = jwt.sign(ANA, None, Duration::minutes(5)).unwrap();
        let claims = jwt.verify(&token).unwrap();
        assert_eq!(
            (claims.sub.as_str(), claims.jti.as_str()),
            ("u1", jti.as_str())
        );
        assert_eq!(claims.exp - claims.iat, 300);
        assert_eq!(claims.scope(), None);
        let (token, _) = jwt
            .sign(ANA, Some(Scope::Handoff), Duration::minutes(5))
            .unwrap();
        assert_eq!(jwt.verify(&token).unwrap().scope(), Some("handoff"));
    }

    #[test]
    fn an_expired_token_is_rejected_without_grace() {
        let jwt = Jwt::new("secreto-de-prueba");
        let (token, _) = jwt.sign(ANA, None, Duration::seconds(-1)).unwrap();
        assert!(jwt.verify(&token).is_err());
    }

    #[test]
    fn another_key_or_another_issuer_is_rejected() {
        let jwt = Jwt::new("secreto-de-prueba");
        let (token, _) = Jwt::new("otra-clave")
            .sign(ANA, None, Duration::minutes(5))
            .unwrap();
        assert!(jwt.verify(&token).is_err());

        let (token, _) = jwt.sign(ANA, None, Duration::minutes(5)).unwrap();
        let mut claims = jwt.verify(&token).unwrap();
        claims.iss = "otro".into();
        let forged = encode(&Header::default(), &claims, &jwt.encoding).unwrap();
        assert!(jwt.verify(&forged).is_err());
    }

    #[test]
    fn a_token_without_signature_or_with_another_algorithm_is_rejected() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let jwt = Jwt::new("secreto-de-prueba");
        let (token, _) = jwt.sign(ANA, None, Duration::minutes(5)).unwrap();
        let body = token.split('.').nth(1).unwrap();
        let none = URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        assert!(jwt.verify(&format!("{none}.{body}.")).is_err());

        let claims = jwt.verify(&token).unwrap();
        let hs512 = encode(&Header::new(Algorithm::HS512), &claims, &jwt.encoding).unwrap();
        assert!(jwt.verify(&hs512).is_err());
    }
}
