use std::net::SocketAddr;

use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let addr: SocketAddr = std::env::var("ANIMUS_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_string())
        .parse()
        .expect("ANIMUS_ADDR must be a valid socket address, e.g. 127.0.0.1:8787");

    let listener = TcpListener::bind(addr)
        .await
        .expect("failed to bind local HTTP listener");

    println!("animus-node listening on http://{}", listener.local_addr().unwrap());

    axum::serve(listener, animus_node::network::build_router())
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("HTTP server exited with error");
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
