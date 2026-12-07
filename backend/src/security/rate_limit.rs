//! Rate limiting: a token bucket per key in memory, or a fixed window shared through Redis,
//! chosen with `APP_RATE_LIMIT_STORE`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use moka::sync::Cache;
use redis::aio::ConnectionManager;

pub const WINDOW: Duration = Duration::from_secs(60);

/// A token bucket whose tokens come back continuously.
pub struct Bucket {
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last: Instant,
}

impl Bucket {
    fn new(capacity: u32, window: Duration) -> Self {
        Bucket {
            capacity: capacity as f64,
            tokens: capacity as f64,
            refill_per_sec: capacity as f64 / window.as_secs_f64(),
            last: Instant::now(),
        }
    }

    fn try_consume(&mut self) -> bool {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

pub enum RateLimiter {
    Memory(Cache<String, Arc<Mutex<Bucket>>>),
    Redis(ConnectionManager),
}

const INCREMENT_SCRIPT: &str = "local current = redis.call('INCR', KEYS[1]) \
    if current == 1 then redis.call('PEXPIRE', KEYS[1], ARGV[1]) end \
    return current";

impl RateLimiter {
    pub fn memory() -> Self {
        RateLimiter::Memory(
            Cache::builder()
                .max_capacity(200_000)
                .time_to_idle(Duration::from_secs(600))
                .build(),
        )
    }

    pub fn redis(conn: ConnectionManager) -> Self {
        RateLimiter::Redis(conn)
    }

    pub async fn try_acquire(&self, key: &str, capacity: u32, window: Duration) -> bool {
        match self {
            RateLimiter::Memory(cache) => {
                let bucket = cache.get_with(key.to_string(), || {
                    Arc::new(Mutex::new(Bucket::new(capacity, window)))
                });

                bucket.lock().map(|mut b| b.try_consume()).unwrap_or(true)
            }
            RateLimiter::Redis(conn) => {
                let mut conn = conn.clone();
                let result: redis::RedisResult<i64> = redis::Script::new(INCREMENT_SCRIPT)
                    .key(format!("rate:{key}"))
                    .arg(window.as_millis() as u64)
                    .invoke_async(&mut conn)
                    .await;
                match result {
                    Ok(count) => count <= capacity as i64,
                    Err(e) => {
                        // Fail open: the exam platform stays available when Redis is down.
                        tracing::warn!(
                            "Rate-limit store unavailable, allowing request for {key}: {e}"
                        );
                        true
                    }
                }
            }
        }
    }

    pub async fn reset(&self, key: &str) {
        match self {
            RateLimiter::Memory(cache) => cache.invalidate(key),
            RateLimiter::Redis(conn) => {
                let mut conn = conn.clone();
                let result: redis::RedisResult<i64> = redis::cmd("DEL")
                    .arg(format!("rate:{key}"))
                    .query_async(&mut conn)
                    .await;
                if let Err(e) = result {
                    tracing::warn!("Could not reset rate limit for {key}: {e}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_limiter_blocks_after_capacity_and_resets() {
        let limiter = RateLimiter::memory();
        for _ in 0..3 {
            assert!(limiter.try_acquire("k", 3, WINDOW).await);
        }
        assert!(!limiter.try_acquire("k", 3, WINDOW).await);
        assert!(limiter.try_acquire("other", 3, WINDOW).await);
        limiter.reset("k").await;
        assert!(limiter.try_acquire("k", 3, WINDOW).await);
    }

    #[test]
    fn bucket_refills_over_time() {
        let mut bucket = Bucket::new(1, Duration::from_millis(20));
        assert!(bucket.try_consume());
        assert!(!bucket.try_consume());
        std::thread::sleep(Duration::from_millis(30));
        assert!(bucket.try_consume());
    }
}
