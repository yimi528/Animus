use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use animus_node::core::{
    CompactReference, CompactTrigger, CoreError, CoreState, EventEnvelope, EventPayload,
    InputOrigin, LocalContext, MemoryLayer, MemoryUpdateSource, ModelOutputItem,
};
use animus_node::runtime::{
    BoxFuture, DreamOutcome, DreamingEngine, JsSandbox, LlmProvider, ModelRequest, PluginRegistry,
    SandboxConfig, register_memory_tools,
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

fn env(character_id: &str, occurred_at: i64, device: &str, payload: EventPayload) -> EventEnvelope {
    EventEnvelope::new(Uuid::now_v7(), character_id, occurred_at, device, payload)
        .expect("valid envelope")
}

#[test]
fn memory_write_permissions_protect_self_identity_and_restrict_agent_tool_to_recent() {
    let dreaming_self = EventPayload::MemoryUpdated {
        layer: MemoryLayer::SelfIdentity,
        source: MemoryUpdateSource::Dreaming,
        content: "hijacked".into(),
        base_revision: 0,
        digested_event_ids: vec![],
        resolves_conflict_id: None,
    };
    assert_eq!(
        dreaming_self.validate(),
        Err(CoreError::ForbiddenMemoryWrite {
            layer: MemoryLayer::SelfIdentity,
            source: MemoryUpdateSource::Dreaming,
        })
    );

    let agent_long = EventPayload::MemoryUpdated {
        layer: MemoryLayer::UserLongTerm,
        source: MemoryUpdateSource::AgentTool,
        content: "should fail".into(),
        base_revision: 0,
        digested_event_ids: vec![],
        resolves_conflict_id: None,
    };
    assert_eq!(
        agent_long.validate(),
        Err(CoreError::ForbiddenMemoryWrite {
            layer: MemoryLayer::UserLongTerm,
            source: MemoryUpdateSource::AgentTool,
        })
    );

    let agent_recent = EventPayload::MemoryUpdated {
        layer: MemoryLayer::UserRecent,
        source: MemoryUpdateSource::AgentTool,
        content: "User asked to keep files small.".into(),
        base_revision: 0,
        digested_event_ids: vec![],
        resolves_conflict_id: None,
    };
    assert!(agent_recent.validate().is_ok());
}

#[tokio::test]
async fn lossless_chained_compact_exposes_index_and_expands_for_js_filtering() {
    let dir = TempDir::new("compact-expand");
    let paths = DataPaths::from_root(&dir.path);
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());

    let exp_id = Uuid::now_v7();
    let e_exp = env(
        "cloudra",
        100,
        "mac",
        EventPayload::ExperienceCreated {
            experience_id: exp_id,
            title: Some("Chained compact test".into()),
        },
    );
    let e_m1 = env(
        "cloudra",
        110,
        "mac",
        EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::UserClient,
            content: "EARLY_SECRET_ALPHA".into(),
        },
    );
    let e_c1 = env(
        "cloudra",
        120,
        "mac",
        EventPayload::CompactCheckpoint {
            experience_id: exp_id,
            trigger: CompactTrigger::ContextLimit,
            model: "gpt-5".into(),
            previous_checkpoint_id: None,
            covered_event_ids: vec![e_m1.event_id],
            references: vec![],
            summary: "Summary 1".into(),
        },
    );
    let e_m2 = env(
        "cloudra",
        130,
        "mac",
        EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::UserClient,
            content: "MIDDLE_SECRET_BETA".into(),
        },
    );
    let e_c2 = env(
        "cloudra",
        140,
        "mac",
        EventPayload::CompactCheckpoint {
            experience_id: exp_id,
            trigger: CompactTrigger::ContextLimit,
            model: "gpt-5".into(),
            previous_checkpoint_id: Some(e_c1.event_id),
            covered_event_ids: vec![e_m2.event_id],
            references: vec![CompactReference {
                kind: "file".into(),
                target: "AGENTS.md".into(),
                note: None,
            }],
            summary: "Summary 2".into(),
        },
    );
    let e_m3 = env(
        "cloudra",
        150,
        "mac",
        EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::UserClient,
            content: "UNCOVERED_LIVE_GAMMA".into(),
        },
    );

    store
        .append_local_batch(vec![
            e_exp.clone(),
            e_m1.clone(),
            e_c1.clone(),
            e_m2.clone(),
            e_c2.clone(),
            e_m3.clone(),
        ])
        .await
        .unwrap();

    // Context exposes C2 index & skips both e_m1 and e_m2.
    let all = store.load_for_fold("cloudra").await.unwrap();
    let state = CoreState::fold("cloudra", &all);
    let ctx = LocalContext::build_initial(&state, "Base", 10, Some(exp_id), &all);
    let ctx_json = serde_json::to_string(ctx.items()).unwrap();
    assert!(ctx_json.contains(&e_c2.event_id.to_string()));
    assert!(ctx_json.contains(&e_c1.event_id.to_string()));
    assert!(ctx_json.contains("experience.expand_compact"));
    assert!(ctx_json.contains("UNCOVERED_LIVE_GAMMA"));
    assert!(!ctx_json.contains("EARLY_SECRET_ALPHA"));
    assert!(!ctx_json.contains("MIDDLE_SECRET_BETA"));

    // Register memory tools and expand C2 directly & cumulatively inside QuickJS.
    let plugins = PluginRegistry::new();
    register_memory_tools(&plugins, "cloudra", "mac", store.clone(), None, None).unwrap();
    let sandbox = JsSandbox::new(SandboxConfig::default());

    let script = format!(
        r#"
        const direct = await callTool("experience.expand_compact", {{
            checkpoint_id: "{}",
            include_previous: false
        }});
        const full = await callTool("experience.expand_compact", {{
            checkpoint_id: "{}",
            include_previous: true
        }});
        const filtered = full.events.filter(e =>
            e.payload.type === "input_recorded" && e.payload.content.includes("ALPHA")
        );
        const dir = await callTool("experience.list", {{ since: 50, until: 200 }});
        await callTool("memory.update_recent", {{ content: "User prefers concise code." }});
        const mem = await callTool("memory.read", {{ layer: "user_recent" }});
        return {{
            direct_count: direct.total,
            full_count: full.total,
            alpha_hits: filtered.length,
            dir_count: dir.experiences.length,
            recent: mem.content
        }};
        "#,
        e_c2.event_id, e_c2.event_id
    );

    let out = sandbox
        .execute(&script, plugins, Some("cloudra".into()))
        .await
        .unwrap();
    let val: Value = serde_json::from_str(&out.value_json).unwrap();
    assert_eq!(val["direct_count"], 1);
    assert_eq!(val["full_count"], 2);
    assert_eq!(val["alpha_hits"], 1);
    assert_eq!(val["dir_count"], 1);
    assert_eq!(val["recent"], "User prefers concise code.");
}

struct CountingDreamLlm {
    calls: AtomicUsize,
}

impl LlmProvider for CountingDreamLlm {
    fn complete<'a>(
        &'a self,
        request: ModelRequest<'a>,
    ) -> BoxFuture<'a, Result<Vec<ModelOutputItem>, String>> {
        let call_idx = self.calls.fetch_add(1, Ordering::SeqCst);
        let prompt_str = serde_json::to_string(request.input).unwrap();
        Box::pin(async move {
            let body = if call_idx == 0 {
                assert!(prompt_str.contains("I love Rust channels"));
                json!({
                    "user_long_term": "Builds Rust systems with channel-based concurrency.",
                    "user_recent": "Designing Animus dreaming and memory tools."
                })
                .to_string()
            } else {
                assert!(prompt_str.contains("LATE_SYNCED_OFFLINE_NOTE"));
                json!({
                    "user_long_term": null,
                    "user_recent": "Designing Animus dreaming; also noted offline update."
                })
                .to_string()
            };
            Ok(vec![ModelOutputItem::Message { text: body }])
        })
    }
}

#[tokio::test]
async fn dreaming_consolidates_incrementally_skips_when_idle_and_catches_late_events() {
    let dir = TempDir::new("dreaming");
    let paths = DataPaths::from_root(&dir.path);
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());

    let exp_id = Uuid::now_v7();
    store
        .append_local_batch(vec![
            env(
                "cloudra",
                10,
                "mac",
                EventPayload::MemoryUpdated {
                    layer: MemoryLayer::SelfIdentity,
                    source: MemoryUpdateSource::Manual,
                    content: "Immutable SelfIdentity.".into(),
                    base_revision: 0,
                    digested_event_ids: vec![],
                    resolves_conflict_id: None,
                },
            ),
            env(
                "cloudra",
                20,
                "mac",
                EventPayload::ExperienceCreated {
                    experience_id: exp_id,
                    title: Some("Rust chat".into()),
                },
            ),
            env(
                "cloudra",
                30,
                "mac",
                EventPayload::InputRecorded {
                    experience_id: exp_id,
                    origin: InputOrigin::UserClient,
                    content: "I love Rust channels".into(),
                },
            ),
        ])
        .await
        .unwrap();

    let llm_concrete = Arc::new(CountingDreamLlm {
        calls: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LlmProvider> = llm_concrete.clone();

    // Pass 1: digests the 1 undigested stream event and updates Layer 2 & Layer 3.
    let res1 = DreamingEngine::run_once("cloudra", "vps", "gpt-5", &store, &llm)
        .await
        .expect("first dream pass");
    assert_eq!(
        res1,
        DreamOutcome::Updated {
            digested_count: 1,
            updated_layers: vec![MemoryLayer::UserLongTerm, MemoryLayer::UserRecent],
        }
    );

    // Pass 2: no new stream events -> skipped with zero LLM calls.
    let res2 = DreamingEngine::run_once("cloudra", "vps", "gpt-5", &store, &llm)
        .await
        .expect("second dream pass");
    assert_eq!(res2, DreamOutcome::SkippedNoNewEvents);
    assert_eq!(llm_concrete.calls.load(Ordering::SeqCst), 1);

    // Late-arriving offline event (even with an older timestamp!) is still caught.
    store
        .append_local(env(
            "cloudra",
            25, // older timestamp than event at 30!
            "pc",
            EventPayload::InputRecorded {
                experience_id: exp_id,
                origin: InputOrigin::UserClient,
                content: "LATE_SYNCED_OFFLINE_NOTE".into(),
            },
        ))
        .await
        .unwrap();

    let res3 = DreamingEngine::run_once("cloudra", "vps", "gpt-5", &store, &llm)
        .await
        .expect("third dream pass");
    assert_eq!(
        res3,
        DreamOutcome::Updated {
            digested_count: 1,
            updated_layers: vec![MemoryLayer::UserRecent],
        }
    );
    assert_eq!(llm_concrete.calls.load(Ordering::SeqCst), 2);

    // Verify Layer 1 SelfIdentity was never touched.
    let final_events = store.load_for_fold("cloudra").await.unwrap();
    let final_state = CoreState::fold("cloudra", &final_events);
    assert_eq!(
        final_state.memory(MemoryLayer::SelfIdentity).content,
        "Immutable SelfIdentity."
    );
    assert_eq!(final_state.memory(MemoryLayer::SelfIdentity).revision, 1);
    assert_eq!(
        final_state.memory(MemoryLayer::UserLongTerm).content,
        "Builds Rust systems with channel-based concurrency."
    );
    assert!(
        final_state
            .memory(MemoryLayer::UserRecent)
            .content
            .contains("offline update")
    );
}
