use axum::extract::{Path, State, Query};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{Engine, engine::general_purpose::STANDARD};
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::storage::{StoreHandle, sqlite::FileChunk};
use super::{AuthResult, PeerScope};

use super::{ApiState, RpcRequest, RpcResponse};
use crate::storage::sqlite::PeerFile;

pub(super) fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/files", get(list))
        .route("/api/v1/files/{id}", get(download).delete(remove))
        .route("/api/v1/files/send", post(send))
        .route("/api/v1/files/chunk", post(transfer_chunk))
}

// The name is display metadata only. Never interpret a peer's string as a path.
pub(super) fn decode_file(name: &str, data: &str) -> Option<Vec<u8>> {
    const MAX: usize = 1024 * 1024;
    if name.trim().is_empty() || name.len() > 255 || matches!(name, "." | "..")
        || name.contains(['/', '\\', ':']) || name.chars().any(char::is_control)
        || data.len() > MAX.div_ceil(3) * 4
    {
        return None;
    }
    STANDARD.decode(data).ok().filter(|bytes| bytes.len() <= MAX)
}

#[derive(Deserialize)]
struct Transfer {
    peer_id: String,
    name: String,
    data: String,
}

async fn send(
    State(state): State<ApiState>,
    Json(file): Json<Transfer>,
) -> Result<Json<bool>, (StatusCode, String)> {
    let p2p = state.p2p.ok_or((StatusCode::SERVICE_UNAVAILABLE, "P2P offline".into()))?;
    let peer = state.peers.resolve(&file.peer_id)
        .filter(|p| p.peer_id == file.peer_id)
        .ok_or((StatusCode::NOT_FOUND, "Unknown peer".into()))?;
    let id: iroh::EndpointId = peer.peer_id.parse()
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid endpoint ID".to_owned()))?;
    let target = peer.endpoint_addr.unwrap_or_else(|| EndpointAddr::from(id));
    if target.id != id || decode_file(&file.name, &file.data).is_none() {
        return Err((StatusCode::BAD_REQUEST, "Invalid destination or file".into()));
    }
    let request = RpcRequest::SendFile { name: file.name, data: file.data };
    match p2p.call_peer(target, request).await {
        Ok(RpcResponse::Ack { ok: true }) => Ok(Json(true)),
        Ok(RpcResponse::Error { code, .. }) => Err((StatusCode::BAD_GATEWAY, code)),
        _ => Err((StatusCode::BAD_GATEWAY, "Transfer not confirmed".into())),
    }
}

async fn list(State(state): State<ApiState>) -> Result<Json<Vec<PeerFile>>, StatusCode> {
    state.store.files().await.map(Json).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

#[derive(Deserialize, Default)]
struct Offset {
    #[serde(default)]
    offset: i64,
}

async fn download(State(state): State<ApiState>, Path(id): Path<i64>, Query(query): Query<Offset>) -> Result<Json<String>, StatusCode> {
    let bytes = state.store.file_part(id, query.offset, None).await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    bytes.map(|b| Json(STANDARD.encode(b))).ok_or(StatusCode::NOT_FOUND)
}

async fn remove(State(state): State<ApiState>, Path(id): Path<i64>) -> Result<Json<bool>, StatusCode> {
    state.store.delete_file(id).await.map(Json).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

#[test]
fn rejects_paths_bad_encoding_and_oversized_input() {
    assert!(decode_file("../test", "YQ==").is_none());
    assert!(decode_file("a", "***").is_none());
    assert!(decode_file("a", &STANDARD.encode(vec![0; 1024 * 1024 + 1])).is_none());
    assert!(decode_file("a", &STANDARD.encode(vec![0; 1024 * 1024])).is_some());
}

#[derive(Serialize, Deserialize)]
struct Piece {
    name: String,
    digest: String,
    size: i64,
    offset: i64,
    data: String,
}

impl Piece {
    fn into_part(self, sender: String) -> Result<FileChunk, String> {
        let bytes = decode_file(&self.name, &self.data).ok_or("Invalid file or chunk")?;
        Ok(FileChunk {
            sender, name: self.name, bytes,
            digest: self.digest, size: self.size, offset: self.offset,
        })
    }
}

#[derive(Deserialize)]
struct Delivery {
    peer_id: String,
    offer: bool,
    part: Piece,
}

async fn transfer_chunk(
    State(state): State<ApiState>, Json(body): Json<Delivery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let peer = state.peers.resolve(&body.peer_id).filter(|p| p.peer_id == body.peer_id)
        .ok_or((StatusCode::NOT_FOUND, "Unknown peer".into()))?;
    if body.offer {
        if !peer.scopes.contains(&PeerScope::FileCollect) {
            return Err((StatusCode::FORBIDDEN, "Enable file_collect for this peer".into()));
        }
        let part = body.part.into_part(format!("out:{}", peer.peer_id))
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        let next = state.store.append_file(part).await.map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        return Ok(Json(json!({"next": next})));
    }
    let p2p = state.p2p.ok_or((StatusCode::SERVICE_UNAVAILABLE, "P2P offline".into()))?;
    let id: iroh::EndpointId = peer.peer_id.parse()
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid endpoint ID".to_string()))?;
    let target = peer.endpoint_addr.unwrap_or_else(|| EndpointAddr::from(id));
    if target.id != id { return Err((StatusCode::BAD_REQUEST, "Endpoint mismatch".into())); }
    let payload_json = serde_json::to_string(&body.part).map_err(|e| (StatusCode::BAD_REQUEST,e.to_string()))?;
    let rpc = RpcRequest::ClientCall { action: "file_upload".into(), payload_json };
    match p2p.call_peer(target, rpc).await {
        Ok(RpcResponse::ClientJson { body_json }) => serde_json::from_str(&body_json)
            .map(Json).map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid acknowledgement".into())),
        Ok(RpcResponse::Error { code, message }) => Err((StatusCode::BAD_GATEWAY, format!("{code}: {message}"))),
        _ => Err((StatusCode::BAD_GATEWAY, "Chunk not confirmed".into())),
    }
}

// Called after transport authentication. Never trust sender/recipient fields
// in the JSON payload, including for remote requests to resume a download.
pub(super) async fn remote(
    store: &StoreHandle, peer_id: &str, action: &str, raw: &str,
) -> Result<Value, String> {
    match action {
        "file_upload" => {
            let piece: Piece = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            let next = store.append_file(piece.into_part(peer_id.to_owned())?)
                .await.map_err(|_| "Chunk rejected, invalid digest or storage full")?;
            Ok(json!({"next": next}))
        }
        "file_offers" => {
            let tag = format!("out:{peer_id}");
            let files: Vec<_> = store.files().await.map_err(|_| "File list unavailable")?
                .into_iter().filter(|row| row.sender == tag).collect();
            Ok(json!({"files": files}))
        }
        "file_download" => {
            #[derive(Deserialize)]
            struct Read { id: i64, offset: i64 }
            let req: Read = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            let bytes = store.file_part(req.id, req.offset, Some(peer_id.to_owned()))
                .await.map_err(|_| "Cannot read file")?.ok_or("No file for this device")?;
            Ok(json!({"data":STANDARD.encode(bytes)}))
        }
        _ => Err("Unknown file action".into()),
    }
}

struct Publish {
    store: StoreHandle,
    peers: super::PeerStore,
    workspace: std::path::PathBuf,
    guard: crate::runtime::SecurityGuardrails,
}

pub(super) fn register_publish(
    plugins: &crate::runtime::PluginRegistry,
    character: &str, peers: super::PeerStore, store: StoreHandle,
    cfg: &crate::runtime::NodeConfig, paths: &crate::storage::DataPaths,
) -> Result<(), String> {
    let tool = Publish {
        store, peers, workspace: cfg.workspace_root.clone(),
        guard: crate::runtime::SecurityGuardrails::default_for_data_dir(
            Some(paths.root()), &cfg.bash.extra_denied_paths, None, true,
        ),
    };
    plugins.register_plugin("core.artifacts", Some(character.to_owned()), vec![std::sync::Arc::new(tool)])?;
    Ok(())
}

impl crate::runtime::HostCapability for Publish {
    fn spec(&self) -> crate::runtime::CapabilitySpec {
        crate::runtime::CapabilitySpec {
            name: "artifact.publish".into(),
            signature: "{ path: string, recipient: string } -> { name, size, digest }".into(),
            description: "Publish a completed workspace file for one paired device by exact ID or unique label. Requires file_collect on that device. Do not publish files without the user's instruction.".into(),
        }
    }

    fn invoke(&self, args: Value) -> crate::runtime::BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            let recipient = args["recipient"].as_str().ok_or("Missing recipient")?;
            let peers = self.peers.list_peers();
            let matches: Vec<_> = peers.iter().filter(|p| p.peer_id == recipient || p.label == recipient).collect();
            if matches.len() != 1 { return Err("Unknown or ambiguous recipient".into()); }
            let id = &matches[0].peer_id;
            if self.peers.check_auth(id, PeerScope::FileCollect) != AuthResult::Allowed {
                return Err("Recipient lacks file_collect".into());
            }
            let source = crate::runtime::tools::guardrails::resolve_guarded_path(
                &self.workspace, args["path"].as_str().ok_or("Missing path")?, &self.guard,
            )?.canonicalize().map_err(|e| e.to_string())?;
            if !source.starts_with(self.workspace.canonicalize().map_err(|e| e.to_string())?)
                || self.guard.is_denied(&source) || !source.is_file() {
                return Err("Expected an allowed file in the workspace".into());
            }
            let name = source.file_name().and_then(|s| s.to_str()).ok_or("Invalid name")?.to_string();
            decode_file(&name, "").ok_or("Invalid name")?;
            let (mut file, size, digest) = tokio::task::spawn_blocking(move || {
                use std::io::{Read, Seek};
                use sha2::{Digest, Sha256};
                let mut file = std::fs::File::open(source)?;
                let size = file.metadata()?.len();
                if size > 134217728 { return Err(std::io::Error::other("File exceeds 128 MiB")); }
                let mut hash = Sha256::new();
                let mut buf = vec![0; 65536];
                let mut limited = (&mut file).take(size);
                loop {
                    let n = limited.read(&mut buf)?;
                    if n == 0 { break; }
                    hash.update(&buf[..n]);
                }
                file.rewind()?;
                let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
                Ok((file, size as i64, digest))
            }).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
            let mut offset = 0i64;
            loop {
                use std::io::{Read, Seek, SeekFrom};
                if self.peers.check_auth(id, PeerScope::FileCollect) != AuthResult::Allowed {
                    return Err("Recipient no longer authorized".into());
                }
                let mut bytes = vec![0; (size - offset).min(1048576) as usize];
                file.seek(SeekFrom::Start(offset as u64)).and_then(|_| file.read_exact(&mut bytes))
                    .map_err(|e| e.to_string())?;
                offset = self.store.append_file(FileChunk {
                    sender:format!("out:{id}"), name:name.clone(), digest:digest.clone(), size, offset, bytes,
                }).await.map_err(|e| e.to_string())?;
                if offset == size { break; }
            }
            Ok(json!({"name":name,"size":size,"digest":digest}))
        })
    }
}
