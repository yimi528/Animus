use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use serde_json::Value;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilitySpec {
    pub name: String,
    pub signature: String,
    pub description: String,
}

/// A single host capability exposed to the QuickJS sandbox via `callTool(name, args)`.
pub trait HostCapability: Send + Sync {
    fn spec(&self) -> CapabilitySpec;
    fn invoke(&self, args: Value) -> BoxFuture<'_, Result<Value, String>>;
}

struct RegisteredCapability {
    plugin_id: String,
    capability: Arc<dyn HostCapability>,
}

/// Hot-pluggable capability registry.
/// Registering or unregistering a plugin immediately updates available tools
/// and cleans up all capabilities owned by that plugin.
#[derive(Clone, Default)]
pub struct PluginRegistry {
    inner: Arc<RwLock<BTreeMap<String, RegisteredCapability>>>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_plugin(
        &self,
        plugin_id: impl Into<String>,
        capabilities: Vec<Arc<dyn HostCapability>>,
    ) -> Result<Vec<String>, String> {
        let plugin_id = plugin_id.into();
        if plugin_id.trim().is_empty() {
            return Err("plugin_id must not be empty".to_string());
        }

        let mut guard = self
            .inner
            .write()
            .map_err(|_| "plugin registry lock poisoned".to_string())?;

        // Check for name collisions against other plugins before mutating.
        for cap in &capabilities {
            let name = cap.spec().name;
            if let Some(existing) = guard.get(&name)
                && existing.plugin_id != plugin_id
            {
                return Err(format!(
                    "capability `{name}` is already owned by plugin `{}`",
                    existing.plugin_id
                ));
            }
        }

        // Replace any previous registration from the same plugin (supports hot reload).
        guard.retain(|_, entry| entry.plugin_id != plugin_id);

        let mut registered = Vec::with_capacity(capabilities.len());
        for cap in capabilities {
            let name = cap.spec().name;
            registered.push(name.clone());
            guard.insert(
                name,
                RegisteredCapability {
                    plugin_id: plugin_id.clone(),
                    capability: cap,
                },
            );
        }
        Ok(registered)
    }

    /// Unregisters a plugin and disposes all capabilities it registered.
    pub fn unregister_plugin(&self, plugin_id: &str) -> Result<Vec<String>, String> {
        let mut guard = self
            .inner
            .write()
            .map_err(|_| "plugin registry lock poisoned".to_string())?;

        let removed: Vec<String> = guard
            .iter()
            .filter(|(_, entry)| entry.plugin_id == plugin_id)
            .map(|(name, _)| name.clone())
            .collect();

        guard.retain(|_, entry| entry.plugin_id != plugin_id);
        Ok(removed)
    }

    pub fn list_specs(&self) -> Vec<CapabilitySpec> {
        let Ok(guard) = self.inner.read() else {
            return Vec::new();
        };
        guard.values().map(|e| e.capability.spec()).collect()
    }

    /// Compact human/LLM-readable summary injected into Context without
    /// changing the top-level Responses API `tools` schema.
    pub fn describe_for_context(&self) -> String {
        let specs = self.list_specs();
        if specs.is_empty() {
            return "[available_js_tools] None registered.".to_string();
        }
        let mut lines = vec![
            "[available_js_tools] Inside `run_js`, call tools via `await callTool(name, args)`:".to_string(),
        ];
        for spec in specs {
            lines.push(format!(
                "- {} | {} — {}",
                spec.name, spec.signature, spec.description
            ));
        }
        lines.join("\n")
    }

    pub async fn invoke(&self, tool_name: &str, args: Value) -> Result<Value, String> {
        let capability = {
            let guard = self
                .inner
                .read()
                .map_err(|_| "plugin registry lock poisoned".to_string())?;
            guard
                .get(tool_name)
                .map(|entry| Arc::clone(&entry.capability))
                .ok_or_else(|| format!("unknown or unloaded tool `{tool_name}`"))?
        };
        capability.invoke(args).await
    }
}
