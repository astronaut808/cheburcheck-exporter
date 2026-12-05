mod config;
mod dynamic_checker;
mod metrics;
mod static_checker;

use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use querying::Checker;
use tokio::sync::RwLock;

use crate::{
    config::{Config, MIN_DYNAMIC_INTERVAL, TargetConfig, ValidatedConfig, dynamic_supported},
    dynamic_checker::{DynamicClient, DynamicError},
    metrics::{CreditsState, DynamicState},
    static_checker::{DatabaseSnapshot, StaticSnapshot, now_seconds},
};

struct AppState {
    targets: Vec<TargetConfig>,
    static_snapshots: Arc<RwLock<Vec<StaticSnapshot>>>,
    dynamic_snapshots: RwLock<Vec<DynamicState>>,
    credits: RwLock<CreditsState>,
    database: Arc<RwLock<DatabaseSnapshot>>,
    dynamic_enabled: bool,
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(|| async { StatusCode::OK }))
        .route("/metrics", get(metrics_handler))
        .with_state(state)
}

async fn metrics_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    tracing::debug!("metrics request started");
    let static_snapshots = state.static_snapshots.read().await.clone();
    tracing::debug!("static snapshot acquired");
    let dynamic_snapshots = state.dynamic_snapshots.read().await.clone();
    tracing::debug!("dynamic snapshot acquired");
    let database = state.database.read().await.clone();
    tracing::debug!("database snapshot acquired");
    let credits = *state.credits.read().await;
    let body = metrics::render(
        &state.targets,
        &static_snapshots,
        &dynamic_snapshots,
        &database,
        state.dynamic_enabled,
        credits,
    );
    tracing::debug!(bytes = body.len(), "metrics rendered");
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // This flag only selects the container liveness probe; it grants no privileges.
    // nosemgrep: rust.lang.security.args.args
    if std::env::args().nth(1).as_deref() == Some("--healthcheck") {
        return healthcheck();
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,cheburcheck_exporter=info".into()),
        )
        .init();
    let config_path = std::env::var_os("CHEBURCHECK_EXPORTER_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.yaml"));
    let config = Config::load(&config_path).map_err(std::io::Error::other)?;
    tracing::info!(path = %config_path.display(), targets = config.targets.len(), dynamic = config.dynamic_enabled, "config loaded");
    let checker = Arc::new(Checker::new().await);
    let state = Arc::new(AppState {
        static_snapshots: Arc::new(RwLock::new(vec![
            StaticSnapshot::default();
            config.targets.len()
        ])),
        dynamic_snapshots: RwLock::new(
            (0..config.targets.len())
                .map(|_| DynamicState::default())
                .collect(),
        ),
        database: Arc::new(RwLock::new(DatabaseSnapshot::default())),
        credits: RwLock::new(CreditsState::default()),
        targets: config.targets.clone(),
        dynamic_enabled: config.dynamic_enabled,
    });
    tokio::spawn(static_checker::run_database_loop(
        checker.clone(),
        state.database.clone(),
    ));
    tokio::spawn(static_checker::run_static_loop(
        checker,
        config.targets.clone(),
        config.static_interval,
        state.static_snapshots.clone(),
    ));
    let listen = config.listen;
    if config.dynamic_enabled {
        tokio::spawn(run_dynamic_loop(config, state.clone()));
    }
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(%listen, "exporter listening");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            if tokio::signal::ctrl_c().await.is_ok() {
                tracing::info!("shutdown requested");
            }
        })
        .await?;
    Ok(())
}

fn healthcheck() -> Result<(), Box<dyn std::error::Error>> {
    let config_path = std::env::var_os("CHEBURCHECK_EXPORTER_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.yaml"));
    let listen = Config::load(&config_path)
        .map_err(std::io::Error::other)?
        .listen;
    let loopback = if listen.is_ipv4() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    };
    let mut stream = TcpStream::connect_timeout(
        &SocketAddr::new(loopback, listen.port()),
        Duration::from_secs(2),
    )?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut response = [0_u8; 32];
    let size = stream.read(&mut response)?;
    if response[..size].starts_with(b"HTTP/1.0 200")
        || response[..size].starts_with(b"HTTP/1.1 200")
    {
        Ok(())
    } else {
        Err("health endpoint returned non-200".into())
    }
}

async fn run_dynamic_loop(config: ValidatedConfig, state: Arc<AppState>) {
    if config.dynamic_interval < MIN_DYNAMIC_INTERVAL {
        tracing::warn!("dynamic interval must be at least 3h; dynamic checks unavailable");
        return;
    }
    let mut targets: Vec<_> = config
        .targets
        .iter()
        .enumerate()
        .filter(|(_, target)| dynamic_supported(&target.target))
        .collect();
    if targets.is_empty() {
        return;
    }
    let client = match DynamicClient::new(config.dynamic_base_url).await {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(%error, "dynamic checks unavailable");
            return;
        }
    };
    loop {
        run_dynamic_round(&client, &state, &targets, Duration::from_secs(15)).await;
        // Start with a different target so a recurring quota limit cannot starve the tail.
        targets.rotate_left(1);
        tokio::time::sleep(config.dynamic_interval).await;
    }
}

async fn refresh_credits(client: &DynamicClient, state: &AppState) -> Result<(), DynamicError> {
    let result = client.credits().await;
    let mut credits = state.credits.write().await;
    credits.success = result.is_ok();
    match result {
        Ok(balance) => {
            credits.last_fetch = Some((balance, now_seconds()));
            Ok(())
        }
        Err(error) => Err(error),
    }
}

async fn run_dynamic_round(
    client: &DynamicClient,
    state: &AppState,
    targets: &[(usize, &TargetConfig)],
    spacing: Duration,
) {
    let mut skip = false;
    let credits_verified = match refresh_credits(client, state).await {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "API credit balance refresh failed");
            skip = error.skip_remaining_targets(false);
            false
        }
    };
    for &(index, target) in targets {
        if skip {
            state.dynamic_snapshots.write().await[index].record_failure();
            continue;
        }
        tracing::info!(target = %target.name, "dynamic check started");
        match client.fetch(&target.target).await {
            Ok(snapshot) => {
                state.dynamic_snapshots.write().await[index]
                    .record_success(snapshot, now_seconds());
                tracing::info!(target = %target.name, "dynamic check completed");
            }
            Err(error) => {
                state.dynamic_snapshots.write().await[index].record_failure();
                tracing::warn!(target = %target.name, %error, "dynamic check failed");
                // A valid token can receive a 401 for a target's signed context.
                skip = error.skip_remaining_targets(credits_verified);
                if skip {
                    tracing::warn!("remaining dynamic checks deferred to the next scheduled round");
                }
            }
        }
        if !skip {
            tokio::time::sleep(spacing).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;
    #[tokio::test]
    async fn metrics_and_health_are_live_without_checks() {
        let state = Arc::new(AppState {
            targets: vec![TargetConfig {
                name: "x".into(),
                target: "1.1.1.1".into(),
            }],
            static_snapshots: Arc::new(RwLock::new(vec![StaticSnapshot::default()])),
            dynamic_snapshots: RwLock::new(vec![DynamicState::default()]),
            database: Arc::new(RwLock::new(DatabaseSnapshot::default())),
            credits: RwLock::new(CreditsState::default()),
            dynamic_enabled: false,
        });
        let health = router(state.clone())
            .oneshot(
                axum::http::Request::builder()
                    .uri("/health")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);
        let response = router(state)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/metrics")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(body.contains("cheburcheck_target_check_success{name=\"x\",target=\"1.1.1.1\"} 0"));
        assert!(body.contains("# TYPE cheburcheck_target_check_success gauge"));
        assert!(!body.contains("cheburcheck_dynamic_"));
        assert!(!body.contains("cheburcheck_api_credits"));
    }
}
