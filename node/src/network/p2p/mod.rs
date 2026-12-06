//! Embedded Iroh P2P transport, persistent device identity, peer authorization
//! allowlist, and lightweight JSON-over-QUIC RPCs.

pub mod identity;
pub mod node;
pub mod peers;
pub mod protocol;
pub mod router;

pub use identity::load_or_create_secret_key;
pub use node::{ClientRpcHandler, IncomingNotification, P2pNode};
pub use peers::{AuthResult, PeerRecord, PeerScope, PeerStore};
pub use protocol::{ANIMUS_RPC_ALPN, RpcRequest, RpcResponse};
pub use router::{
    CORE_P2P_PLUGIN_ID, IrohRemoteRouter, attach_p2p_routing, register_plugin_discover_tool,
};
