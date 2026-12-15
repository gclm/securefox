mod auth;
mod error;
mod handlers;
mod models;
mod session_gc;
mod state;
mod sync_worker;

use axum::{
    http::Method,
    middleware,
    routing::{delete, get, post, put},
    Router,
};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceBuilder;
use tower_http::{
    cors::{AllowOrigin, Any, CorsLayer},
    trace::{DefaultOnResponse, TraceLayer},
    LatencyUnit,
};

pub use error::{ApiError, Result};
pub use state::AppState;

pub fn create_app(vault_path: PathBuf, unlock_timeout: Duration) -> Router {
    let state = AppState::new(vault_path, unlock_timeout);

    // Bound how long decrypted secrets can outlive the unlock timeout (FR-15).
    // Spawned from the same `AppState` instance the router uses, otherwise the
    // sweep would operate on a separate, empty sessions map.
    session_gc::spawn(state.clone());

    // Debounced background commit/push (FR-13).
    if let Some(receiver) = state.take_push_receiver() {
        tokio::spawn(sync_worker::run_loop(
            state.vault_path.clone(),
            receiver,
            state.last_sync_error.clone(),
        ));
    }

    // Periodic pull. Runs here (not in `run`) so it shares the router's `AppState`
    // and can refresh the in-memory vault after a pull changes `vault.sf` (FR-12).
    #[cfg(feature = "git")]
    {
        let state = state.clone();
        tokio::spawn(async move {
            use securefox_core::config::ConfigManager;
            use securefox_core::git_sync::{GitSync, RetryConfig};
            use tokio::time::{interval, Duration};

            tokio::time::sleep(Duration::from_secs(10)).await;

            let interval_secs = ConfigManager::with_vault_dir(&state.vault_path)
                .load()
                .ok()
                .and_then(|config| config.sync_config)
                .filter(|config| config.enabled)
                .and_then(|config| config.mode.interval_seconds())
                .unwrap_or(600);

            tracing::info!("Periodic pull started (every {} seconds)", interval_secs);
            let mut ticker = interval(Duration::from_secs(interval_secs));
            ticker.tick().await;

            loop {
                ticker.tick().await;

                let path = state.vault_path.clone();
                let result = tokio::task::spawn_blocking(move || {
                    // The closure returns `Result<bool, SyncError>` so the pull error
                    // classification (network/auth/conflict) survives to the caller.
                    let sync = GitSync::init(&path)
                        .map_err(|e| securefox_core::git_sync::SyncError::Other(e.to_string()))?;
                    sync.pull_with_retry(&RetryConfig::default())
                })
                .await;

                match result {
                    Ok(Ok(true)) => {
                        // Remote moved: refresh memory so the next write does not
                        // overwrite what we just pulled.
                        if let Err(error) = state.reload_with_any_session() {
                            tracing::warn!("vault reload after pull failed: {}", error);
                        }
                        if let Ok(manager) = ConfigManager::new() {
                            let _ = manager.update_last_sync_at(chrono::Utc::now());
                        }
                    }
                    Ok(Ok(false)) => {}
                    Ok(Err(error)) => {
                        tracing::warn!("Periodic pull failed: {}", error);
                        state.set_last_sync_error(Some(error.to_string()));
                    }
                    Err(error) => tracing::warn!("Periodic pull task failed: {}", error),
                }
            }
        });
    }

    // CORS: only browser-extension origins and explicit local origins may call the API.
    // A bare `Any` would let any web page in the browser drive the local vault (FR-14).
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin, _parts| {
            let bytes = origin.as_bytes();
            bytes.starts_with(b"chrome-extension://")
                || bytes.starts_with(b"moz-extension://")
                || bytes == b"http://127.0.0.1:8787"
                || bytes == b"http://localhost:8787"
        }))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any);

    // Public auth routes (no authentication required)
    let public_auth_routes = Router::new()
        .route("/unlock", post(handlers::auth::unlock))
        .route("/status", get(handlers::auth::status))
        .route("/version", get(handlers::health::version))
        .route("/sync/clone", post(handlers::sync::clone))
        .route("/sync/status", get(handlers::sync::status))
        // Keychain shortcut; the handler itself enforces the opt-in (FR-16).
        .route("/unlock/keychain", post(handlers::keychain::unlock));

    // Protected routes (authentication required)
    let protected_routes = Router::new()
        .route("/lock", post(handlers::auth::lock))
        // Item CRUD routes
        .route("/items", get(handlers::items::list_items))
        .route("/items", post(handlers::items::create_item))
        .route("/items/:id", get(handlers::items::get_item))
        .route("/items/:id", put(handlers::items::update_item))
        .route("/items/:id", delete(handlers::items::delete_item))
        // TOTP routes
        .route("/items/:id/totp", get(handlers::totp::get_totp))
        .route("/audit", get(handlers::audit::audit).post(handlers::audit::audit_start))
        // Generator routes
        .route(
            "/generate/password",
            post(handlers::generate::generate_password),
        )
        // Folder CRUD (FR-11)
        .route(
            "/folders",
            get(handlers::folders::list).post(handlers::folders::create),
        )
        .route(
            "/folders/:id",
            put(handlers::folders::rename).delete(handlers::folders::delete),
        )
        // Sync routes (push/pull require auth)
        .route("/sync/push", post(handlers::sync::push))
        .route("/sync/pull", post(handlers::sync::pull))
        .route("/sync/resolve", post(handlers::conflict::resolve))
        // Keychain opt-in management (FR-16)
        .route("/keychain/enable", post(handlers::keychain::enable))
        .route("/keychain/disable", post(handlers::keychain::disable))
        // Apply auth middleware to protected routes
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ));

    // Combine public and protected routes
    let api_routes = Router::new()
        .merge(public_auth_routes)
        .merge(protected_routes);

    // NOTE: `/health` was removed on purpose. `GET /api/status` is the single health
    // + state entry point so clients never observe a torn state between two calls.

    // WebSocket route for real-time updates
    let ws_routes = Router::new()
        .route("/ws", get(handlers::websocket::websocket_handler))
        .with_state(state.clone());

    // Combine all routes
    Router::new()
        .nest("/api", api_routes)
        .merge(ws_routes)
        .layer(
            ServiceBuilder::new()
                .layer(
                    TraceLayer::new_for_http()
                        // Record method + path only. Query strings never reach a span,
                        // so the one-shot WebSocket ticket in `?ticket=` stays out of logs.
                        .make_span_with(|request: &axum::http::Request<_>| {
                            tracing::info_span!(
                                "http",
                                method = %request.method(),
                                path = %request.uri().path(),
                            )
                        })
                        .on_response(
                            DefaultOnResponse::new()
                                .level(tracing::Level::INFO)
                                .latency_unit(LatencyUnit::Millis),
                        ),
                )
                .layer(cors),
        )
        .with_state(state)
}

pub async fn run(vault_path: PathBuf, host: String, port: u16, unlock_timeout: u64) -> Result<()> {
    // Initialize tracing with better formatting (only if not already initialized)
    use tracing_subscriber::{fmt::format::FmtSpan, EnvFilter};

    let _ = tracing_subscriber::fmt()
        .with_target(false)
        .with_thread_ids(false)
        .with_level(true)
        .with_ansi(false) // Disable colors for file logs
        .with_span_events(FmtSpan::NEW | FmtSpan::CLOSE) // Log both span creation and closure
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    let app = create_app(vault_path.clone(), Duration::from_secs(unlock_timeout));

    let addr: SocketAddr = format!("{}:{}", host, port)
        .parse()
        .map_err(|e| ApiError::Internal(format!("Invalid address: {}", e)))?;

    tracing::info!("SecureFox API Server Started");
    tracing::info!("  Listening: {}", addr);
    tracing::info!("  Vault: {}", vault_path.display());
    tracing::info!("  Unlock Timeout: {} seconds", unlock_timeout);
    tracing::info!("{}", "=".repeat(60));

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| ApiError::Internal(format!("Failed to bind: {}", e)))?;

    axum::serve(listener, app)
        .await
        .map_err(|e| ApiError::Internal(format!("Server error: {}", e)))?;

    Ok(())
}
