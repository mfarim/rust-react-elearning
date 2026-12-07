//! Server-side registry of issued refresh tokens (by jti) in Redis.
//! A refresh token is accepted only while its jti is present; using it removes the jti (rotation).

use std::time::Duration;

use redis::AsyncCommands;
use redis::aio::ConnectionManager;

const TOKEN_KEY: &str = "auth:refresh:";
const USER_KEY: &str = "auth:refresh:user:";

#[derive(Clone)]
pub struct RefreshTokenStore {
    redis: ConnectionManager,
}

impl RefreshTokenStore {
    pub fn new(redis: ConnectionManager) -> Self {
        RefreshTokenStore { redis }
    }

    pub async fn store(&self, jti: &str, user_id: i64, ttl: Duration) -> redis::RedisResult<()> {
        let mut conn = self.redis.clone();
        let user_key = format!("{USER_KEY}{user_id}");
        redis::pipe()
            .set_ex(
                format!("{TOKEN_KEY}{jti}"),
                user_id.to_string(),
                ttl.as_secs().max(1),
            )
            .ignore()
            .sadd(&user_key, jti)
            .ignore()
            .expire(&user_key, ttl.as_secs().max(1) as i64)
            .ignore()
            .query_async::<()>(&mut conn)
            .await
    }

    /// Atomically removes the jti. True only if it existed and belonged to the given user.
    pub async fn consume(&self, jti: &str, user_id: i64) -> redis::RedisResult<bool> {
        let mut conn = self.redis.clone();
        let owner: Option<String> = conn.get_del(format!("{TOKEN_KEY}{jti}")).await?;
        let _: i64 = conn.srem(format!("{USER_KEY}{user_id}"), jti).await?;
        Ok(owner.as_deref() == Some(user_id.to_string().as_str()))
    }

    pub async fn revoke(&self, jti: &str, user_id: i64) -> redis::RedisResult<()> {
        let mut conn = self.redis.clone();
        let _: i64 = conn.del(format!("{TOKEN_KEY}{jti}")).await?;
        let _: i64 = conn.srem(format!("{USER_KEY}{user_id}"), jti).await?;
        Ok(())
    }

    /// Revokes every refresh token of a user (password change).
    pub async fn revoke_all(&self, user_id: i64) -> redis::RedisResult<()> {
        let mut conn = self.redis.clone();
        let user_key = format!("{USER_KEY}{user_id}");
        let jtis: Vec<String> = conn.smembers(&user_key).await?;
        for jti in jtis {
            let _: i64 = conn.del(format!("{TOKEN_KEY}{jti}")).await?;
        }
        let _: i64 = conn.del(&user_key).await?;
        Ok(())
    }
}
