use std::net::SocketAddr;

use animus_node::network::{ApiState, P2pNode, PeerStore, attach_p2p_routing, build_api_router};
use animus_node::runtime::{
    NodeConfig, PluginRegistry, SecurityGuardrails, register_coding_tools_with_guardrails,
};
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

    let listener = TcpListener::bind(addr)
        .await
        .expect("failed to bind local HTTP listener");
    let bound_addr = listener.local_addr().expect("resolve local listener addr");

    let plugins = PluginRegistry::new();
    plugins
        .register_tool_docs_capability()
        .expect("register get-tool-docs");
    let (completion_tx, completion_rx) = tokio::sync::mpsc::channel(64);
    let guardrails = SecurityGuardrails::default_for_data_dir(
        Some(paths.root()),
        &config.bash.extra_denied_paths,
        Some(bound_addr.port()),
        config.bash.sandbox_enabled,
    );
    register_coding_tools_with_guardrails(
        &plugins,
        config.workspace_root.clone(),
        paths.blobs_dir.clone(),
        guardrails,
        Some(completion_tx),
    )
    .expect("register built-in coding tools");

    let peers = PeerStore::load_or_empty(paths.root().join("peers.json"))
        .expect("load or initialize peers.json");

    // Start embedded Iroh P2P node; failure never blocks local startup (AGENTS.md §4).
    let mut state = ApiState::new(paths.clone(), store.clone(), plugins.clone(), config.clone());
    if std::env::var("ANIMUS_DISABLE_API_AUTH").as_deref() != Ok("1") {
        let token = std::env::var("ANIMUS_API_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "{}{}",
                    uuid::Uuid::new_v4().simple(),
                    uuid::Uuid::new_v4().simple()
                )
            });
        let token_path = paths.root().join("api.token");
        write_secret_file(&token_path, &token);
        state = state.with_api_token(token);
    }
    match P2pNode::start_with_settings(
        &config.device_id,
        &paths.device_key,
        peers,
        store,
        plugins.clone(),
        None,
        &config.p2p,
    )
    .await
    {
        Ok(p2p) => {
            println!("iroh p2p ready: endpoint_id={}", p2p.endpoint_id());
            attach_p2p_routing(&plugins, p2p.clone()).expect("attach P2P tool routing");
            state = state.with_p2p(p2p);
        }
        Err(err) => {
            eprintln!("warning: iroh p2p failed to start (continuing offline): {err}");
        }
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    state.spawn_background_services(shutdown_rx);
    let _task_worker = state.spawn_task_completion_worker(completion_rx);

    println!(
        "animus-node listening on http://{} (data: {})",
        bound_addr,
        paths.root().display()
    );

    axum::serve(listener, build_api_router(state))
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            let _ = shutdown_tx.send(true);
        })
        .await
        .expect("HTTP server exited with error");
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

fn write_secret_file(path: &std::path::Path, secret: &str) {
    if let Err(err) = std::fs::write(path, format!("{secret}\n")) {
        eprintln!("warning: failed to write {}: {err}", path.display());
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}
