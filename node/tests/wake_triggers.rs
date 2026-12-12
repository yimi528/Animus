use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use animus_node::core::{
    CoreState, ModelOutputItem, SyncChannel, validate_readonly_bash_command,
};
use animus_node::network::{ApiState, ServerPushEvent, build_api_router};
use animus_node::runtime::{
    BoxFuture, CharacterConfig, LlmProvider, ModelRequest, NodeConfig, PluginRegistry,
    RuntimeStreamEvent, register_wake_tools, validate_wake_poll_command,
};
use animus_node::storage::{DataPaths, SqliteStore, StoreHandle};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("animus-{label}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct CountingWakeLlm {
    calls: AtomicUsize,
}

impl LlmProvider for CountingWakeLlm {
    fn complete<'a>(
        &'a self,
        _request: ModelRequest<'a>,
    ) -> BoxFuture<'a, Result<Vec<ModelOutputItem>, String>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(vec![ModelOutputItem::Message {
                text: format!("Awake #{n}"),
            }])
        })
    }
}

#[tokio::test]
async fn inbox_keeps_proactive_replies_across_restart_and_respects_revocation() {
    use animus_node::core::{EventEnvelope, EventPayload};

    let dir = TempDir::new("inbox");
    let paths = DataPaths::from_root(&dir.path);
    paths.ensure_dirs().unwrap();
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let mut cfg = NodeConfig::default_for_root(dir.path.clone());
    cfg.device_id = "ws".into();
    let state = ApiState::new(paths.clone(), store.clone(), PluginRegistry::new(), cfg)
        .with_llm_override(Arc::new(CountingWakeLlm { calls: AtomicUsize::new(0) }));
    state.save_character(&CharacterConfig::new("a", "A", "Hi", "test")).unwrap();
    let rt = state.get_or_load_runtime("a").await.unwrap();
    let regular = rt.lock().await.handle_user_input("hi").await.unwrap();
    assert!(store.inbox().await.unwrap().is_empty());
    state.run_external_wake_sync("a", "private prompt".into()).await.unwrap();
    let messages = store.inbox().await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "Awake #2");
    assert!(!messages[0].read);
    let id = Uuid::parse_str(&messages[0].id).unwrap();
    assert!(state.mark_read(id).await.unwrap());
    // Receipts can arrive on priority before their message or in reverse order.
    let other = TempDir::new("receipt-replica");
    let other_store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&DataPaths::from_root(&other.path)).unwrap());
    let all = store.load_for_fold("a").await.unwrap();
    for event in all.iter().rev().filter(|e| matches!(e.payload, EventPayload::InboxReceipt { .. })) {
        other_store.append_local(event.clone()).await.unwrap();
    }
    assert!(other_store.inbox().await.unwrap().is_empty());
    other_store.append_local(all.into_iter().find(|e| e.event_id == id).unwrap()).await.unwrap();
    assert!(other_store.inbox().await.unwrap()[0].read);
    assert!(state.mark_read(id).await.unwrap());
    let reopened = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    assert!(reopened.inbox().await.unwrap()[0].read);
    reopened.append_local(EventEnvelope::new(Uuid::now_v7(), "a", 123, "ws", EventPayload::EventRevoked {
        experience_id: regular.experience_id, target_event_ids: vec![id], reason: None,
    }).unwrap()).await.unwrap();
    assert!(reopened.inbox().await.unwrap().is_empty());
}

#[test]
fn readonly_bash_guard_blocks_mutations_and_allows_readonly_probes() {
    assert!(validate_readonly_bash_command("echo READY").is_ok());
    assert!(validate_readonly_bash_command("git status --short").is_ok());
    assert!(validate_readonly_bash_command("uptime | awk '{print $1}'").is_ok());
    assert!(validate_wake_poll_command("echo 'a > b'").is_ok());

    assert!(validate_readonly_bash_command("echo hi > /tmp/out.txt").is_err());
    assert!(validate_readonly_bash_command("rm -rf /tmp/foo").is_err());
    assert!(validate_readonly_bash_command("sed -i 's/a/b/' file.txt").is_err());
    assert!(validate_readonly_bash_command("git push origin main").is_err());
    assert!(validate_readonly_bash_command("sleep 1 &").is_err());
}

#[tokio::test]
async fn wake_tools_persist_priority_events_and_evaluate_bash_edge_and_once_timers() {
    let dir = TempDir::new("wake-scheduler");
    let paths = DataPaths::from_root(&dir.path);
    paths.ensure_dirs().unwrap();
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let plugins = PluginRegistry::new();
    let mut cfg = NodeConfig::default_for_root(dir.path.clone());
    cfg.device_id = "ws".to_string();

    let llm_concrete = Arc::new(CountingWakeLlm {
        calls: AtomicUsize::new(0),
    });
    let state = ApiState::new(paths.clone(), store.clone(), plugins.clone(), cfg)
        .with_llm_override(llm_concrete.clone());

    let char_cfg = CharacterConfig::new("endra", "Endra", "You are Endra.", "deepseek-v4");
    state.save_character(&char_cfg).unwrap();

    register_wake_tools(&plugins, "endra", "ws", store.clone(), None).unwrap();

    // 1. Create a read-only bash condition pinned to `ws`.
    let created = plugins
        .invoke(
            "wake.create",
            json!({
                "name": "watch-ready",
                "prompt": "Check why READY appeared",
                "kind": "bash_condition",
                "command": "echo READY",
                "interval_secs": 30,
                "match_mode": "contains",
                "pattern": "READY",
                "edge_triggered": true,
                "target_device": "ws",
                "cooldown_secs": 30
            }),
            Some("endra".to_string()),
        )
        .await
        .expect("create bash wake rule");
    let bash_rule_id = created["rule_id"].as_str().unwrap().to_string();

    // Verify it is recorded as a Priority event for cloud sync.
    let events = store.load_for_fold("endra").await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload.sync_channel(), SyncChannel::Priority);
    let folded = CoreState::fold("endra", &events);
    assert_eq!(folded.wake_rules.len(), 1);

    // 2. First evaluation transitions false -> true and fires once.
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let fired1 = state.evaluate_wake_rules_at(now_ms).await.unwrap();
    assert_eq!(fired1, 1);

    // 3. Next evaluation after interval stays matched (true -> true): edge trigger does NOT refire.
    let fired2 = state
        .evaluate_wake_rules_at(now_ms + 60_000)
        .await
        .unwrap();
    assert_eq!(fired2, 0);

    // 4. Create a one-shot timer and verify it fires once and deletes itself.
    let once_created = plugins
        .invoke(
            "wake.create",
            json!({
                "name": "short-reminder",
                "prompt": "Time to check in",
                "kind": "once",
                "fire_at_ms": now_ms + 5_000
            }),
            Some("endra".to_string()),
        )
        .await
        .expect("create once rule");
    let once_id = Uuid::parse_str(once_created["rule_id"].as_str().unwrap()).unwrap();

    let fired_once = state
        .evaluate_wake_rules_at(now_ms + 10_000)
        .await
        .unwrap();
    assert_eq!(fired_once, 1);

    let events_after = store.load_for_fold("endra").await.unwrap();
    let folded_after = CoreState::fold("endra", &events_after);
    assert!(!folded_after.wake_rules.contains_key(&once_id));

    // Delete remaining bash rule via tool.
    let deleted = plugins
        .invoke(
            "wake.delete",
            json!({ "rule_id": bash_rule_id }),
            Some("endra".to_string()),
        )
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], json!(true));

    let list = plugins
        .invoke("wake.list", json!({}), Some("endra".to_string()))
        .await
        .unwrap();
    assert_eq!(list["rules"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn webhook_endpoint_respects_peer_target_device_per_rule_token_and_cooldown() {
    let dir = TempDir::new("wake-webhook");
    let paths = DataPaths::from_root(&dir.path);
    paths.ensure_dirs().unwrap();
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let plugins = PluginRegistry::new();
    let mut cfg = NodeConfig::default_for_root(dir.path.clone());
    cfg.device_id = "mac".to_string();

    let llm_concrete = Arc::new(CountingWakeLlm {
        calls: AtomicUsize::new(0),
    });
    let state = ApiState::new(paths.clone(), store.clone(), plugins.clone(), cfg)
        .with_api_token("node-master-secret")
        .with_llm_override(llm_concrete.clone());

    let char_cfg = CharacterConfig::new("endra", "Endra", "You are Endra.", "deepseek-v4");
    state.save_character(&char_cfg).unwrap();
    register_wake_tools(&plugins, "endra", "mac", store.clone(), None).unwrap();

    // Webhook 1: targeted to `mac` (this peer).
    let mac_hook = plugins
        .invoke(
            "wake.create",
            json!({
                "name": "github-push",
                "prompt": "React to incoming GitHub webhook",
                "kind": "webhook",
                "target_device": "mac",
                "cooldown_secs": 60
            }),
            Some("endra".to_string()),
        )
        .await
        .unwrap();
    let mac_path = mac_hook["webhook_path"].as_str().unwrap().to_string();
    let mac_token = mac_hook["webhook_token"].as_str().unwrap().to_string();

    // Webhook 2: targeted to `vps` (a different peer) -> must 404 on `mac`.
    let vps_hook = plugins
        .invoke(
            "wake.create",
            json!({
                "name": "vps-only-hook",
                "prompt": "Only VPS should accept this",
                "kind": "webhook",
                "target_device": "vps"
            }),
            Some("endra".to_string()),
        )
        .await
        .unwrap();
    let vps_path = vps_hook["webhook_path"].as_str().unwrap().to_string();
    let vps_token = vps_hook["webhook_token"].as_str().unwrap().to_string();

    let mut events_rx = state.subscribe_events();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = build_api_router(state);
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = format!("http://{addr}");

    // Wrong token -> 401 (bypasses master node token, uses per-rule secret).
    let unauth = http
        .post(format!("{base}{mac_path}"))
        .header("Authorization", "Bearer wrong-token")
        .body("hello")
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Peer mismatch (`target_device = vps` hit on `mac`) -> 404.
    let wrong_peer = http
        .post(format!("{base}{vps_path}"))
        .header("X-Wake-Token", &vps_token)
        .body("hello")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_peer.status(), reqwest::StatusCode::NOT_FOUND);

    // Valid per-rule token on matching peer -> 202 Accepted and wakes character!
    let ok_res = http
        .post(format!("{base}{mac_path}"))
        .header("Authorization", format!("Bearer {mac_token}"))
        .body(r#"{"event":"push","repo":"Animus"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(ok_res.status(), reqwest::StatusCode::ACCEPTED);
    let ok_body: Value = ok_res.json().await.unwrap();
    assert_eq!(ok_body["accepted"], json!(true));
    assert_eq!(ok_body["device_id"], json!("mac"));

    // Immediate second hit inside cooldown -> 429 Too Many Requests.
    let rate_limited = http
        .post(format!("{base}{mac_path}"))
        .header("X-Wake-Token", &mac_token)
        .body("again")
        .send()
        .await
        .unwrap();
    assert_eq!(rate_limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);

    // Wait for pushed CharacterStream TurnCompleted from the woken character.
    let mut saw_reply = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(ServerPushEvent::CharacterStream {
            character_id,
            event: RuntimeStreamEvent::TurnCompleted { final_message, .. },
        })) = tokio::time::timeout(std::time::Duration::from_millis(500), events_rx.recv()).await
        {
            if character_id == "endra"
                && final_message
                    .as_deref()
                    .is_some_and(|m| m.contains("Awake #1"))
            {
                saw_reply = true;
                break;
            }
        }
    }
    assert!(saw_reply, "expected character wakeup stream after webhook");
    assert_eq!(llm_concrete.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn timer_failure_is_durable_and_stale_commands_cannot_replay_a_step() {
    use animus_node::core::jobs::Phase;
    use animus_node::network::jobs::{Command, NewJob};
    struct Offline;
    impl LlmProvider for Offline {
        fn complete<'a>(&'a self, _: ModelRequest<'a>) -> BoxFuture<'a,Result<Vec<ModelOutputItem>,String>> {
            Box::pin(async { Err("offline".into()) })
        }
    }
    let dir = TempDir::new("wake-failure");
    let paths = DataPaths::from_root(&dir.path);
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let mut cfg = NodeConfig::default_for_root(dir.path.clone());
    cfg.device_id = "mac".into();
    let state = ApiState::new(paths.clone(), store.clone(), PluginRegistry::new(), cfg.clone())
        .with_llm_override(Arc::new(Offline));
    state.save_character(&CharacterConfig::new("a","A","hi","mock")).unwrap();
    register_wake_tools(&state.plugins, "a", "mac", store.clone(), None).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
    state.plugins.invoke("wake.create", json!({
        "name":"test", "prompt":"wake up", "kind":"once", "fire_at_ms":now+1000
    }), Some("a".to_string())).await.unwrap();
    assert_eq!(state.evaluate_wake_rules_at(now+1500).await.unwrap(), 1);
    let row = tokio::time::timeout(std::time::Duration::from_secs(4), async {
        loop {
            let head = store.jobs("a".into()).await.unwrap().remove(0);
            if head.job.error.is_some() { break head; }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert_eq!(row.job.phase, Phase::Ready);
    assert_eq!(row.job.attempts, 1);
    assert_eq!(state.evaluate_wake_rules_at(now+1501).await.unwrap(), 0);
    let action = |revision, text: &str| Command {revision,action:text.into(),destination:None};
    state.control_job("a", row.job.id, action(row.revision, "pause")).await.unwrap();
    assert!(state.control_job("a", row.job.id, action(row.revision, "resume")).await.is_err());
    let recovered = ApiState::new(paths, store.clone(), PluginRegistry::new(), cfg)
        .with_llm_override(Arc::new(CountingWakeLlm {calls:AtomicUsize::new(0)}));
    let paused = store.jobs("a".into()).await.unwrap().remove(0);
    let dep = recovered.create_job("a", NewJob {title:"after".into(), steps:vec!["then".into()],
        depends_on:Some(row.job.id), allow_tools:false}).await.unwrap();
    assert!(!recovered.run_next_job("a").await.unwrap());
    recovered.control_job("a", row.job.id, action(paused.revision,"resume")).await.unwrap();
    assert!(recovered.run_next_job("a").await.unwrap());
    assert!(recovered.run_next_job("a").await.unwrap());
    let heads = store.jobs("a".into()).await.unwrap();
    assert_eq!(heads.len(), 2);
    assert!(heads.iter().all(|h| h.job.phase == Phase::Done));
    assert_eq!(heads.iter().find(|h| h.job.id == dep).unwrap().job.results, ["Awake #2"]);
}

#[tokio::test]
async fn interrupted_tool_step_requires_explicit_review_instead_of_automatic_replay() {
    use animus_node::core::{EventEnvelope, EventPayload, jobs::Phase};
    use animus_node::network::jobs::NewJob;
    let dir = TempDir::new("interrupted-job");
    let paths = DataPaths::from_root(&dir.path);
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let mut cfg = NodeConfig::default_for_root(dir.path.clone());
    cfg.device_id = "mac".into();
    let llm = Arc::new(CountingWakeLlm { calls: AtomicUsize::new(0) });
    let state = ApiState::new(paths, store.clone(), PluginRegistry::new(), cfg)
        .with_llm_override(llm.clone());
    state.save_character(&CharacterConfig::new("a","A","hi","mock")).unwrap();
    state.create_job("a", NewJob { title:"Job".into(), steps:vec!["write report".into()],
        depends_on:None, allow_tools:true }).await.unwrap();
    let mut ready = store.jobs("a".into()).await.unwrap().remove(0);
    ready.job.start("mac", Uuid::new_v4());
    let running = EventEnvelope::new(Uuid::now_v7(), "a", 1, "mac",
        EventPayload::JobChanged { previous:Some(ready.revision), job:Box::new(ready.job) }).unwrap();
    assert!(store.change_job(running).await.unwrap());
    assert!(state.run_next_job("a").await.unwrap());
    assert!(!state.run_next_job("a").await.unwrap());
    assert_eq!(store.jobs("a".into()).await.unwrap()[0].job.phase, Phase::Review);
    assert_eq!(llm.calls.load(Ordering::SeqCst), 0);
}
