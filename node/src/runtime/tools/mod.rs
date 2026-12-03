//! Pi-inspired minimalist toolset (`read`, `write`, `edit`, `bash`) plus
//! event-injected background task controls (`task.status`, `task.kill`).

pub mod fs;
pub mod memory;
pub mod tasks;
pub mod truncate;

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::runtime::plugin::{HostCapability, PluginRegistry};

pub use fs::{EditTool, ReadTool, WriteTool};
pub use memory::{CORE_MEMORY_PLUGIN_ID, register_memory_tools};
pub use tasks::{
    BackgroundTaskManager, BashTool, DEFAULT_BASH_WAIT_MS, TaskCompletionNotice, TaskKillTool,
    TaskState, TaskStatusTool,
};
pub use truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, HeadSlice, TailSlice};

pub const CORE_CODING_PLUGIN_ID: &str = "core.coding";

/// Registers the Pi-inspired file & shell toolset into `PluginRegistry` as a
/// single hot-pluggable plugin, returning the `BackgroundTaskManager`.
pub fn register_coding_tools(
    registry: &PluginRegistry,
    workspace_root: PathBuf,
    blobs_dir: PathBuf,
    completion_tx: Option<mpsc::Sender<TaskCompletionNotice>>,
) -> Result<BackgroundTaskManager, String> {
    let manager = BackgroundTaskManager::new(blobs_dir, workspace_root.clone(), completion_tx);
    let capabilities: Vec<Arc<dyn HostCapability>> = vec![
        Arc::new(ReadTool::new(workspace_root.clone())),
        Arc::new(WriteTool::new(workspace_root.clone())),
        Arc::new(EditTool::new(workspace_root)),
        Arc::new(BashTool::new(manager.clone())),
        Arc::new(TaskStatusTool::new(manager.clone())),
        Arc::new(TaskKillTool::new(manager.clone())),
    ];
    registry.register_plugin(CORE_CODING_PLUGIN_ID, capabilities)?;
    Ok(manager)
}
