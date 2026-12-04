use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::sandbox::SandboxConfig;
use super::tools::DEFAULT_BASH_WAIT_MS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmSettings {
    pub base_url: String,
    pub api_key: String,
    pub default_model: String,
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            default_model: "gpt-5".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSettings {
    pub memory_limit_mb: usize,
    pub default_timeout_ms: u64,
    pub max_timeout_ms: Option<u64>,
}

impl Default for SandboxSettings {
    fn default() -> Self {
        Self {
            memory_limit_mb: 32,
            default_timeout_ms: 60_000,
            max_timeout_ms: Some(600_000),
        }
    }
}

impl SandboxSettings {
    pub fn to_sandbox_config(&self) -> SandboxConfig {
        SandboxConfig {
            memory_limit_bytes: self.memory_limit_mb.saturating_mul(1024 * 1024),
            default_timeout: Duration::from_millis(self.default_timeout_ms),
            max_timeout: self.max_timeout_ms.map(Duration::from_millis),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BashSettings {
    pub default_wait_ms: u64,
}

impl Default for BashSettings {
    fn default() -> Self {
        Self {
            default_wait_ms: DEFAULT_BASH_WAIT_MS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum P2pRelayMode {
    #[default]
    Default,
    Custom,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct P2pSettings {
    #[serde(default)]
    pub relay_mode: P2pRelayMode,
    /// Self-hosted VPS relay URL (e.g. `https://relay.example.com`) when `relay_mode == custom`.
    #[serde(default)]
    pub relay_url: Option<String>,
    /// Optional fixed UDP port for direct QUIC inbound (useful when opening one firewall port on a VPS).
    #[serde(default)]
    pub udp_port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CloudSettings {
    /// Cloudflare Workers authoritative ledger base URL (e.g. `https://animus-sync.example.workers.dev`).
    #[serde(default)]
    pub sync_url: Option<String>,
    /// Optional Bearer token verified by the Cloudflare Worker.
    #[serde(default)]
    pub sync_token: Option<String>,
}

/// Full hot-configurable settings for a local Animus node (`config.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeConfig {
    pub device_id: String,
    pub workspace_root: PathBuf,
    #[serde(default)]
    pub llm: LlmSettings,
    #[serde(default)]
    pub sandbox: SandboxSettings,
    #[serde(default)]
    pub bash: BashSettings,
    #[serde(default)]
    pub p2p: P2pSettings,
    #[serde(default)]
    pub cloud: CloudSettings,
}

impl NodeConfig {
    pub fn default_for_root(workspace_root: PathBuf) -> Self {
        Self {
            device_id: format!("node-{}", Uuid::now_v7()),
            workspace_root,
            llm: LlmSettings::default(),
            sandbox: SandboxSettings::default(),
            bash: BashSettings::default(),
            p2p: P2pSettings::default(),
            cloud: CloudSettings::default(),
        }
    }

    pub fn load_or_create(path: &Path, default_workspace: PathBuf) -> Result<Self, String> {
        if path.is_file() {
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
            serde_json::from_str(&raw)
                .map_err(|e| format!("failed to parse `{}`: {e}", path.display()))
        } else {
            let cfg = Self::default_for_root(default_workspace);
            cfg.save_atomic(path)?;
            Ok(cfg)
        }
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| format!("failed to create config dir: {e}"))?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize config: {e}"))?;
        let tmp = path.with_file_name(format!(".config.json.tmp-{}", Uuid::now_v7()));
        let res = (|| -> Result<(), String> {
            let mut f = File::create(&tmp).map_err(|e| format!("create tmp config: {e}"))?;
            f.write_all(body.as_bytes())
                .map_err(|e| format!("write tmp config: {e}"))?;
            f.sync_all().map_err(|e| format!("fsync tmp config: {e}"))?;
            drop(f);
            fs::rename(&tmp, path).map_err(|e| format!("rename tmp config: {e}"))?;
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    pub fn apply_patch(&mut self, patch: NodeConfigPatch) {
        if let Some(device_id) = patch.device_id {
            self.device_id = device_id;
        }
        if let Some(workspace_root) = patch.workspace_root {
            self.workspace_root = workspace_root;
        }
        if let Some(llm) = patch.llm {
            if let Some(v) = llm.base_url {
                self.llm.base_url = v;
            }
            if let Some(v) = llm.api_key {
                self.llm.api_key = v;
            }
            if let Some(v) = llm.default_model {
                self.llm.default_model = v;
            }
        }
        if let Some(sandbox) = patch.sandbox {
            if let Some(v) = sandbox.memory_limit_mb {
                self.sandbox.memory_limit_mb = v;
            }
            if let Some(v) = sandbox.default_timeout_ms {
                self.sandbox.default_timeout_ms = v;
            }
            if let Some(v) = sandbox.max_timeout_ms {
                self.sandbox.max_timeout_ms = v;
            }
        }
        if let Some(bash) = patch.bash
            && let Some(v) = bash.default_wait_ms
        {
            self.bash.default_wait_ms = v;
        }
        if let Some(p2p) = patch.p2p {
            if let Some(v) = p2p.relay_mode {
                self.p2p.relay_mode = v;
            }
            if let Some(v) = p2p.relay_url {
                self.p2p.relay_url = v;
            }
            if let Some(v) = p2p.udp_port {
                self.p2p.udp_port = v;
            }
        }
        if let Some(cloud) = patch.cloud {
            if let Some(v) = cloud.sync_url {
                self.cloud.sync_url = v;
            }
            if let Some(v) = cloud.sync_token {
                self.cloud.sync_token = v;
            }
        }
    }

    pub fn to_public(&self) -> PublicNodeConfig {
        PublicNodeConfig {
            device_id: self.device_id.clone(),
            workspace_root: self.workspace_root.clone(),
            llm: PublicLlmSettings {
                base_url: self.llm.base_url.clone(),
                api_key_set: !self.llm.api_key.trim().is_empty(),
                default_model: self.llm.default_model.clone(),
            },
            sandbox: self.sandbox.clone(),
            bash: self.bash.clone(),
            p2p: self.p2p.clone(),
            cloud: PublicCloudSettings {
                sync_url: self.cloud.sync_url.clone(),
                sync_token_set: self
                    .cloud
                    .sync_token
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
            },
        }
    }
}

/// Redacted view returned by `GET /api/v1/config` so secrets never leak to UI logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicNodeConfig {
    pub device_id: String,
    pub workspace_root: PathBuf,
    pub llm: PublicLlmSettings,
    pub sandbox: SandboxSettings,
    pub bash: BashSettings,
    pub p2p: P2pSettings,
    pub cloud: PublicCloudSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicCloudSettings {
    pub sync_url: Option<String>,
    pub sync_token_set: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicLlmSettings {
    pub base_url: String,
    pub api_key_set: bool,
    pub default_model: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct NodeConfigPatch {
    pub device_id: Option<String>,
    pub workspace_root: Option<PathBuf>,
    pub llm: Option<LlmSettingsPatch>,
    pub sandbox: Option<SandboxSettingsPatch>,
    pub bash: Option<BashSettingsPatch>,
    pub p2p: Option<P2pSettingsPatch>,
    pub cloud: Option<CloudSettingsPatch>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CloudSettingsPatch {
    pub sync_url: Option<Option<String>>,
    pub sync_token: Option<Option<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct P2pSettingsPatch {
    pub relay_mode: Option<P2pRelayMode>,
    pub relay_url: Option<Option<String>>,
    pub udp_port: Option<Option<u16>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LlmSettingsPatch {
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub default_model: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SandboxSettingsPatch {
    pub memory_limit_mb: Option<usize>,
    pub default_timeout_ms: Option<u64>,
    pub max_timeout_ms: Option<Option<u64>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BashSettingsPatch {
    pub default_wait_ms: Option<u64>,
}
