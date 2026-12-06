use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc, watch};

use crate::core::{CoreState, SyncChannel};
use crate::network::p2p::{P2pNode, PeerStore};
use crate::runtime::{
    BackgroundCoordinator, CharacterConfig, CharacterRuntime, ConflictFixEngine, DreamOutcome,
    DreamingEngine, JsSandbox, LlmProvider, NodeConfig, PendingMeteredPrompt, PluginManager,
    PluginRegistry, ResponsesClient, RuntimeStreamEvent, SecurityGuardrails, StreamUploadOutcome,
    TaskCompletionNotice, register_memory_tools,
};
use crate::storage::{DataPaths, StoreHandle};

/// Server-pushed proactive events streamed to connected clients via
/// `GET /api/v1/events/stream`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerPushEvent {
    BackgroundTaskFinished {
        character_id: Option<String>,
        task_id: String,
        command: String,
        exit_code: Option<i32>,
        killed: bool,
    },
    CharacterStream {
        character_id: String,
        event: RuntimeStreamEvent,
    },
    MeteredPromptPending {
        prompt: PendingMeteredPrompt,
    },
}

/// Shared application state for the local HTTP/SSE API server.
#[derive(Clone)]
pub struct ApiState {
    pub paths: DataPaths,
    pub store: StoreHandle,
    pub plugins: PluginRegistry,
    pub plugin_manager: PluginManager,
    pub config: Arc<RwLock<NodeConfig>>,
    pub peers: PeerStore,
    pub p2p: Option<P2pNode>,
    pub coordinator: BackgroundCoordinator,
    /// Per-character cached live runtimes so append-only `LocalContext` (Prefix Cache)
    /// stays warm across turns and same-character messages/wakeups serialize cleanly.
    runtimes: Arc<Mutex<HashMap<String, Arc<AsyncMutex<CharacterRuntime>>>>>,
    /// Characters marked for reload on next serialized acquisition (never drops the mutex).
    stale_runtimes: Arc<Mutex<HashSet<String>>>,
    events_tx: broadcast::Sender<ServerPushEvent>,
    /// Optional custom provider (used by tests or custom backends).
    pub llm_override: Option<Arc<dyn LlmProvider>>,
    /// Optional Bearer token required for local HTTP API requests (except `/health`).
    api_token: Option<String>,
}

impl ApiState {
    pub fn new(
        paths: DataPaths,
        store: StoreHandle,
        plugins: PluginRegistry,
        config: NodeConfig,
    ) -> Self {
        let peers = PeerStore::load_or_empty(paths.root().join("peers.json"))
            .expect("load or initialize peers.json");
        let guardrails = SecurityGuardrails::default_for_data_dir(
            Some(paths.root()),
            &config.bash.extra_denied_paths,
            None,
            config.bash.sandbox_enabled,
        );
        let plugin_manager = PluginManager::new(paths.root(), plugins.clone(), guardrails);
        let config = Arc::new(RwLock::new(config));
        let coordinator = BackgroundCoordinator::new(paths.clone(), store.clone(), Arc::clone(&config));
        let (events_tx, _) = broadcast::channel(256);
        Self {
            paths,
            store,
            plugins,
            plugin_manager,
            config,
            peers,
            p2p: None,
            coordinator,
            runtimes: Arc::new(Mutex::new(HashMap::new())),
            stale_runtimes: Arc::new(Mutex::new(HashSet::new())),
            events_tx,
            llm_override: None,
            api_token: None,
        }
    }

    pub fn with_api_token(mut self, token: impl Into<String>) -> Self {
        let token = token.into();
        if !token.trim().is_empty() {
            self.api_token = Some(token);
        }
        self
    }

    pub fn api_token(&self) -> Option<&str> {
        self.api_token.as_deref()
    }

    pub fn with_cloud_http_client(mut self, client: reqwest::Client) -> Self {
        self.coordinator = self.coordinator.with_http_client(client);
        self
    }

    pub fn with_p2p(mut self, p2p: P2pNode) -> Self {
        self.peers = p2p.peers().clone();
        self.p2p = Some(p2p);
        self
    }

    pub fn with_llm_override(mut self, llm: Arc<dyn LlmProvider>) -> Self {
        self.llm_override = Some(llm);
        self
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<ServerPushEvent> {
        self.events_tx.subscribe()
    }

    pub fn publish_event(&self, event: ServerPushEvent) {
        let _ = self.events_tx.send(event);
    }

    /// Returns the cached live `CharacterRuntime` for `character_id`, loading it
    /// once on first access. Different characters run concurrently; same-character
    /// turns and background wakeups serialize via the per-character `AsyncMutex`.
    /// If the character was marked stale via `evict_runtime`, reloads in place
    /// while holding the unique mutex so two instances can never run concurrently.
    pub async fn get_or_load_runtime(
        &self,
        character_id: &str,
    ) -> Result<Arc<AsyncMutex<CharacterRuntime>>, String> {
        let existing = self.runtimes.lock().unwrap().get(character_id).cloned();
        if let Some(rt_arc) = existing {
            let needs_reload = self
                .stale_runtimes
                .lock()
                .unwrap()
                .contains(character_id);
            if needs_reload {
                let mut guard = rt_arc.lock().await;
                if self.stale_runtimes.lock().unwrap().remove(character_id) {
                    *guard = self.open_character_runtime(character_id).await?;
                }
            }
            return Ok(rt_arc);
        }

        let loaded = self.open_character_runtime(character_id).await?;
        let mut guard = self.runtimes.lock().unwrap();
        self.stale_runtimes.lock().unwrap().remove(character_id);
        let entry = guard
            .entry(character_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(loaded)));
        Ok(Arc::clone(entry))
    }

    /// Marks a single character's cached runtime stale so the next turn reloads
    /// it in-place under the existing per-character mutex without breaking
    /// serialization for any in-flight turn.
    pub fn evict_runtime(&self, character_id: &str) {
        if self.runtimes.lock().unwrap().contains_key(character_id) {
            self.stale_runtimes
                .lock()
                .unwrap()
                .insert(character_id.to_string());
        }
    }

    /// Marks all cached runtimes stale (e.g. after hot-reloading global config).
    pub fn evict_all_runtimes(&self) {
        let keys: Vec<String> = self.runtimes.lock().unwrap().keys().cloned().collect();
        let mut stale = self.stale_runtimes.lock().unwrap();
        stale.extend(keys);
    }

    /// Spawns a background loop that receives completed `bash` task notices,
    /// publishes a server push event, and wakes the owning character's cached runtime.
    pub fn spawn_task_completion_worker(
        &self,
        mut rx: mpsc::Receiver<TaskCompletionNotice>,
    ) -> tokio::task::JoinHandle<()> {
        let state = self.clone();
        tokio::spawn(async move {
            while let Some(notice) = rx.recv().await {
                state.publish_event(ServerPushEvent::BackgroundTaskFinished {
                    character_id: notice.character_id.clone(),
                    task_id: notice.task_id.clone(),
                    command: notice.command.clone(),
                    exit_code: notice.exit_code,
                    killed: notice.killed,
                });

                let Some(cid) = notice.character_id.clone() else {
                    continue;
                };
                let task_state = state.clone();
                tokio::spawn(async move {
                    let Ok(rt_arc) = task_state.get_or_load_runtime(&cid).await else {
                        return;
                    };

                    let (stream_tx, mut stream_rx) = mpsc::channel::<RuntimeStreamEvent>(64);
                    let forward_state = task_state.clone();
                    let forward_cid = cid.clone();
                    let forward_task = tokio::spawn(async move {
                        while let Some(ev) = stream_rx.recv().await {
                            forward_state.publish_event(ServerPushEvent::CharacterStream {
                                character_id: forward_cid.clone(),
                                event: ev,
                            });
                        }
                    });

                    let mut rt = rt_arc.lock().await;
                    if let Err(err) = rt
                        .handle_task_completion_stream(&notice, true, stream_tx.clone())
                        .await
                    {
                        let _ = stream_tx
                            .send(RuntimeStreamEvent::Error { message: err })
                            .await;
                    }
                    drop(rt);
                    drop(stream_tx);
                    let _ = forward_task.await;
                });
            }
        })
    }

    /// Runs one Priority sync round and automatically resolves any open memory
    /// conflicts via isolated `ConflictFixEngine`, evicting affected cached runtimes
    /// and pushing the atomic resolution back to the cloud ledger.
    pub async fn sync_priority_and_fix_once(&self) -> Result<usize, String> {
        let Some((_acked, rejected, pulled)) = self.coordinator.sync_priority_once().await? else {
            return Ok(0);
        };
        if rejected == 0 && pulled == 0 {
            return Ok(0);
        }
        self.run_post_sync_fix_and_refresh(pulled).await
    }

    pub async fn run_post_sync_fix_and_refresh(&self, pulled: usize) -> Result<usize, String> {
        let characters = self.list_characters()?;
        let device_id = self.config_snapshot().device_id;
        let llm = self.current_llm();
        let mut total_resolved = 0usize;

        for ch in characters {
            match ConflictFixEngine::resolve_open_conflicts(
                &ch.character_id,
                &device_id,
                &ch.model,
                &self.store,
                &llm,
            )
            .await
            {
                Ok(outcome) => {
                    if !outcome.resolved_conflict_ids.is_empty() {
                        total_resolved += outcome.resolved_conflict_ids.len();
                        self.evict_runtime(&ch.character_id);
                    }
                }
                Err(err) => {
                    eprintln!(
                        "warning: conflict fix failed for character `{}`: {err}",
                        ch.character_id
                    );
                }
            }
        }

        if total_resolved > 0 {
            let _ = self.coordinator.sync_priority_once().await?;
        }

        // Refresh warm cached runtimes so remote Memory updates rebuild context
        // and remote Experience updates append directory hints (AGENTS.md §6.3).
        if pulled > 0 {
            let cached: Vec<(String, Arc<AsyncMutex<CharacterRuntime>>)> = self
                .runtimes
                .lock()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect();
            for (cid, rt_arc) in cached {
                if self.stale_runtimes.lock().unwrap().contains(&cid) {
                    continue;
                }
                let mut rt = rt_arc.lock().await;
                if let Err(err) = rt.refresh_from_ledger().await {
                    eprintln!("warning: failed to refresh runtime `{cid}` after sync: {err}");
                }
            }
        }
        Ok(total_resolved)
    }

    /// Runs incremental Dreaming for all characters that have undigested Stream
    /// events. When cloud sync is configured, acquires a global exclusive
    /// `LeaseGuard` (`dream:<character_id>`) so only one online device runs Dreaming.
    pub async fn run_scheduled_dreaming_once(&self) -> Result<usize, String> {
        let characters = self.list_characters()?;
        let device_id = self.config_snapshot().device_id;
        let llm = self.current_llm();
        let cloud_client = self.coordinator.cloud_client();
        let mut updated_characters = 0usize;

        for ch in characters {
            // Fast local idle check: skip without touching cloud leases if nothing new.
            let events = self
                .store
                .load_for_fold(&ch.character_id)
                .await
                .map_err(|e| format!("dream pre-check load failed: {e}"))?;
            let folded = CoreState::fold(&ch.character_id, &events);
            let digested = folded.all_digested_event_ids();
            let has_undigested = events.iter().any(|ev| {
                ev.payload.sync_channel() == SyncChannel::Stream
                    && !digested.contains(&ev.event_id)
            });
            if !has_undigested {
                continue;
            }

            let outcome = if let Some(client) = &cloud_client {
                let lease_key = format!("dream:{}", ch.character_id);
                let Some(mut guard) = client
                    .acquire_lease_with_watchdog(
                        lease_key,
                        &device_id,
                        Duration::from_secs(60),
                        Duration::from_secs(15),
                    )
                    .await?
                else {
                    // Another device (e.g. always-on VPS) holds the lease right now.
                    continue;
                };

                tokio::select! {
                    _ = guard.cancelled() => {
                        // Watchdog detected lease loss; abort Dreaming cleanly.
                        continue;
                    }
                    res = DreamingEngine::run_once(
                        &ch.character_id,
                        &device_id,
                        &ch.model,
                        &self.store,
                        &llm,
                    ) => res?,
                }
            } else {
                DreamingEngine::run_once(
                    &ch.character_id,
                    &device_id,
                    &ch.model,
                    &self.store,
                    &llm,
                )
                .await?
            };

            if matches!(outcome, DreamOutcome::Updated { .. }) {
                updated_characters += 1;
                self.evict_runtime(&ch.character_id);
                self.coordinator.notify_priority_change();
            }
        }

        Ok(updated_characters)
    }

    /// Spawns all long-running node background services:
    /// 1. Priority sync + automatic isolated conflict Fix loop.
    /// 2. 24h rolling local backup + metered cloud Stream upload watchdog.
    /// 3. Periodic lease-guarded Dreaming loop (every 60 minutes).
    pub fn spawn_background_services(&self, shutdown: watch::Receiver<bool>) {
        // Loop 1: Priority real-time sync + automatic conflict Fix.
        let prio_state = self.clone();
        let mut prio_shutdown = shutdown.clone();
        let prio_notify = self.coordinator.priority_notifier();
        tokio::spawn(async move {
            let mut backoff_secs = 5u64;
            loop {
                tokio::select! {
                    _ = prio_shutdown.changed() => {
                        if *prio_shutdown.borrow() { break; }
                    }
                    _ = prio_notify.notified() => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                }
                if *prio_shutdown.borrow() {
                    break;
                }
                match prio_state.sync_priority_and_fix_once().await {
                    Ok(_) => backoff_secs = 5,
                    Err(_) => {
                        tokio::select! {
                            _ = prio_shutdown.changed() => break,
                            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        }
                        backoff_secs = (backoff_secs * 2).min(300);
                    }
                }
            }
        });

        // Loop 2: 24h auto-backup watchdog (pushes metered prompt over SSE if confirmation needed).
        let bk_state = self.clone();
        let mut bk_shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = bk_shutdown.changed() => {
                        if *bk_shutdown.borrow() { break; }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(15 * 60)) => {}
                }
                if *bk_shutdown.borrow() {
                    break;
                }
                if bk_state.coordinator.is_full_backup_due()
                    && let Ok(out) = bk_state.coordinator.run_full_backup(false, false).await
                    && let StreamUploadOutcome::AwaitingMeteredConfirmation { prompt } =
                        out.stream_upload
                {
                    bk_state.publish_event(ServerPushEvent::MeteredPromptPending { prompt });
                }
            }
        });

        // Loop 3: Periodic lease-guarded Dreaming (every 60 minutes).
        let dream_state = self.clone();
        let mut dream_shutdown = shutdown;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = dream_shutdown.changed() => {
                        if *dream_shutdown.borrow() { break; }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(60 * 60)) => {}
                }
                if *dream_shutdown.borrow() {
                    break;
                }
                let _ = dream_state.run_scheduled_dreaming_once().await;
            }
        });
    }

    pub fn config_file_path(&self) -> PathBuf {
        self.paths.root().join("config.json")
    }

    pub fn config_snapshot(&self) -> NodeConfig {
        self.config.read().unwrap().clone()
    }

    pub fn current_llm(&self) -> Arc<dyn LlmProvider> {
        if let Some(custom) = &self.llm_override {
            return Arc::clone(custom);
        }
        let cfg = self.config_snapshot();
        Arc::new(ResponsesClient::new(cfg.llm.base_url, cfg.llm.api_key))
    }

    pub fn list_characters(&self) -> Result<Vec<CharacterConfig>, String> {
        let dir = self.paths.root().join("characters");
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let entries = fs::read_dir(&dir).map_err(|e| format!("read characters dir: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("json")
                && let Ok(cfg) = CharacterConfig::load_from_file(&path)
            {
                out.push(cfg);
            }
        }
        out.sort_by(|a, b| a.character_id.cmp(&b.character_id));
        Ok(out)
    }

    pub fn load_character(&self, character_id: &str) -> Result<CharacterConfig, String> {
        CharacterConfig::validate_id(character_id)?;
        let path = CharacterConfig::default_config_path(self.paths.root(), character_id);
        CharacterConfig::load_from_file(&path)
            .map_err(|e| format!("character `{character_id}` not found: {e}"))
    }

    pub fn save_character(&self, config: &CharacterConfig) -> Result<(), String> {
        CharacterConfig::validate_id(&config.character_id)?;
        let path = CharacterConfig::default_config_path(self.paths.root(), &config.character_id);
        config
            .save_to_file(&path)
            .map_err(|e| format!("failed to save character `{}`: {e}", config.character_id))
    }

    pub fn delete_character(&self, character_id: &str) -> Result<bool, String> {
        CharacterConfig::validate_id(character_id)?;
        let path = CharacterConfig::default_config_path(self.paths.root(), character_id);
        if !path.is_file() {
            return Ok(false);
        }
        fs::remove_file(&path).map_err(|e| format!("failed to delete character: {e}"))?;
        Ok(true)
    }

    /// Instantiates a fresh `CharacterRuntime` backed by the character's
    /// persisted ledger, current node config, and hot-pluggable tools.
    pub async fn open_character_runtime(
        &self,
        character_id: &str,
    ) -> Result<CharacterRuntime, String> {
        let char_cfg = self.load_character(character_id)?;
        let node_cfg = self.config_snapshot();
        let sandbox = JsSandbox::new(node_cfg.sandbox.to_sandbox_config());
        let llm = self.current_llm();

        // Ensure `get-tool-docs` and this character's memory tools are registered.
        let plugins = self.plugins.clone();
        plugins.register_tool_docs_capability()?;
        register_memory_tools(
            &plugins,
            character_id,
            &node_cfg.device_id,
            self.store.clone(),
            self.p2p.clone(),
            self.coordinator.cloud_client(),
        )?;

        let coordinator = self.coordinator.clone();
        let rt = CharacterRuntime::load(
            char_cfg,
            node_cfg.device_id,
            self.store.clone(),
            llm,
            plugins,
            sandbox,
        )
        .await?;
        Ok(rt.with_priority_notifier(Arc::new(move || {
            coordinator.notify_priority_change();
        })))
    }
}
