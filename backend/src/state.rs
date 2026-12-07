//! Shared application state handed to every handler.

use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;
use crate::realtime::broker::Broker;
use crate::security::cookies::RefreshCookies;
use crate::security::jwt::JwtKeys;
use crate::security::rate_limit::RateLimiter;
use crate::security::refresh_store::RefreshTokenStore;
use crate::storage::Storage;

#[derive(Clone)]
pub struct AppState {
    pub inner: Arc<Inner>,
}

pub struct Inner {
    pub config: Config,
    pub db: PgPool,
    pub redis: redis::aio::ConnectionManager,
    pub jwt: JwtKeys,
    pub refresh_store: RefreshTokenStore,
    pub cookies: RefreshCookies,
    pub limiter: RateLimiter,
    pub storage: Storage,
    pub broker: Broker,
}

impl std::ops::Deref for AppState {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.inner
    }
}
