use std::net::SocketAddr;

use animus_node::network::{ApiState, build_api_router};
use animus_node::runtime::{NodeConfig, PluginRegistry, register_coding_tools};
use animus_node::storage::{DataPaths, SqliteStore, StoreHandle};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let addr: SocketAddr = std::env::var("ANIMUS_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_string())
        .parse()
        .expect("ANIMUS_ADDR must be a valid socket address, e.g. 127.0.0.1:8787");

    let paths = DataPaths::resolve_default().expect("resolve Animus data directory");
    paths.ensure_dirs().expect("create Animus data directories");

    let default_ws = std::env::current_dir().unwrap_or_else(|_| paths.root().to_path_buf());
    let config_path = paths.root().join("config.json");
    let config =
        NodeConfig::load_or_create(&config_path, default_ws).expect("load or create config.json");

    let store = StoreHandle::spawn(
        SqliteStore::open_in_data_dir(&paths).expect("open local SQLite ledger"),
    );

    let plugins = PluginRegistry::new();
    plugins
        .register_tool_docs_capability()
        .expect("register get-tool-docs");
    register_coding_tools(
        &plugins,
        config.workspace_root.clone(),
        paths.blobs_dir.clone(),
        None,
    )
    .expect("register built-in coding tools");

    let state = ApiState::new(paths.clone(), store, plugins, config);
    let listener = TcpListener::bind(addr)
        .await
        .expect("failed to bind local HTTP listener");

    println!(
        "animus-node listening on http://{} (data: {})",
        listener.local_addr().unwrap(),
        paths.root().display()
    );

    axum::serve(listener, build_api_router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("HTTP server exited with error");
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
