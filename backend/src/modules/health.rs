//! `/health` with liveness and readiness probes, for Docker and load balancer health checks.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/health/liveness", get(liveness))
        .route("/health/readiness", get(readiness))
}

async fn dependencies_up(state: &AppState) -> bool {
    let db = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.db)
        .await
        .is_ok();
    let mut conn = state.redis.clone();
    let redis = redis::cmd("PING")
        .query_async::<String>(&mut conn)
        .await
        .is_ok();
    db && redis
}

fn status(up: bool, groups: bool) -> Response {
    let mut body = json!({ "status": if up { "UP" } else { "DOWN" } });
    if groups {
        body["groups"] = json!(["liveness", "readiness"]);
    }
    let code = if up {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(body)).into_response()
}

async fn health(State(state): State<AppState>) -> Response {
    status(dependencies_up(&state).await, true)
}

async fn liveness() -> Response {
    status(true, false)
}

async fn readiness(State(state): State<AppState>) -> Response {
    status(dependencies_up(&state).await, false)
}
