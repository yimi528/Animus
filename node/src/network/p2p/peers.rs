use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Explicit authorization scopes for paired peer devices.
/// Network connectivity alone never implies permission (AGENTS.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerScope {
    Capabilities,
    ClientInbox,
    ClientChat,
    ClientAdmin,
    ApproveOperations,
    ExperiencePull,
    Notify,
    FileReceive,
    FileCollect,
    RpcTool,
    /// Explicit elevated scope required for remote shell/write/edit mutations.
    RpcShell,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRecord {
    pub peer_id: String,
    pub label: String,
    pub scopes: BTreeSet<PeerScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_addr: Option<EndpointAddr>,
    pub added_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthResult {
    Allowed,
    UnauthorizedPeer,
    ForbiddenScope,
}

/// Volatile hand-off only. Restart, cancellation or a new invitation invalidates the token.
struct Invitation {
    token: Uuid,
    expires: std::time::Instant,
    candidate: Option<String>,
}

/// Persistent paired-peer allowlist (`peers.json`) with hot updates.
#[derive(Clone)]
pub struct PeerStore {
    path: PathBuf,
    invitation: Arc<std::sync::Mutex<Option<Invitation>>>,
    peers: Arc<RwLock<BTreeMap<String, PeerRecord>>>,
}

impl PeerStore {
    pub fn load_or_empty(path: PathBuf) -> Result<Self, String> {
        let initial = if path.is_file() {
            let raw = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
            let list: Vec<PeerRecord> = serde_json::from_str(&raw)
                .map_err(|e| format!("failed to parse `{}`: {e}", path.display()))?;
            list.into_iter()
                .map(|p| (p.peer_id.clone(), p))
                .collect::<BTreeMap<_, _>>()
        } else {
            BTreeMap::new()
        };

        Ok(Self {
            path,
            invitation: Arc::default(),
            peers: Arc::new(RwLock::new(initial)),
        })
    }

    pub fn invite(&self) -> Uuid {
        let token = Uuid::new_v4();
        *self.invitation.lock().unwrap() = Some(Invitation {
            token, candidate: None,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(120),
        });
        token
    }

    pub(super) fn claim(&self, token: Uuid, remote: &str) -> bool {
        let mut guard = self.invitation.lock().unwrap();
        let Some(slot) = guard.as_mut() else { return false };
        if slot.token != token || std::time::Instant::now() >= slot.expires {
            return false;
        }
        if let Some(candidate) = &slot.candidate {
            return candidate == remote;
        }
        if self.peers.read().unwrap().contains_key(remote) {
            return false;
        }
        slot.candidate = Some(remote.to_owned());
        true
    }

    pub fn candidate(&self, token: Uuid) -> Option<Option<String>> {
        self.invitation.lock().unwrap().as_ref()
            .filter(|i| i.token == token && std::time::Instant::now() < i.expires)
            .map(|i| i.candidate.clone())
    }

    pub fn finish_invite(&self, token: Uuid, accept: Option<&str>) -> Result<(), String> {
        let mut guard = self.invitation.lock().unwrap();
        let slot = guard.as_ref().filter(|i| i.token == token).ok_or("Invalid invitation")?;
        if let Some(id) = accept {
            if slot.candidate.as_deref() != Some(id) || std::time::Instant::now() >= slot.expires {
                return Err("Candidate changed or invitation expired".into());
            }
            let mut peers = self.peers.write().unwrap();
            if peers.contains_key(id) {
                return Err("Already paired".into());
            }
            let mut next = peers.clone();
            next.insert(id.to_owned(), PeerRecord {
                peer_id: id.to_owned(),
                label: format!("Android · {}", id.chars().take(8).collect::<String>()),
                scopes: [PeerScope::Capabilities, PeerScope::ClientChat].into_iter().collect(),
                endpoint_addr: None,
                added_at: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64,
            });
            save_peers_atomic(&self.path, &next.values().cloned().collect::<Vec<_>>())?;
            *peers = next;
        }
        *guard = None;
        Ok(())
    }

    pub fn upsert_peer(
        &self,
        peer_id: impl Into<String>,
        label: impl Into<String>,
        scopes: impl IntoIterator<Item = PeerScope>,
    ) -> Result<PeerRecord, String> {
        self.upsert_peer_with_addr(peer_id, label, scopes, None)
    }

    pub fn upsert_peer_with_addr(
        &self,
        peer_id: impl Into<String>,
        label: impl Into<String>,
        scopes: impl IntoIterator<Item = PeerScope>,
        endpoint_addr: Option<EndpointAddr>,
    ) -> Result<PeerRecord, String> {
        let peer_id = peer_id.into();
        if peer_id.trim().is_empty() {
            return Err("peer_id must not be empty".to_string());
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        let record = PeerRecord {
            peer_id: peer_id.clone(),
            label: label.into(),
            scopes: scopes.into_iter().collect(),
            endpoint_addr,
            added_at: now_ms,
        };

        let snapshot = {
            let mut guard = self.peers.write().unwrap();
            guard.insert(peer_id, record.clone());
            guard.values().cloned().collect::<Vec<_>>()
        };

        save_peers_atomic(&self.path, &snapshot)?;
        Ok(record)
    }

    pub fn remove_peer(&self, peer_id: &str) -> Result<bool, String> {
        let (removed, snapshot) = {
            let mut guard = self.peers.write().unwrap();
            let existed = guard.remove(peer_id).is_some();
            (existed, guard.values().cloned().collect::<Vec<_>>())
        };
        if removed {
            save_peers_atomic(&self.path, &snapshot)?;
        }
        Ok(removed)
    }

    pub fn list_peers(&self) -> Vec<PeerRecord> {
        self.peers.read().unwrap().values().cloned().collect()
    }

    /// Resolves a paired device by exact `peer_id` or case-insensitive `label`.
    pub fn resolve(&self, device_ref: &str) -> Option<PeerRecord> {
        let guard = self.peers.read().unwrap();
        if let Some(rec) = guard.get(device_ref) {
            return Some(rec.clone());
        }
        let needle = device_ref.trim();
        guard
            .values()
            .find(|rec| rec.label.eq_ignore_ascii_case(needle))
            .cloned()
    }

    pub fn check_auth(&self, peer_id: &str, required: PeerScope) -> AuthResult {
        let guard = self.peers.read().unwrap();
        match guard.get(peer_id) {
            None => AuthResult::UnauthorizedPeer,
            Some(rec) if rec.scopes.contains(&required) => AuthResult::Allowed,
            Some(_) => AuthResult::ForbiddenScope,
        }
    }
}

fn save_peers_atomic(path: &Path, peers: &[PeerRecord]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("create peers dir: {e}"))?;
    }
    let body =
        serde_json::to_string_pretty(peers).map_err(|e| format!("serialize peers.json: {e}"))?;
    let tmp = path.with_file_name(format!(".peers.json.tmp-{}", Uuid::now_v7()));
    let res = (|| -> Result<(), String> {
        let mut f = File::create(&tmp).map_err(|e| format!("create tmp peers: {e}"))?;
        f.write_all(body.as_bytes())
            .map_err(|e| format!("write tmp peers: {e}"))?;
        f.sync_all().map_err(|e| format!("fsync tmp peers: {e}"))?;
        drop(f);
        fs::rename(&tmp, path).map_err(|e| format!("rename tmp peers: {e}"))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}
