use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::EventEnvelope;
use crate::runtime::RegisteredPluginInfo;

use super::peers::PeerScope;

pub const ANIMUS_RPC_ALPN: &[u8] = b"animus/rpc/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RpcRequest {
    GetCapabilities,
    SendFile { name: String, data: String },
    PullExperienceTail {
        character_id: String,
        experience_id: Uuid,
        #[serde(default)]
        after_event_id: Option<Uuid>,
    },
    Notify {
        character_id: String,
        #[serde(default)]
        experience_id: Option<Uuid>,
        message: String,
    },
    InvokeTool {
        tool_name: String,
        arguments_json: String,
        #[serde(default)]
        character_id: Option<String>,
    },
    /// Lightweight peer client API call (characters, memory, settings, compact/dream).
    ClientCall {
        action: String,
        #[serde(default)]
        payload_json: String,
    },
    /// Streaming chat turn over a single Iroh bidirectional QUIC stream (NDJSON lines).
    #[serde(alias = "client_chat_stream_v2")]
    ClientChatStream {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<Uuid>,
        character_id: String,
        content: String,
    },
}

impl RpcRequest {
    pub fn required_scope(&self) -> PeerScope {
        match self {
            RpcRequest::GetCapabilities => PeerScope::Capabilities,
            RpcRequest::ClientChatStream { .. } => PeerScope::ClientChat,
            RpcRequest::ClientCall { action, .. } => match action.as_str() {
                "list_approvals" | "decide_approval" => PeerScope::ApproveOperations,
                "get_node_info" => PeerScope::Capabilities,
                "file_upload" => PeerScope::FileReceive,
                "file_offers" | "file_download" => PeerScope::FileCollect,
                "list_characters" | "get_active_stream" | "accept_mobile_chat" => {
                    PeerScope::ClientChat
                }
                "list_inbox" | "read_inbox" | "wait_inbox" => PeerScope::ClientInbox,
                "get_memory"
                | "put_memory"
                | "create_character"
                | "patch_character"
                | "delete_character"
                | "trigger_compact"
                | "trigger_dream" => PeerScope::ClientAdmin,
                // Fail closed: any unknown/future client action requires highest client scope.
                _ => PeerScope::ClientAdmin,
            },
            RpcRequest::PullExperienceTail { .. } => PeerScope::ExperiencePull,
            RpcRequest::SendFile { .. } => PeerScope::FileReceive,
            RpcRequest::Notify { .. } => PeerScope::Notify,
            RpcRequest::InvokeTool { .. } => PeerScope::RpcTool,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RpcResponse {
    Capabilities {
        device_id: String,
        endpoint_id: String,
        tools: Vec<String>,
        #[serde(default)]
        plugins: Vec<RegisteredPluginInfo>,
    },
    /// Stream events fetched directly from a peer before cloud sync completes.
    /// Explicitly marked `provisional: true` (AGENTS.md §5.2).
    ExperienceTail {
        character_id: String,
        experience_id: Uuid,
        provisional: bool,
        events: Vec<EventEnvelope>,
    },
    Ack {
        ok: bool,
    },
    ToolOutput {
        output_json: String,
    },
    ClientJson {
        body_json: String,
    },
    Error {
        code: String,
        message: String,
    },
}
