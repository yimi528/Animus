//! Approval is an additional gate on the executing node. A human decision
//! never replaces peer authorization, the command guard or the OS sandbox.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{NodeConfig, tools::match_high_risk_command};
use crate::storage::StoreHandle;

pub fn mutating(tool: &str) -> bool {
    matches!(tool, "bash" | "write" | "edit" | "task.kill" | "task_kill")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

#[derive(Serialize, Clone)]
pub struct Request {
    pub id: Uuid,
    tool: String,
    character: Option<String>,
    requester: Option<String>,
    device: String,
    arguments: Value,
    high_risk: bool,
    expires_at: u64,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Deny,
    Once,
    FiveMinutes,
}

#[derive(Deserialize)]
pub struct Decision {
    pub id: Uuid,
    pub choice: Choice,
}

struct Pending {
    request: Request,
    deadline: Instant,
    tx: oneshot::Sender<(Choice, String)>,
}

#[derive(Default)]
struct Queue {
    pending: BTreeMap<Uuid, Pending>,
    grants: BTreeMap<[u8; 32], Instant>,
}

impl Queue {
    fn prune(&mut self) {
        let time = Instant::now();
        self.pending.retain(|_, p| !p.tx.is_closed() && p.deadline > time);
        self.grants.retain(|_, expiry| *expiry > time);
    }
}

pub struct ApprovalCenter {
    config: Arc<RwLock<NodeConfig>>,
    queue: Mutex<Queue>,
    store: StoreHandle,
}

impl ApprovalCenter {
    pub fn new(store: StoreHandle, config: Arc<RwLock<NodeConfig>>) -> Self {
        Self { config, queue: Mutex::default(), store }
    }

    pub fn pending(&self) -> Vec<Request> {
        let mut queue = self.queue.lock().unwrap();
        queue.prune();
        queue.pending.values().map(|p| p.request.clone()).collect()
    }

    pub fn clear_grants(&self) {
        self.queue.lock().unwrap().grants.clear();
    }

    pub fn grant_count(&self) -> usize {
        let mut queue = self.queue.lock().unwrap();
        queue.prune();
        queue.grants.len()
    }

    pub fn decide(&self, decision: Decision, actor: &str) -> Result<(), &'static str> {
        let mut queue = self.queue.lock().unwrap();
        queue.prune();
        let p = queue.pending.get(&decision.id).ok_or("Expired or already handled")?;
        if p.request.requester.as_deref() == Some(actor) {
            return Err("Cannot approve your own request");
        }
        if decision.choice == Choice::FiveMinutes && (p.request.high_risk || actor != "desktop") {
            return Err("This request requires a one-time decision");
        }
        let pending = queue.pending.remove(&decision.id).unwrap();
        pending.tx.send((decision.choice, actor.to_owned())).map_err(|_| "Request cancelled")
    }

    async fn log(&self, req: &Request, action: &str, actor: Option<&str>) -> Result<(), String> {
        self.store.log_approval(json!({
            "id": req.id, "tool": req.tool, "character": req.character, "device": req.device,
            "requester": req.requester, "time": now(), "action": action, "actor": actor,
        })).await.map_err(|e| e.to_string())
    }

    pub async fn finished(&self, req: &Request, ok: bool) {
        if let Err(e) = self.log(req, if ok { "returned" } else { "failed" }, None).await {
            eprintln!("Could not persist approval result: {e}");
        }
    }

    pub async fn authorize(
        &self, tool: &str, args: &Value, character: Option<&str>, peer: Option<&str>,
    ) -> Result<Option<(&Self, Request)>, String> {
        if !mutating(tool) { return Ok(None); }
        let high_risk = tool == "bash" && args.get("command").and_then(Value::as_str)
            .is_some_and(|cmd| !match_high_risk_command(cmd).is_empty());
        let device = {
            let config = self.config.read().map_err(|_| "approval config unavailable")?;
            if !high_risk && !config.bash.review_all_mutations { return Ok(None); }
            config.device_id.clone()
        };
        let fingerprint = serde_json::to_vec(&(tool, args, character, peer, &device))
            .map_err(|e| e.to_string())?;
        if fingerprint.len() > 128 * 1024 {
            return Err("Arguments too large for human review".into());
        }
        let key: [u8; 32] = Sha256::digest(fingerprint).into();
        let timeout = Duration::from_secs(if peer.is_some() { 20 } else { 45 });
        let req = Request {
            id: Uuid::now_v7(), character: character.map(str::to_owned),
            requester: peer.map(str::to_owned), device, tool: tool.into(),
            arguments: args.clone(), high_risk, expires_at: now() + timeout.as_millis() as u64,
        };

        let reuse = {
            let mut queue = self.queue.lock().unwrap();
            queue.prune();
            !high_risk && queue.grants.contains_key(&key)
        };
        if reuse {
            self.log(&req, "temporary", None).await?;
            return Ok(Some((self, req)));
        }

        self.log(&req, "requested", None).await?;
        let (tx, rx) = oneshot::channel();
        {
            let mut queue = self.queue.lock().unwrap();
            queue.prune();
            if queue.pending.len() >= 32 { return Err("Approval queue full".into()); }
            queue.pending.insert(req.id, Pending {
                request: req.clone(), deadline: Instant::now() + timeout, tx,
            });
        }
        let result = tokio::time::timeout(timeout, rx).await;
        self.queue.lock().unwrap().pending.remove(&req.id);
        let Ok(Ok((choice, actor))) = result else {
            self.log(&req, "expired", None).await?;
            return Err("Approval expired".into());
        };
        let action = match choice {
            Choice::Deny => "denied",
            Choice::Once => "approved",
            Choice::FiveMinutes => "granted",
        };
        self.log(&req, action, Some(&actor)).await?;
        match choice {
            Choice::Deny => return Err("Operation denied by user".into()),
            Choice::Once => {}
            Choice::FiveMinutes => {
                self.queue.lock().unwrap().grants.insert(key, Instant::now() + Duration::from_secs(300));
            }
        }
        Ok(Some((self, req)))
    }
}
