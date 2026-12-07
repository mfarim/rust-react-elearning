//! Rust E-Learning: the LMS & CBT backend in Rust (Axum + SQLx) behind the React frontend.
//! It serves the REST API under `/api/v1`, the live exam monitor at `/ws` and health checks at `/health`.

pub mod common;
pub mod config;
pub mod jobs;
pub mod modules;
pub mod realtime;
pub mod security;
pub mod state;
pub mod storage;

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router, middleware};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::common::response::ApiResponse;
use crate::config::{Config, RateLimitStore, RealtimeMode};
use crate::realtime::broker::Broker;
use crate::security::cookies::RefreshCookies;
use crate::security::jwt::JwtKeys;
use crate::security::rate_limit::RateLimiter;
use crate::security::refresh_store::RefreshTokenStore;
use crate::state::{AppState, Inner};
use crate::storage::Storage;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Connects to PostgreSQL and Redis, runs the migrations and builds the shared state.
pub async fn build_state(config: Config, storage: Option<Storage>) -> anyhow::Result<AppState> {
    let jwt = JwtKeys::new(
        &config.jwt_secret,
        config.access_token_ttl,
        config.refresh_token_ttl,
    )?;
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(config.database_max_connections)
        .min_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(20))
        .connect(&config.database_url)
        .await?;
    MIGRATOR.run(&db).await?;

    let redis_client = redis::Client::open(config.redis_url.as_str())?;
    let redis = redis::aio::ConnectionManager::new(redis_client.clone()).await?;
    let limiter = match config.rate_limits.store {
        RateLimitStore::Memory => RateLimiter::memory(),
        RateLimitStore::Redis => RateLimiter::redis(redis.clone()),
    };
    let broker = match config.realtime_mode {
        RealtimeMode::Local => Broker::new(None),
        RealtimeMode::Redis => {
            let broker = Broker::new(Some(redis.clone()));
            broker.spawn_redis_listener(redis_client);
            broker
        }
    };
    let storage = match storage {
        Some(s) => s,
        None => Storage::from_config(&config)?,
    };
    let cookies = RefreshCookies {
        secure: config.refresh_cookie_secure,
        same_site: config.refresh_cookie_same_site.clone(),
        max_age: config.refresh_token_ttl,
    };
    Ok(AppState {
        inner: Arc::new(Inner {
            refresh_store: RefreshTokenStore::new(redis.clone()),
            config,
            db,
            redis,
            jwt,
            cookies,
            limiter,
            storage,
            broker,
        }),
    })
}

fn cors_layer(config: &Config) -> CorsLayer {
    let patterns = config.cors_allowed_origins.clone();
    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin: &HeaderValue, _| {
            origin
                .to_str()
                .map(|o| patterns.iter().any(|p| realtime::ws::wildcard_match(p, o)))
                .unwrap_or(false)
        }))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(tower_http::cors::AllowHeaders::mirror_request())
        .allow_credentials(true)
        .expose_headers([
            HeaderName::from_static("x-ratelimit-retry-after-seconds"),
            header::RETRY_AFTER,
        ])
        .max_age(std::time::Duration::from_secs(3600))
}

async fn not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, Json(ApiResponse::error("Not Found")))
}

/// All routes with the security chain, CORS and limits.
pub fn build_app(state: AppState) -> Router {
    let api = Router::new()
        .merge(modules::auth::routes())
        .merge(modules::audit::routes())
        .merge(modules::health::routes())
        .merge(modules::users::routes())
        .merge(modules::academic::routes())
        .merge(modules::announcements::routes())
        .merge(modules::materials::routes())
        .merge(modules::assignments::routes())
        .merge(modules::files::routes())
        .merge(modules::exams::routes())
        .merge(modules::grades::routes())
        .route("/ws", get(realtime::ws::raw_endpoint))
        .route("/ws/info", get(realtime::ws::sockjs_info))
        .route(
            "/ws/{server}/{session}/websocket",
            get(realtime::ws::sockjs_websocket),
        )
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security::middleware::security_layer,
        ))
        .layer(middleware::from_fn(security::middleware::security_headers));

    let max_body = state.config.max_upload_bytes + 1024 * 1024;
    api.layer(DefaultBodyLimit::max(max_body))
        .layer(cors_layer(&state.config))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
