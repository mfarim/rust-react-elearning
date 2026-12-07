//! The signed-in user and role checks.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use sqlx::PgPool;

use crate::common::error::{AppError, AppResult};

pub const ROLE_ADMIN: &str = "ROLE_ADMIN";
pub const ROLE_TEACHER: &str = "ROLE_TEACHER";
pub const ROLE_STUDENT: &str = "ROLE_STUDENT";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Admin,
    Teacher,
    Student,
}

impl Role {
    pub fn authority(self) -> &'static str {
        match self {
            Role::Admin => ROLE_ADMIN,
            Role::Teacher => ROLE_TEACHER,
            Role::Student => ROLE_STUDENT,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Principal {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub roles: Vec<String>,
    pub impersonator_admin_id: Option<i64>,
    pub must_change_password: bool,
}

impl Principal {
    pub fn has_role(&self, role: Role) -> bool {
        self.roles.iter().any(|r| r == role.authority())
    }

    pub fn has_any(&self, roles: &[Role]) -> bool {
        roles.iter().any(|r| self.has_role(*r))
    }

    pub fn is_admin(&self) -> bool {
        self.has_role(Role::Admin)
    }

    pub fn is_teacher(&self) -> bool {
        self.has_role(Role::Teacher)
    }

    pub fn is_student(&self) -> bool {
        self.has_role(Role::Student)
    }

    /// One of these roles, or 403 "Access Denied".
    pub fn require(&self, roles: &[Role]) -> AppResult<()> {
        if self.has_any(roles) {
            Ok(())
        } else {
            Err(AppError::access_denied())
        }
    }
}

/// A user row with its roles, as loaded for authentication.
#[derive(sqlx::FromRow, Clone, Debug)]
pub struct UserRecord {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub password: String,
    pub phone: Option<String>,
    pub is_active: bool,
    pub must_change_password: bool,
    pub roles: Vec<String>,
}

const USER_WITH_ROLES: &str = "SELECT u.id, u.name, u.email, u.password, u.phone, u.is_active, u.must_change_password, \
     COALESCE(array_agg(r.name ORDER BY r.id) FILTER (WHERE r.name IS NOT NULL), '{}') AS roles \
     FROM users u LEFT JOIN user_roles ur ON ur.user_id = u.id LEFT JOIN roles r ON r.id = ur.role_id";

impl UserRecord {
    pub async fn find_by_id(db: &PgPool, id: i64) -> sqlx::Result<Option<UserRecord>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{USER_WITH_ROLES} WHERE u.id = $1 GROUP BY u.id"
        )))
        .bind(id)
        .fetch_optional(db)
        .await
    }

    pub async fn find_by_email(db: &PgPool, email: &str) -> sqlx::Result<Option<UserRecord>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{USER_WITH_ROLES} WHERE u.email = $1 GROUP BY u.id"
        )))
        .bind(email)
        .fetch_optional(db)
        .await
    }

    pub fn principal(&self, impersonator_admin_id: Option<i64>) -> Principal {
        Principal {
            id: self.id,
            name: self.name.clone(),
            email: self.email.clone(),
            roles: self.roles.clone(),
            impersonator_admin_id,
            must_change_password: self.must_change_password,
        }
    }
}

/// The request's authentication, set by the security middleware.
#[derive(Clone, Debug, Default)]
pub struct Authentication(pub Option<Principal>);

impl<S: Send + Sync> FromRequestParts<S> for Principal {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Authentication>()
            .and_then(|a| a.0.clone())
            .ok_or_else(AppError::unauthorized)
    }
}

impl<S: Send + Sync> axum::extract::OptionalFromRequestParts<S> for Principal {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> Result<Option<Self>, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<Authentication>()
            .and_then(|a| a.0.clone()))
    }
}
