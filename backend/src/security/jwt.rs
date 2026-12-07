//! Access and refresh tokens, signed with HMAC. The algorithm follows the key length (HS256 for
//! 32 bytes, HS384 for 48, HS512 for 64).

use std::time::Duration;

use base64::Engine;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};

use crate::security::principal::Principal;

pub const TYPE_ACCESS: &str = "access";
pub const TYPE_REFRESH: &str = "refresh";

/// Example secrets that have been published and must never sign tokens.
const KNOWN_PUBLIC_SECRETS: &[&str] =
    &["dGhpcy1pcy1hLXZlcnktc2VjdXJlLTI1Ni1iaXQtbG9uZy1zZWNyZXQta2V5LWZvci1qd3Qtc2lnbmluZw=="];

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Claims {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,
    pub sub: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typ: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<String>>,
    pub iat: i64,
    pub exp: i64,
    #[serde(
        rename = "impersonatorAdminId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub impersonator_admin_id: Option<serde_json::Value>,
}

impl Claims {
    pub fn user_id(&self) -> Option<i64> {
        self.sub.parse().ok()
    }

    /// Only a JSON number counts, as in `JwtProvider.getImpersonatorAdminId`.
    pub fn impersonator(&self) -> Option<i64> {
        self.impersonator_admin_id.as_ref().and_then(|v| v.as_i64())
    }
}

pub struct JwtKeys {
    encoding: EncodingKey,
    decoding: DecodingKey,
    algorithm: Algorithm,
    access_ttl: Duration,
    refresh_ttl: Duration,
}

impl JwtKeys {
    pub fn new(secret: &str, access_ttl: Duration, refresh_ttl: Duration) -> anyhow::Result<Self> {
        let secret = secret.trim();
        if secret.is_empty() {
            anyhow::bail!(
                "CRITICAL: app.jwt.secret is not configured! Please provide JWT_SECRET environment variable."
            );
        }
        if KNOWN_PUBLIC_SECRETS.contains(&secret) {
            anyhow::bail!(
                "CRITICAL: app.jwt.secret uses a publicly known example value. Generate a new one with: openssl rand -base64 32"
            );
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(secret)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(secret))
            .map_err(|e| anyhow::anyhow!("JWT_SECRET must be base64: {e}"))?;
        if bytes.len() < 32 {
            anyhow::bail!(
                "CRITICAL: JWT secret key must be at least 256 bits (32 bytes) long for HMAC-SHA256!"
            );
        }
        let algorithm = if bytes.len() >= 64 {
            Algorithm::HS512
        } else if bytes.len() >= 48 {
            Algorithm::HS384
        } else {
            Algorithm::HS256
        };
        Ok(JwtKeys {
            encoding: EncodingKey::from_secret(&bytes)?,
            decoding: DecodingKey::from_secret(&bytes)?,
            algorithm,
            access_ttl,
            refresh_ttl,
        })
    }

    pub fn refresh_ttl(&self) -> Duration {
        self.refresh_ttl
    }

    fn sign(&self, claims: &Claims) -> anyhow::Result<String> {
        Ok(encode(
            &Header::new(self.algorithm),
            claims,
            &self.encoding,
        )?)
    }

    fn times(ttl: Duration) -> (i64, i64) {
        let now = chrono::Utc::now().timestamp_millis();
        (now / 1000, (now + ttl.as_millis() as i64) / 1000)
    }

    pub fn access_token(&self, principal: &Principal) -> anyhow::Result<String> {
        let (iat, exp) = Self::times(self.access_ttl);
        self.sign(&Claims {
            jti: None,
            sub: principal.id.to_string(),
            typ: Some(TYPE_ACCESS.into()),
            email: Some(principal.email.clone()),
            name: Some(principal.name.clone()),
            roles: Some(principal.roles.clone()),
            iat,
            exp,
            impersonator_admin_id: principal.impersonator_admin_id.map(|id| id.into()),
        })
    }

    /// Returns the token and its jti; the caller registers the jti in the refresh store.
    pub fn refresh_token(&self, principal: &Principal) -> anyhow::Result<(String, String)> {
        let (iat, exp) = Self::times(self.refresh_ttl);
        let jti = uuid::Uuid::new_v4().to_string();
        let token = self.sign(&Claims {
            jti: Some(jti.clone()),
            sub: principal.id.to_string(),
            typ: Some(TYPE_REFRESH.into()),
            email: None,
            name: None,
            roles: None,
            iat,
            exp,
            impersonator_admin_id: principal.impersonator_admin_id.map(|id| id.into()),
        })?;
        Ok((token, jti))
    }

    fn parse(&self, token: &str) -> Option<Claims> {
        let mut validation = Validation::new(self.algorithm);
        validation.algorithms = vec![Algorithm::HS256, Algorithm::HS384, Algorithm::HS512];
        validation.leeway = 0;
        validation.validate_aud = false;
        decode::<Claims>(token, &self.decoding, &validation)
            .ok()
            .map(|data| data.claims)
    }

    /// Valid signature, not expired, and `typ=access`. Refresh tokens are rejected.
    pub fn parse_access(&self, token: &str) -> Option<Claims> {
        self.parse(token)
            .filter(|c| c.typ.as_deref() == Some(TYPE_ACCESS) && c.user_id().is_some())
    }

    /// A valid refresh token (`typ=refresh` with a jti), or `None`.
    pub fn parse_refresh(&self, token: &str) -> Option<Claims> {
        self.parse(token).filter(|c| {
            c.typ.as_deref() == Some(TYPE_REFRESH) && c.jti.is_some() && c.user_id().is_some()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal() -> Principal {
        Principal {
            id: 7,
            name: "Siswa".into(),
            email: "siswa@example.com".into(),
            roles: vec!["ROLE_STUDENT".into()],
            impersonator_admin_id: Some(1),
            must_change_password: false,
        }
    }

    fn keys() -> JwtKeys {
        let secret = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        JwtKeys::new(&secret, Duration::from_secs(60), Duration::from_secs(600)).unwrap()
    }

    #[test]
    fn rejects_weak_and_published_secrets() {
        let short = base64::engine::general_purpose::STANDARD.encode([1u8; 16]);
        assert!(JwtKeys::new(&short, Duration::from_secs(1), Duration::from_secs(1)).is_err());
        assert!(
            JwtKeys::new(
                KNOWN_PUBLIC_SECRETS[0],
                Duration::from_secs(1),
                Duration::from_secs(1)
            )
            .is_err()
        );
        assert!(JwtKeys::new("", Duration::from_secs(1), Duration::from_secs(1)).is_err());
    }

    #[test]
    fn access_and_refresh_tokens_are_not_interchangeable() {
        let keys = keys();
        let access = keys.access_token(&principal()).unwrap();
        let (refresh, jti) = keys.refresh_token(&principal()).unwrap();
        let claims = keys.parse_access(&access).unwrap();
        assert_eq!(claims.user_id(), Some(7));
        assert_eq!(claims.impersonator(), Some(1));
        assert!(keys.parse_refresh(&access).is_none());
        assert!(keys.parse_access(&refresh).is_none());
        assert_eq!(
            keys.parse_refresh(&refresh).unwrap().jti.as_deref(),
            Some(jti.as_str())
        );
    }

    #[test]
    fn rejects_tokens_signed_with_another_key() {
        let other_secret = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
        let other = JwtKeys::new(
            &other_secret,
            Duration::from_secs(60),
            Duration::from_secs(60),
        )
        .unwrap();
        assert!(
            keys()
                .parse_access(&other.access_token(&principal()).unwrap())
                .is_none()
        );
    }
}
