//! Validation of request bodies.
//! Errors are collected per field and returned as 400 "Validation failed".

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::Json;
use axum::extract::{FromRequest, Request};
use regex::Regex;
use serde::de::DeserializeOwned;

use crate::common::error::AppError;

pub trait Validate {
    fn validate(&self, v: &mut Validator);
}

#[derive(Default)]
pub struct Validator {
    errors: BTreeMap<String, String>,
}

#[expect(
    clippy::expect_used,
    reason = "constant pattern; compiled by the email unit test, so a typo fails CI instead of production"
)]
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    // A local part, '@', then domain labels or an IP literal.
    Regex::new(
        r"^[A-Za-z0-9!#$%&'*+/=?^_`{|}~.\-]+@(?:[A-Za-z0-9](?:[A-Za-z0-9\-]{0,61}[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9\-]{0,61}[A-Za-z0-9])?)*|\[[0-9.:A-Fa-f]+\])$",
    )
    .expect("EMAIL pattern is valid")
});

pub fn is_blank(value: &Option<String>) -> bool {
    value
        .as_deref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
}

impl Validator {
    pub fn add(&mut self, field: &str, message: &str) {
        self.errors.insert(field.to_string(), message.to_string());
    }

    pub fn not_blank(&mut self, field: &str, value: &Option<String>, message: &str) {
        if is_blank(value) {
            self.add(field, message);
        }
    }

    pub fn not_null<T>(&mut self, field: &str, value: &Option<T>, message: &str) {
        if value.is_none() {
            self.add(field, message);
        }
    }

    /// `@Email`: empty values pass (combine with `not_blank`).
    pub fn email(&mut self, field: &str, value: &Option<String>, message: &str) {
        if let Some(v) = value
            && !v.is_empty()
            && !EMAIL.is_match(v)
        {
            self.add(field, message);
        }
    }

    /// `@Size(min, max)` on a string: null passes; length is counted in characters.
    pub fn size(
        &mut self,
        field: &str,
        value: &Option<String>,
        min: usize,
        max: usize,
        message: &str,
    ) {
        if let Some(v) = value {
            let len = v.chars().count();
            if len < min || len > max {
                self.add(field, message);
            }
        }
    }

    pub fn min_i64(&mut self, field: &str, value: Option<i64>, min: i64, message: &str) {
        if let Some(v) = value
            && v < min
        {
            self.add(field, message);
        }
    }

    pub fn max_i64(&mut self, field: &str, value: Option<i64>, max: i64, message: &str) {
        if let Some(v) = value
            && v > max
        {
            self.add(field, message);
        }
    }

    pub fn finish(self) -> Result<(), AppError> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(AppError::Validation(self.errors))
        }
    }
}

pub fn validate<T: Validate>(value: &T) -> Result<(), AppError> {
    let mut v = Validator::default();
    value.validate(&mut v);
    v.finish()
}

/// A JSON body, validated before the handler runs (so validation errors come before role checks).
pub struct ValidJson<T>(pub T);

impl<S, T> FromRequest<S> for ValidJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(value) = Json::<T>::from_request(req, state)
            .await
            .map_err(|rejection| {
                AppError::bad_request(format!("Malformed request body: {}", rejection.body_text()))
            })?;
        validate(&value)?;
        Ok(ValidJson(value))
    }
}

/// A JSON body without validation.
pub struct JsonBody<T>(pub T);

impl<S, T> FromRequest<S> for JsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(value) = Json::<T>::from_request(req, state)
            .await
            .map_err(|rejection| {
                AppError::bad_request(format!("Malformed request body: {}", rejection.body_text()))
            })?;
        Ok(JsonBody(value))
    }
}

#[cfg(test)]
mod tests {
    use super::EMAIL;

    #[test]
    fn email_pattern_compiles_and_matches() {
        assert!(EMAIL.is_match("siswa@sekolah.id"));
        assert!(EMAIL.is_match("a.b+c@[127.0.0.1]"));
        assert!(!EMAIL.is_match("bukan-email"));
        assert!(!EMAIL.is_match("a@-sekolah.id"));
    }
}
