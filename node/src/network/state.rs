use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};

use crate::network::p2p::{P2pNode, PeerStore};
use crate::runtime::{
    BackgroundCoordinator, CharacterConfig, CharacterRuntime, JsSandbox, LlmProvider, NodeConfig,
    PendingMeteredPrompt, PluginRegistry, ResponsesClient, RuntimeStreamEvent,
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
    pub config: Arc<RwLock<NodeConfig>>,
    pub peers: PeerStore,
    pub p2p: Option<P2pNode>,
    pub coordinator: BackgroundCoordinator,
    /// Per-character cached live runtimes so append-only `LocalContext` (Prefix Cache)
    /// stays warm across turns and same-character messages/wakeups serialize cleanly.
    runtimes: Arc<Mutex<HashMap<String, Arc<AsyncMutex<CharacterRuntime>>>>>,
    events_tx: broadcast::Sender<ServerPushEvent>,
    /// Optional custom provider (used by tests or custom backends).
    pub llm_override: Option<Arc<dyn LlmProvider>>,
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
        let config = Arc::new(RwLock::new(config));
        let coordinator = BackgroundCoordinator::new(paths.clone(), store.clone(), Arc::clone(&config));
        let (events_tx, _) = broadcast::channel(256);
        Self {
            paths,
            store,
            plugins,
            config,
            peers,
            p2p: None,
            coordinator,
            runtimes: Arc::new(Mutex::new(HashMap::new())),
            events_tx,
            llm_override: None,
        }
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
    pub async fn get_or_load_runtime(
        &self,
        character_id: &str,
    ) -> Result<Arc<AsyncMutex<CharacterRuntime>>, String> {
        if let Some(existing) = self.runtimes.lock().unwrap().get(character_id).cloned() {
            return Ok(existing);
        }

        let loaded = self.open_character_runtime(character_id).await?;
        let mut guard = self.runtimes.lock().unwrap();
        let entry = guard
            .entry(character_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(loaded)));
        Ok(Arc::clone(entry))
    }

    /// Evicts a single character's cached runtime so the next turn rebuilds its
    /// `LocalContext` from the latest config/memory/ledger.
    pub fn evict_runtime(&self, character_id: &str) {
        self.runtimes.lock().unwrap().remove(character_id);
    }

    /// Evicts all cached runtimes (e.g. after hot-reloading global LLM/sandbox config).
    pub fn evict_all_runtimes(&self) {
        self.runtimes.lock().unwrap().clear();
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
                let Ok(rt_arc) = state.get_or_load_runtime(&cid).await else {
                    continue;
                };

                let (stream_tx, mut stream_rx) = mpsc::channel::<RuntimeStreamEvent>(64);
                let forward_state = state.clone();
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
            }
        })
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
        let path = CharacterConfig::default_config_path(self.paths.root(), character_id);
        CharacterConfig::load_from_file(&path)
            .map_err(|e| format!("character `{character_id}` not found: {e}"))
    }

    pub fn save_character(&self, config: &CharacterConfig) -> Result<(), String> {
        let path = CharacterConfig::default_config_path(self.paths.root(), &config.character_id);
        config
            .save_to_file(&path)
            .map_err(|e| format!("failed to save character `{}`: {e}", config.character_id))
    }

    pub fn delete_character(&self, character_id: &str) -> Result<bool, String> {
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
        )?;

        CharacterRuntime::load(
            char_cfg,
            node_cfg.device_id,
            self.store.clone(),
            llm,
            plugins,
            sandbox,
        )
        .await
    }
}
