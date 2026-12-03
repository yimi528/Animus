//! Imperative shell / microkernel runtime: character definitions, hot-pluggable
//! capability registry, restricted QuickJS sandbox, stateless Responses API
//! client, and event-centric character execution loop.

pub mod character;
pub mod dreaming;
pub mod engine;
pub mod llm;
pub mod plugin;
pub mod sandbox;
pub mod tools;

pub use character::CharacterConfig;
pub use dreaming::{DreamOutcome, DreamingEngine};
pub use engine::{CharacterRuntime, TurnOutcome};
pub use llm::{LlmProvider, ModelRequest, RUN_JS_TOOL_NAME, ResponsesClient, run_js_tool_definition};
pub use plugin::{BoxFuture, CapabilitySpec, HostCapability, PluginRegistry};
pub use sandbox::{JsSandbox, SandboxConfig, SandboxOutput};
pub use tools::{
    BackgroundTaskManager, CORE_CODING_PLUGIN_ID, CORE_MEMORY_PLUGIN_ID, TaskCompletionNotice,
    register_coding_tools, register_memory_tools,
};
