//! Small lookups shared by several modules (profile of the signed-in user).

use sqlx::PgPool;

#[derive(sqlx::FromRow, Clone, Debug)]
pub struct StudentRef {
    pub id: i64,
    pub classroom_id: Option<i64>,
    pub classroom_name: Option<String>,
    pub name: String,
    pub nis: String,
}

pub async fn teacher_id_for_user(db: &PgPool, user_id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT id FROM teachers WHERE user_id = $1")
        .bind(user_id)
        .fetch_optional(db)
        .await
}

pub async fn student_for_user(db: &PgPool, user_id: i64) -> sqlx::Result<Option<StudentRef>> {
    sqlx::query_as(
        "SELECT s.id, s.classroom_id, c.name AS classroom_name, u.name, s.nis \
         FROM students s JOIN users u ON u.id = s.user_id LEFT JOIN classrooms c ON c.id = s.classroom_id \
         WHERE s.user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await
}

pub async fn role_id(db: &PgPool, name: &str) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT id FROM roles WHERE name = $1")
        .bind(name)
        .fetch_optional(db)
        .await
}

/// BCrypt with cost 10, stored in the common `$2a$` format.
pub fn hash_password(raw: &str) -> anyhow::Result<String> {
    let hashed = bcrypt::hash_with_result(raw, 10)?;
    Ok(hashed.format_for_version(bcrypt::Version::TwoA))
}

pub fn verify_password(raw: &str, hash: &str) -> bool {
    bcrypt::verify(raw, hash).unwrap_or(false)
}
