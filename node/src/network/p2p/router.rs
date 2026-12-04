use std::sync::Arc;

use iroh::{EndpointAddr, EndpointId};
use serde_json::{Value, json};

use crate::runtime::{
    BoxFuture, CapabilitySpec, HostCapability, PluginRegistry, RemoteToolRouter,
};

use super::node::P2pNode;
use super::protocol::{RpcRequest, RpcResponse};

pub const CORE_P2P_PLUGIN_ID: &str = "core.p2p";

/// Bridges `PluginRegistry`'s optional `device` parameter to paired peers over Iroh QUIC.
pub struct IrohRemoteRouter {
    node: P2pNode,
    local_device_id: String,
    local_endpoint_id: String,
}

impl IrohRemoteRouter {
    pub fn new(node: P2pNode) -> Self {
        let local_device_id = node.device_id().to_string();
        let local_endpoint_id = node.endpoint_id();
        Self {
            node,
            local_device_id,
            local_endpoint_id,
        }
    }
}

impl RemoteToolRouter for IrohRemoteRouter {
    fn local_device_id(&self) -> &str {
        &self.local_device_id
    }

    fn local_endpoint_id(&self) -> &str {
        &self.local_endpoint_id
    }

    fn invoke_remote<'a>(
        &'a self,
        device_ref: &'a str,
        tool_name: &'a str,
        args: Value,
        cid_from_runtime: Option<String>,
    ) -> BoxFuture<'a, Result<Value, String>> {
        let node = self.node.clone();
        let device_ref = device_ref.to_string();
        let tool_name = tool_name.to_string();

        Box::pin(async move {
            let target = resolve_target_addr(&node, &device_ref)?;
            let arguments_json = serde_json::to_string(&args)
                .map_err(|e| format!("failed to serialize remote tool args: {e}"))?;

            let resp = node
                .call_peer(
                    target,
                    RpcRequest::InvokeTool {
                        tool_name: tool_name.clone(),
                        arguments_json,
                        character_id: cid_from_runtime,
                    },
                )
                .await?;

            match resp {
                RpcResponse::ToolOutput { output_json } => serde_json::from_str(&output_json)
                    .map_err(|e| format!("invalid JSON output from remote `{tool_name}`: {e}")),
                RpcResponse::Error { code, message } => {
                    Err(format!("remote `{device_ref}` error ({code}): {message}"))
                }
                other => Err(format!(
                    "unexpected RPC response from `{device_ref}` for `{tool_name}`: {other:?}"
                )),
            }
        })
    }
}

fn resolve_target_addr(node: &P2pNode, device_ref: &str) -> Result<EndpointAddr, String> {
    if let Some(peer) = node.peers().resolve(device_ref) {
        if let Some(addr) = peer.endpoint_addr {
            return Ok(addr);
        }
        let id: EndpointId = peer
            .peer_id
            .parse()
            .map_err(|e| format!("invalid EndpointId for peer `{device_ref}`: {e}"))?;
        return Ok(EndpointAddr::from(id));
    }

    // Fallback: allow passing a raw EndpointId directly if known.
    if let Ok(id) = device_ref.parse::<EndpointId>() {
        return Ok(EndpointAddr::from(id));
    }

    Err(format!(
        "unknown device `{device_ref}`; call `devices.list` to see available paired devices"
    ))
}

struct DevicesListTool {
    node: P2pNode,
}

impl HostCapability for DevicesListTool {
    fn spec(&self) -> CapabilitySpec {
        CapabilitySpec {
            name: "devices.list".into(),
            signature: "{} -> { current: { device_id, endpoint_id }, peers: [{ peer_id, label, scopes }] }".into(),
            description: "List the current device and all paired peer devices reachable via the `device` parameter.".into(),
        }
    }

    fn invoke(&self, _args: Value) -> BoxFuture<'_, Result<Value, String>> {
        let node = self.node.clone();
        Box::pin(async move {
            let peers: Vec<Value> = node
                .peers()
                .list_peers()
                .into_iter()
                .map(|p| {
                    json!({
                        "peer_id": p.peer_id,
                        "label": p.label,
                        "scopes": p.scopes,
                    })
                })
                .collect();
            Ok(json!({
                "current": {
                    "device_id": node.device_id(),
                    "endpoint_id": node.endpoint_id(),
                },
                "peers": peers,
            }))
        })
    }
}

/// Attaches transparent `device` parameter routing and registers `devices.list`
/// on `PluginRegistry`.
pub fn attach_p2p_routing(registry: &PluginRegistry, node: P2pNode) -> Result<(), String> {
    registry.set_remote_router(Arc::new(IrohRemoteRouter::new(node.clone())));
    registry.register_plugin(
        CORE_P2P_PLUGIN_ID,
        None,
        vec![Arc::new(DevicesListTool { node })],
    )?;
    Ok(())
}
