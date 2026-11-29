//! drixd — the DrixDB server.

mod api;
mod backup;
mod config;
mod realtime;
mod rest;
mod state;
mod studio;
mod token;

use axum::http::{HeaderValue, Method};
use axum::routing::{get, post, put};
use axum::Router;
use clap::Parser;
use config::{Args, Config};
use drix_engine::{Engine, EngineOptions};
use drix_storage::StoreOptions;
use state::AppState;
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

fn router(state: Arc<AppState>) -> Router {
    let cors = if state.config.cors_origins.iter().any(|o| o == "*") {
        CorsLayer::new().allow_origin(Any).allow_methods(Any).allow_headers(Any).expose_headers(Any)
    } else {
        let origins: Vec<HeaderValue> = state.config.cors_origins.iter().filter_map(|o| o.parse().ok()).collect();
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods([Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE])
            .allow_headers(Any)
            .expose_headers(Any)
    };
    let v1 = Router::new()
        .route("/health", get(api::health))
        .route("/auth/login", post(api::login))
        .route("/auth/me", get(api::me))
        .route("/sql", post(api::sql))
        .route("/sessions", post(api::create_session))
        .route("/sessions/{id}", axum::routing::delete(api::close_session))
        .route("/schema", get(api::schema))
        .route("/history", get(api::history).delete(api::clear_history))
        .route("/saved-queries", get(api::list_saved).post(api::upsert_saved))
        .route("/saved-queries/{id}", put(api::upsert_saved).delete(api::delete_saved))
        .route("/api-keys", get(api::list_keys).post(api::create_key))
        .route("/api-keys/{id}", axum::routing::delete(api::delete_key))
        .route("/metrics", get(api::metrics))
        .route("/logs", get(api::logs))
        .route("/backups", get(api::list_backups).post(api::create_backup))
        .route("/backups/{id}", axum::routing::delete(api::delete_backup))
        .route("/backups/{id}/restore", post(api::restore_backup))
        .route("/backups/{id}/download", get(api::download_backup))
        .route("/rest/{table}", get(rest::get).post(rest::post).patch(rest::patch).delete(rest::delete))
        .route("/realtime", get(realtime::handler))
        .route("/databases", get(api::list_databases).post(api::create_database))
        .route("/databases/{name}", axum::routing::delete(api::delete_database));
    Router::new()
        .nest("/v1", v1)
        .fallback(studio::serve)
        .layer(CompressionLayer::new())
        .layer(cors)
        .with_state(state)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_target(false)
        .init();
    let args = Args::parse();
    let config = match Config::load(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = std::fs::create_dir_all(&config.data_dir) {
        eprintln!("error: cannot create data directory {}: {e}", config.data_dir.display());
        std::process::exit(2);
    }
    let opts: EngineOptions = EngineOptions {
        store: StoreOptions {
            cache_pages: (config.cache_mb * 1024 * 1024 / drix_storage::PAGE_SIZE).max(64),
            fsync: config.fsync,
            ..Default::default()
        },
        admin_password: args.admin_password.clone(),
        ..Default::default()
    };
    let (engine, boot) = match Engine::open(&config.data_dir, opts.clone()) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("error: cannot open database in {}: {e}", config.data_dir.display());
            std::process::exit(1);
        }
    };
    let db_opts = EngineOptions { admin_password: None, ..opts };
    let state = match AppState::new(engine, config.clone(), db_opts) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    if let Some(b) = &boot {
        println!();
        println!("  New database created in {}", config.data_dir.display());
        println!("  Superuser:  {}", b.admin_user);
        if args.admin_password.is_some() {
            println!("  Password:   (the one you passed with --admin-password)");
        } else {
            println!("  Password:   {}", b.admin_password);
            println!("  Save this password now — it is only shown once.");
        }
        println!();
    }
    state::spawn_background(state.clone());
    let addr: SocketAddr = match format!("{}:{}", config.host, config.port).parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: invalid listen address: {e}");
            std::process::exit(2);
        }
    };
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: cannot listen on {addr}: {e}");
            std::process::exit(1);
        }
    };
    state.log("info", format!("DrixDB {} listening on http://{addr}", env!("CARGO_PKG_VERSION")));
    state.log("info", format!("Studio: http://{addr}/   API: http://{addr}/v1"));
    let names: Vec<String> = state.all_dbs().iter().map(|d| d.name.clone()).collect();
    state.log("info", format!("databases: {}", names.join(", ")));
    let app = router(state.clone());
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
        eprintln!("server error: {e}");
    }
    state.log("info", "shutting down, checkpointing the databases");
    for db in state.all_dbs() {
        if let Err(e) = db.engine.checkpoint() {
            eprintln!("checkpoint of {} failed: {e}", db.name);
        }
    }
}
