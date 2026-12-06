//! Local HTTP/SSE server for desktop/CLI clients and embedded Iroh P2P transport.

pub mod p2p;
pub mod routes_characters;
pub mod routes_config;
pub mod routes_p2p;
pub mod routes_sync;
pub mod state;

use axum::{Json, Router, routing::get};
use serde::Serialize;

pub use p2p::{
    ANIMUS_RPC_ALPN, AuthResult, CORE_P2P_PLUGIN_ID, IncomingNotification, IrohRemoteRouter,
    P2pNode, PeerRecord, PeerScope, PeerStore, RpcRequest, RpcResponse, attach_p2p_routing,
};
pub use state::{ApiState, ServerPushEvent};

#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
    service: &'static str,
}

/// Minimal stateless health router (kept lightweight for smoke tests).
pub fn build_router() -> Router {
    Router::new().route("/health", get(health))
}

/// Full local HTTP + SSE API router for Electron / CLI clients.
pub fn build_api_router(state: ApiState) -> Router {
    Router::new()
        .route("/health", get(health))
        .merge(routes_config::router())
        .merge(routes_characters::router())
        .merge(routes_p2p::router())
        .merge(routes_sync::router())
        .with_state(state)
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "animus-node",
    })
}
