use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use crate::network::p2p::{P2pNode, PeerStore};
use crate::runtime::{
    BackgroundCoordinator, CharacterConfig, CharacterRuntime, JsSandbox, LlmProvider, NodeConfig,
    PluginRegistry, ResponsesClient, tools::memory::register_memory_tools_with_peer,
};
use crate::storage::{DataPaths, StoreHandle};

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
        Self {
            paths,
            store,
            plugins,
            config,
            peers,
            p2p: None,
            coordinator,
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
        register_memory_tools_with_peer(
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
