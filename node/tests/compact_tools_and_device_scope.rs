use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use animus_node::core::{
    CompactTrigger, EventEnvelope, EventPayload, InputOrigin, ModelOutputItem, ToolCallResult,
};
use animus_node::runtime::{
    BoxFuture, CharacterConfig, CharacterRuntime, CompactOutcome, JsSandbox, LlmProvider,
    ModelRequest, PluginRegistry, RUN_JS_TOOL_NAME, SandboxConfig, register_default_toolset,
};
use animus_node::storage::{DataPaths, SqliteStore, StoreHandle};
use serde_json::{Value, json};
use uuid::Uuid;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("animus-{prefix}-{}", Uuid::now_v7()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct StaticSummaryLlm;

impl LlmProvider for StaticSummaryLlm {
    fn complete<'a>(
        &'a self,
        _request: ModelRequest<'a>,
    ) -> BoxFuture<'a, Result<Vec<ModelOutputItem>, String>> {
        Box::pin(async {
            Ok(vec![ModelOutputItem::Message {
                text: "Goal: ship Animus compact. Unfinished: wire sync.".into(),
            }])
        })
    }
}

#[tokio::test]
async fn tool_summary_prefix_omits_signatures_and_get_tool_docs_discovers_them() {
    let dir = TempDir::new("tool-docs");
    let paths = DataPaths::from_root(&dir.path);
    let workspace = dir.path.join("ws");
    fs::create_dir_all(&workspace).unwrap();

    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let plugins = PluginRegistry::new();
    register_default_toolset(
        &plugins,
        "cloudra",
        "mac",
        workspace,
        paths.blobs_dir.clone(),
        store,
        None,
    )
    .unwrap();

    // Top-level context text contains concise summaries only, NOT parameter signatures.
    let summary_text = plugins.describe_for_context(Some("cloudra"));
    assert!(summary_text.contains("get-tool-docs"));
    assert!(summary_text.contains("- read:"));
    assert!(summary_text.contains("- edit:"));
    assert!(!summary_text.contains("oldText: string"));
    assert!(!summary_text.contains("offset?: number"));

    // Agent dynamically fetches exact parameter signatures via `get-tool-docs`.
    let sandbox = JsSandbox::new(SandboxConfig::default());
    let out = sandbox
        .execute(
            r#"return await callTool("get-tool-docs", { names: ["edit", "bash", "nonexistent"] });"#,
            plugins,
            Some("cloudra".into()),
        )
        .await
        .expect("get-tool-docs call");

    let val: Value = serde_json::from_str(&out.value_json).unwrap();
    let tools = val["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools[0]["signature"].as_str().unwrap().contains("oldText"));
    assert!(tools[1]["signature"].as_str().unwrap().contains("wait_ms"));
    assert_eq!(val["missing"], json!(["nonexistent"]));
}

#[tokio::test]
async fn character_first_device_second_scopes_active_experience_stream_per_device() {
    let dir = TempDir::new("device-scope");
    let paths = DataPaths::from_root(&dir.path);
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());

    let exp_mac = Uuid::now_v7();
    store
        .append_local_batch(vec![
            EventEnvelope::new(
                Uuid::now_v7(),
                "cloudra",
                100,
                "mac",
                EventPayload::ExperienceCreated {
                    experience_id: exp_mac,
                    title: Some("Mac debugging session".into()),
                },
            )
            .unwrap(),
            EventEnvelope::new(
                Uuid::now_v7(),
                "cloudra",
                110,
                "mac",
                EventPayload::InputRecorded {
                    experience_id: exp_mac,
                    origin: InputOrigin::UserClient,
                    content: "MAC_ONLY_RAW_STREAM_DETAIL".into(),
                },
            )
            .unwrap(),
        ])
        .await
        .unwrap();

    let cfg = CharacterConfig::new("cloudra", "Cloudra", "Be direct.", "gpt-5");
    let llm: Arc<dyn LlmProvider> = Arc::new(StaticSummaryLlm);
    let plugins = PluginRegistry::new();
    let sandbox = JsSandbox::new(SandboxConfig::default());

    // Loading on PC sees Mac's experience in the directory, but does NOT preload Mac's raw stream.
    let pc_rt = CharacterRuntime::load(
        cfg.clone(),
        "pc",
        store.clone(),
        llm.clone(),
        plugins.clone(),
        sandbox.clone(),
    )
    .await
    .unwrap();
    let pc_json = serde_json::to_string(pc_rt.context().items()).unwrap();
    assert!(pc_json.contains("Mac debugging session"));
    assert!(!pc_json.contains("MAC_ONLY_RAW_STREAM_DETAIL"));

    // Loading back on Mac resumes Mac's own active experience stream.
    let mac_rt = CharacterRuntime::load(cfg, "mac", store, llm, plugins, sandbox)
        .await
        .unwrap();
    let mac_json = serde_json::to_string(mac_rt.context().items()).unwrap();
    assert!(mac_json.contains("MAC_ONLY_RAW_STREAM_DETAIL"));
}

#[tokio::test]
async fn compact_engine_auto_extracts_skill_refs_rebuilds_context_and_stays_lossless() {
    let dir = TempDir::new("compact-engine");
    let paths = DataPaths::from_root(&dir.path);
    let workspace = dir.path.join("ws");
    fs::create_dir_all(&workspace).unwrap();

    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let exp_id = Uuid::now_v7();

    store
        .append_local_batch(vec![
            EventEnvelope::new(
                Uuid::now_v7(),
                "cloudra",
                10,
                "mac",
                EventPayload::ExperienceCreated {
                    experience_id: exp_id,
                    title: Some("Skill task".into()),
                },
            )
            .unwrap(),
            EventEnvelope::new(
                Uuid::now_v7(),
                "cloudra",
                20,
                "mac",
                EventPayload::InputRecorded {
                    experience_id: exp_id,
                    origin: InputOrigin::UserClient,
                    content: "ORIGINAL_PRE_COMPACT_USER_MESSAGE".into(),
                },
            )
            .unwrap(),
            EventEnvelope::new(
                Uuid::now_v7(),
                "cloudra",
                30,
                "mac",
                EventPayload::agent_step_completed(
                    exp_id,
                    "gpt-5",
                    vec![ModelOutputItem::ToolCall {
                        call_id: "c1".into(),
                        tool_name: RUN_JS_TOOL_NAME.into(),
                        arguments_json: json!({
                            "code": r#"return await callTool("read", { path: "skills/dft/SKILL.md" });"#
                        })
                        .to_string(),
                    }],
                    vec![ToolCallResult {
                        call_id: "c1".into(),
                        output: "skill content".into(),
                        is_error: false,
                        attachments: Vec::new(),
                    }],
                )
                .unwrap(),
            )
            .unwrap(),
        ])
        .await
        .unwrap();

    let plugins = PluginRegistry::new();
    register_default_toolset(
        &plugins,
        "cloudra",
        "mac",
        workspace,
        paths.blobs_dir.clone(),
        store.clone(),
        None,
    )
    .unwrap();

    let cfg = CharacterConfig::new("cloudra", "Cloudra", "Be direct.", "gpt-5");
    let llm: Arc<dyn LlmProvider> = Arc::new(StaticSummaryLlm);
    let sandbox = JsSandbox::new(SandboxConfig::default());

    let mut rt = CharacterRuntime::load(cfg, "mac", store, llm, plugins.clone(), sandbox.clone())
        .await
        .unwrap();

    let outcome = rt
        .compact_now(CompactTrigger::Manual, vec![])
        .await
        .expect("run compact");

    let checkpoint_id = match outcome {
        CompactOutcome::Compacted {
            checkpoint_event_id,
            covered_count,
            references,
            ..
        } => {
            assert_eq!(covered_count, 2);
            assert!(
                references
                    .iter()
                    .any(|r| r.kind == "skill" && r.target == "skills/dft/SKILL.md")
            );
            checkpoint_event_id
        }
        other => panic!("expected Compacted, got {other:?}"),
    };

    // Rebuilt context hides covered raw messages, exposes checkpoint_id, and reminds to re-read skill.
    let rebuilt_json = serde_json::to_string(rt.context().items()).unwrap();
    assert!(!rebuilt_json.contains("ORIGINAL_PRE_COMPACT_USER_MESSAGE"));
    assert!(rebuilt_json.contains(&checkpoint_id.to_string()));
    assert!(rebuilt_json.contains("skills/dft/SKILL.md"));
    assert!(rebuilt_json.contains("[prior_references]"));

    // Lossless expansion recovers the exact original pre-compact user message.
    let expand_script = format!(
        r#"
        const res = await callTool("experience.expand_compact", {{ checkpoint_id: "{checkpoint_id}" }});
        return res.events.some(e => e.payload.content === "ORIGINAL_PRE_COMPACT_USER_MESSAGE");
        "#
    );
    let expanded = sandbox
        .execute(&expand_script, plugins, Some("cloudra".into()))
        .await
        .unwrap();
    assert_eq!(expanded.value_json, "true");
}

#[tokio::test]
async fn character_scoped_plugins_isolate_memory_tools_between_characters() {
    let dir = TempDir::new("char-plugin-isolation");
    let paths = DataPaths::from_root(&dir.path);
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());

    let plugins = PluginRegistry::new();
    plugins.register_tool_docs_capability().unwrap();

    // Register `core.memory` for TWO distinct characters into the SAME shared PluginRegistry.
    animus_node::runtime::register_memory_tools(&plugins, "cloudra", "mac", store.clone(), None, None).unwrap();
    animus_node::runtime::register_memory_tools(&plugins, "alice", "mac", store.clone(), None, None).unwrap();

    let sandbox = JsSandbox::new(SandboxConfig::default());

    // Cloudra writes her own UserRecent memory.
    sandbox
        .execute(
            r#"await callTool("memory.update_recent", { content: "Cloudra secret note" });"#,
            plugins.clone(),
            Some("cloudra".into()),
        )
        .await
        .unwrap();

    // Alice writes her own UserRecent memory.
    sandbox
        .execute(
            r#"await callTool("memory.update_recent", { content: "Alice secret note" });"#,
            plugins.clone(),
            Some("alice".into()),
        )
        .await
        .unwrap();

    // Each character reads ONLY their own memory despite sharing the same PluginRegistry.
    let cloudra_read = sandbox
        .execute(
            r#"return await callTool("memory.read", { layer: "user_recent" });"#,
            plugins.clone(),
            Some("cloudra".into()),
        )
        .await
        .unwrap();
    let alice_read = sandbox
        .execute(
            r#"return await callTool("memory.read", { layer: "user_recent" });"#,
            plugins.clone(),
            Some("alice".into()),
        )
        .await
        .unwrap();

    assert!(cloudra_read.value_json.contains("Cloudra secret note"));
    assert!(!cloudra_read.value_json.contains("Alice secret note"));
    assert!(alice_read.value_json.contains("Alice secret note"));
    assert!(!alice_read.value_json.contains("Cloudra secret note"));

    // Unregistering Alice's memory plugin leaves Cloudra's memory plugin intact.
    let removed = plugins
        .unregister_plugin(animus_node::runtime::CORE_MEMORY_PLUGIN_ID, Some("alice".into()))
        .unwrap();
    assert!(removed.contains(&"memory.read".to_string()));

    let cloudra_still_ok = sandbox
        .execute(
            r#"return await callTool("memory.read", { layer: "user_recent" });"#,
            plugins.clone(),
            Some("cloudra".into()),
        )
        .await
        .unwrap();
    assert!(cloudra_still_ok.value_json.contains("Cloudra secret note"));

    let alice_err = sandbox
        .execute(
            r#"return await callTool("memory.read", { layer: "user_recent" });"#,
            plugins,
            Some("alice".into()),
        )
        .await
        .unwrap_err();
    assert!(alice_err.contains("unknown or unloaded tool"));
}
