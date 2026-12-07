use std::net::SocketAddr;

use rust_elearning_backend::{build_app, build_state, config::Config};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            let level = std::env::var("LOG_LEVEL_APP")
                .unwrap_or_else(|_| "info".into())
                .to_lowercase();
            EnvFilter::new(format!(
                "rust_elearning_backend={level},tower_http=warn,sqlx=warn"
            ))
        }))
        .init();

    let config = Config::from_env()?;
    let port = config.port;
    let state = build_state(config, None).await?;
    rust_elearning_backend::jobs::spawn_all(&state);
    let app = build_app(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("Rust E-Learning backend listening on {addr}");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}
