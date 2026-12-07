//! Configuration read from environment variables.
//!
//! Every setting has a default except `JWT_SECRET`; see `.env.example` for the full list.

use std::env;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum RateLimitStore {
    Memory,
    Redis,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RealtimeMode {
    Local,
    Redis,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StorageType {
    Local,
    S3,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OutboxPublisherKind {
    Log,
    PubSub,
}

#[derive(Clone, Debug)]
pub struct RateLimits {
    pub store: RateLimitStore,
    /// Login attempts from one IP address per minute.
    pub login_per_ip: u32,
    /// Login attempts for one account per minute (brute force).
    pub login_per_email: u32,
    /// Login + register + change-password requests from one IP per minute.
    pub auth_per_ip: u32,
    /// Answer autosave + submit of one student per minute.
    pub exam_per_user: u32,
    /// Every other API call of one user per minute.
    pub api_per_user: u32,
    /// API calls without a valid access token, per IP per minute.
    pub anonymous_per_ip: u32,
}

#[derive(Clone, Debug)]
pub struct S3Settings {
    pub bucket: String,
    pub region: String,
    pub endpoint: Option<String>,
    pub access_key: Option<String>,
    pub secret_key: Option<String>,
    pub path_style: bool,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub port: u16,
    pub database_url: String,
    pub database_max_connections: u32,
    pub redis_url: String,
    pub jwt_secret: String,
    pub access_token_ttl: Duration,
    pub refresh_token_ttl: Duration,
    pub cors_allowed_origins: Vec<String>,
    pub demo_mode: bool,
    pub registration_enabled: bool,
    pub refresh_cookie_secure: bool,
    pub refresh_cookie_same_site: String,
    pub storage_type: StorageType,
    pub upload_dir: String,
    pub s3: S3Settings,
    pub rate_limits: RateLimits,
    pub realtime_mode: RealtimeMode,
    pub notify_exam_results: bool,
    pub outbox_publisher: OutboxPublisherKind,
    pub outbox_relay_interval: Duration,
    pub outbox_batch_size: i64,
    pub outbox_max_attempts: i32,
    pub outbox_pubsub_topic: String,
    pub outbox_pubsub_endpoint: String,
    pub outbox_pubsub_token_url: String,
    pub exam_finalizer_enabled: bool,
    pub exam_finalizer_interval: Duration,
    pub exam_finalizer_initial_delay: Duration,
    pub max_upload_bytes: usize,
}

/// Where settings come from: the process environment, or a map in tests.
struct Env<'a> {
    lookup: &'a dyn Fn(&str) -> Option<String>,
}

impl Env<'_> {
    fn var(&self, name: &str) -> Option<String> {
        (self.lookup)(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    fn var_or(&self, name: &str, default: &str) -> String {
        self.var(name).unwrap_or_else(|| default.to_string())
    }

    fn bool_var(&self, name: &str, default: bool) -> bool {
        match self.var(name) {
            Some(v) => matches!(v.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on"),
            None => default,
        }
    }

    fn num_var<T: std::str::FromStr>(&self, name: &str, default: T) -> T {
        self.var(name)
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    }
}

/// `DATABASE_URL`, e.g. `postgres://user:password@host:5432/elearning`.
fn database_url(e: &Env) -> String {
    e.var_or(
        "DATABASE_URL",
        "postgres://postgres:postgres@localhost:5432/elearning",
    )
}

/// `REDIS_URL`, e.g. `redis://host:6379`.
fn redis_url(e: &Env) -> String {
    e.var_or("REDIS_URL", "redis://localhost:6379")
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_lookup(&|name| env::var(name).ok())
    }

    /// Builds the configuration from any source of variables (tests pass a map).
    pub fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let e = Env { lookup };
        let jwt_secret = e.var("JWT_SECRET").ok_or_else(|| {
            anyhow::anyhow!(
                "CRITICAL: app.jwt.secret is not configured! Please provide JWT_SECRET environment variable."
            )
        })?;
        let cors_allowed_origins = e
            .var_or(
                "APP_CORS_ALLOWED_ORIGINS",
                "http://localhost:3000,http://localhost:5173",
            )
            .split(',')
            .map(|o| o.trim().to_string())
            .filter(|o| !o.is_empty())
            .collect();

        Ok(Config {
            port: e.num_var("SERVER_PORT", 8080),
            database_url: database_url(&e),
            database_max_connections: e.num_var("DATABASE_MAX_CONNECTIONS", 20),
            redis_url: redis_url(&e),
            jwt_secret,
            access_token_ttl: Duration::from_millis(
                e.num_var("APP_JWT_ACCESS_TOKEN_EXPIRATION_MS", 900_000),
            ),
            refresh_token_ttl: Duration::from_millis(
                e.num_var("APP_JWT_REFRESH_TOKEN_EXPIRATION_MS", 604_800_000),
            ),
            cors_allowed_origins,
            demo_mode: e.bool_var("APP_DEMO_MODE", false),
            registration_enabled: e.bool_var("APP_REGISTRATION_ENABLED", false),
            refresh_cookie_secure: e.bool_var("APP_REFRESH_COOKIE_SECURE", true),
            refresh_cookie_same_site: e.var_or("APP_REFRESH_COOKIE_SAME_SITE", "Strict"),
            storage_type: if e
                .var_or("APP_STORAGE_TYPE", "local")
                .eq_ignore_ascii_case("s3")
            {
                StorageType::S3
            } else {
                StorageType::Local
            },
            upload_dir: e.var_or("STORAGE_UPLOAD_DIR", "./storage/uploads"),
            s3: S3Settings {
                bucket: e.var_or("APP_STORAGE_S3_BUCKET", ""),
                region: e.var_or("APP_STORAGE_S3_REGION", "us-east-1"),
                endpoint: e.var("APP_STORAGE_S3_ENDPOINT"),
                access_key: e.var("APP_STORAGE_S3_ACCESS_KEY"),
                secret_key: e.var("APP_STORAGE_S3_SECRET_KEY"),
                path_style: e.bool_var("APP_STORAGE_S3_PATH_STYLE", false),
            },
            rate_limits: RateLimits {
                store: if e
                    .var_or("APP_RATE_LIMIT_STORE", "memory")
                    .eq_ignore_ascii_case("redis")
                {
                    RateLimitStore::Redis
                } else {
                    RateLimitStore::Memory
                },
                login_per_ip: e.num_var("APP_RATE_LIMIT_LOGIN_PER_IP", 100),
                login_per_email: e.num_var("APP_RATE_LIMIT_LOGIN_PER_EMAIL", 5),
                auth_per_ip: e.num_var("APP_RATE_LIMIT_AUTH_PER_IP", 200),
                exam_per_user: e.num_var("APP_RATE_LIMIT_EXAM_PER_USER", 120),
                api_per_user: e.num_var("APP_RATE_LIMIT_API_PER_USER", 120),
                anonymous_per_ip: e.num_var("APP_RATE_LIMIT_ANONYMOUS_PER_IP", 300),
            },
            realtime_mode: if e
                .var_or("APP_REALTIME_MODE", "local")
                .eq_ignore_ascii_case("redis")
            {
                RealtimeMode::Redis
            } else {
                RealtimeMode::Local
            },
            notify_exam_results: e.bool_var("APP_NOTIFY_EXAM_RESULTS", false),
            outbox_publisher: if e
                .var_or("APP_OUTBOX_PUBLISHER", "log")
                .eq_ignore_ascii_case("pubsub")
            {
                OutboxPublisherKind::PubSub
            } else {
                OutboxPublisherKind::Log
            },
            outbox_relay_interval: Duration::from_millis(
                e.num_var("APP_OUTBOX_RELAY_INTERVAL_MS", 5_000),
            ),
            outbox_batch_size: 50,
            outbox_max_attempts: 10,
            outbox_pubsub_topic: e.var_or("APP_OUTBOX_PUBSUB_TOPIC", ""),
            outbox_pubsub_endpoint: e.var_or(
                "APP_OUTBOX_PUBSUB_ENDPOINT",
                "https://pubsub.googleapis.com",
            ),
            outbox_pubsub_token_url: e.var_or(
                "APP_OUTBOX_PUBSUB_TOKEN_URL",
                "http://169.254.169.254/computeMetadata/v1/instance/service-accounts/default/token",
            ),
            exam_finalizer_enabled: e.bool_var("APP_EXAM_FINALIZER_ENABLED", true),
            exam_finalizer_interval: Duration::from_millis(
                e.num_var("APP_EXAM_FINALIZER_INTERVAL_MS", 60_000),
            ),
            exam_finalizer_initial_delay: Duration::from_millis(
                e.num_var("APP_EXAM_FINALIZER_INITIAL_DELAY_MS", 30_000),
            ),
            max_upload_bytes: 50 * 1024 * 1024,
        })
    }
}
