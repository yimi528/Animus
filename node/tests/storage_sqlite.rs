use std::fs;
use std::path::PathBuf;

use animus_node::core::{
    CoreState, EventEnvelope, EventPayload, InputOrigin, MemoryLayer, MemoryUpdateSource,
    ModelOutputItem, SyncChannel,
};
use animus_node::storage::{
    AppendOutcome, DataPaths, SqliteStore, StorageError, StoreHandle, SyncBatch, SyncedAck,
    resolve_root_from_env,
};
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

fn env(occurred_at: i64, device: &str, payload: EventPayload) -> EventEnvelope {
    env_for("cloudra", occurred_at, device, payload)
}

fn env_for(
    character_id: &str,
    occurred_at: i64,
    device: &str,
    payload: EventPayload,
) -> EventEnvelope {
    EventEnvelope::new(Uuid::now_v7(), character_id, occurred_at, device, payload)
        .expect("valid envelope")
}

#[test]
fn data_paths_resolution_priority() {
    let explicit = resolve_root_from_env(
        Some(PathBuf::from("/custom/animus")),
        Some(PathBuf::from("/xdg")),
        Some(PathBuf::from("/home/u")),
        None,
        false,
    )
    .unwrap();
    assert_eq!(explicit, PathBuf::from("/custom/animus"));

    let xdg = resolve_root_from_env(
        None,
        Some(PathBuf::from("/xdg")),
        Some(PathBuf::from("/home/u")),
        None,
        false,
    )
    .unwrap();
    assert_eq!(xdg, PathBuf::from("/xdg/animus"));

    let unix_default = resolve_root_from_env(
        None,
        None,
        Some(PathBuf::from("/Users/alice")),
        None,
        false,
    )
    .unwrap();
    assert_eq!(
        unix_default,
        PathBuf::from("/Users/alice/.local/share/animus")
    );

    let win_default = resolve_root_from_env(
        None,
        None,
        None,
        Some(PathBuf::from("C:\\Users\\alice\\AppData\\Local")),
        true,
    )
    .unwrap();
    assert_eq!(
        win_default,
        PathBuf::from("C:\\Users\\alice\\AppData\\Local").join("animus")
    );
}

#[test]
fn local_append_is_idempotent_validates_and_survives_reopen() {
    let dir = TempDir::new("reopen");
    let paths = DataPaths::from_root(&dir.path);

    let exp_id = Uuid::now_v7();
    let e_exp = env(
        100,
        "mac",
        EventPayload::ExperienceCreated {
            experience_id: exp_id,
            title: Some("SQLite test".into()),
        },
    );
    let e_input = env(
        200,
        "mac",
        EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::UserClient,
            content: "hello sqlite".into(),
        },
    );

    {
        let mut store = SqliteStore::open_in_data_dir(&paths).expect("open store");
        assert!(paths.blobs_dir.is_dir());
        assert!(paths.backups_dir.is_dir());

        assert!(matches!(
            store.append_local(&e_exp).unwrap(),
            AppendOutcome::Inserted { .. }
        ));
        assert_eq!(
            store.append_local(&e_exp).unwrap(),
            AppendOutcome::AlreadyExists
        );
        assert!(matches!(
            store.append_local(&e_input).unwrap(),
            AppendOutcome::Inserted { .. }
        ));

        // Invalid event (missing tool result) must be rejected without touching DB.
        let invalid = EventEnvelope {
            event_id: Uuid::now_v7(),
            character_id: "cloudra".into(),
            occurred_at: 300,
            source_device_id: "mac".into(),
            payload: EventPayload::AgentStepCompleted {
                experience_id: exp_id,
                model: "gpt-5".into(),
                outputs: vec![ModelOutputItem::ToolCall {
                    call_id: "missing_call".into(),
                    tool_name: "read".into(),
                    arguments_json: "{}".into(),
                }],
                tool_results: vec![],
            },
        };
        assert!(matches!(
            store.append_local(&invalid),
            Err(StorageError::Core(_))
        ));
    }

    // Reopen from disk and verify exact fold state and experience stream.
    let reopened = SqliteStore::open_in_data_dir(&paths).expect("reopen store");
    let events = reopened.load_for_fold("cloudra").expect("load_for_fold");
    assert_eq!(events, vec![e_exp.clone(), e_input.clone()]);
    assert!(reopened.load_for_fold("other-character").unwrap().is_empty());

    let state = CoreState::fold("cloudra", &events);
    assert_eq!(state.resolve_target_experience(), Some(exp_id));

    let stream = reopened
        .load_experience_stream("cloudra", exp_id)
        .expect("load stream");
    assert_eq!(stream, vec![e_input]);
}

#[test]
fn sync_batch_is_atomic_separates_channel_cursors_and_orders_synced_before_pending() {
    let dir = TempDir::new("sync");
    let paths = DataPaths::from_root(&dir.path);
    let mut store = SqliteStore::open_in_data_dir(&paths).expect("open store");

    let e_local_acked = env(
        100,
        "mac",
        EventPayload::MemoryUpdated {
            layer: MemoryLayer::Soul,
            source: MemoryUpdateSource::Manual,
            content: "I am Animus.".into(),
            base_revision: 0,
            digested_event_ids: vec![],
            locked: None,
            resolves_conflict_id: None,
        },
    );
    let e_local_rejected = env(
        150,
        "mac",
        EventPayload::MemoryUpdated {
            layer: MemoryLayer::UserRecent,
            source: MemoryUpdateSource::Dreaming,
            content: "stale local recent".into(),
            base_revision: 0,
            digested_event_ids: vec![],
            locked: None,
            resolves_conflict_id: None,
        },
    );
    let e_local_still_pending = env(
        200,
        "mac",
        EventPayload::MemoryUpdated {
            layer: MemoryLayer::UserLongTerm,
            source: MemoryUpdateSource::Manual,
            content: "local pending long term".into(),
            base_revision: 0,
            digested_event_ids: vec![],
            locked: None,
            resolves_conflict_id: None,
        },
    );

    store.append_local(&e_local_acked).unwrap();
    store.append_local(&e_local_rejected).unwrap();
    store.append_local(&e_local_still_pending).unwrap();

    // A batch containing an invalid remote event must roll back completely.
    let bad_remote = EventEnvelope {
        event_id: Uuid::now_v7(),
        character_id: "cloudra".into(),
        occurred_at: 180,
        source_device_id: "".into(), // invalid empty device id
        payload: EventPayload::MemoryUpdated {
            layer: MemoryLayer::UserRecent,
            source: MemoryUpdateSource::Dreaming,
            content: "bad".into(),
            base_revision: 0,
            digested_event_ids: vec![],
            locked: None,
            resolves_conflict_id: None,
        },
    };
    let bad_batch = SyncBatch {
        channel: SyncChannel::Priority,
        acked: vec![SyncedAck {
            event_id: e_local_acked.event_id,
            cloud_seq: 10,
        }],
        rejected_event_ids: vec![e_local_rejected.event_id],
        remote_events: vec![(11, bad_remote)],
        new_cursor: Some(11),
    };
    assert!(store.apply_sync_batch(&bad_batch).is_err());
    assert_eq!(store.get_cursor(SyncChannel::Priority).unwrap(), 0);
    assert_eq!(store.list_pending(SyncChannel::Priority, 10).unwrap().len(), 3);

    // Valid batch succeeds atomically.
    let e_remote_recent = env(
        120,
        "vps",
        EventPayload::MemoryUpdated {
            layer: MemoryLayer::UserRecent,
            source: MemoryUpdateSource::Dreaming,
            content: "authoritative cloud recent".into(),
            base_revision: 0,
            digested_event_ids: vec![],
            locked: None,
            resolves_conflict_id: None,
        },
    );
    let good_batch = SyncBatch {
        channel: SyncChannel::Priority,
        acked: vec![SyncedAck {
            event_id: e_local_acked.event_id,
            cloud_seq: 10,
        }],
        rejected_event_ids: vec![e_local_rejected.event_id],
        remote_events: vec![(11, e_remote_recent.clone())],
        new_cursor: Some(11),
    };
    store.apply_sync_batch(&good_batch).unwrap();

    // Priority cursor advanced; Stream cursor untouched.
    assert_eq!(store.get_cursor(SyncChannel::Priority).unwrap(), 11);
    assert_eq!(store.get_cursor(SyncChannel::Stream).unwrap(), 0);

    // Fold order: synced (cloud_seq 10, 11) first, then pending; rejected excluded.
    let loaded = store.load_for_fold("cloudra").unwrap();
    assert_eq!(
        loaded,
        vec![e_local_acked, e_remote_recent, e_local_still_pending]
    );

    let state = CoreState::fold("cloudra", &loaded);
    assert_eq!(
        state.memory(MemoryLayer::UserRecent).content,
        "authoritative cloud recent"
    );
    assert_eq!(
        state.memory(MemoryLayer::UserLongTerm).content,
        "local pending long term"
    );
}

#[test]
fn online_backup_restores_synced_pending_and_cursors_identically() {
    let dir = TempDir::new("backup");
    let paths = DataPaths::from_root(&dir.path);
    let mut store = SqliteStore::open_in_data_dir(&paths).expect("open store");

    let exp_id = Uuid::now_v7();
    let e_synced = env(
        10,
        "vps",
        EventPayload::ExperienceCreated {
            experience_id: exp_id,
            title: Some("Backup check".into()),
        },
    );
    let e_pending = env(
        20,
        "mac",
        EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::UserClient,
            content: "pending message included in backup".into(),
        },
    );

    store
        .apply_sync_batch(&SyncBatch {
            channel: SyncChannel::Priority,
            acked: vec![],
            rejected_event_ids: vec![],
            remote_events: vec![(42, e_synced)],
            new_cursor: Some(42),
        })
        .unwrap();
    store.append_local(&e_pending).unwrap();

    let backup_path = paths.backups_dir.join("snapshot-001.db");
    store.backup_to(&backup_path).expect("create online backup");
    assert!(backup_path.is_file());

    let restored = SqliteStore::open(&backup_path).expect("open backup as fresh store");
    assert_eq!(restored.get_cursor(SyncChannel::Priority).unwrap(), 42);
    assert_eq!(restored.get_cursor(SyncChannel::Stream).unwrap(), 0);
    assert_eq!(
        CoreState::fold("cloudra", &restored.load_for_fold("cloudra").unwrap()),
        CoreState::fold("cloudra", &store.load_for_fold("cloudra").unwrap())
    );
    assert_eq!(
        restored.list_pending(SyncChannel::Stream, 10).unwrap().len(),
        1
    );
    assert_eq!(
        restored.load_experience_stream("cloudra", exp_id).unwrap(),
        vec![e_pending]
    );
}

#[tokio::test]
async fn store_handle_serializes_concurrent_async_writes_without_lock_errors() {
    let dir = TempDir::new("handle-concurrent");
    let paths = DataPaths::from_root(&dir.path);
    let store = SqliteStore::open_in_data_dir(&paths).expect("open store");
    let handle = StoreHandle::spawn(store);

    let exp_id = Uuid::now_v7();
    handle
        .append_local(env_for(
            "alpha",
            1,
            "mac",
            EventPayload::ExperienceCreated {
                experience_id: exp_id,
                title: Some("Concurrent writes".into()),
            },
        ))
        .await
        .expect("create experience");

    let mut tasks = Vec::new();
    for i in 0..16 {
        let h = handle.clone();
        tasks.push(tokio::spawn(async move {
            h.append_local(env_for(
                "alpha",
                100 + i,
                "mac",
                EventPayload::InputRecorded {
                    experience_id: exp_id,
                    origin: InputOrigin::UserClient,
                    content: format!("msg-{i}"),
                },
            ))
            .await
            .expect("concurrent append should succeed")
        }));
    }

    for t in tasks {
        assert!(matches!(
            t.await.expect("task join"),
            AppendOutcome::Inserted { .. }
        ));
    }

    let stream = handle
        .load_experience_stream("alpha", exp_id)
        .await
        .expect("load stream");
    assert_eq!(stream.len(), 16);
    assert!(
        handle
            .load_experience_stream("beta", exp_id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[test]
fn experience_search_backfills_isolated_text_and_tracks_revocations() {
    use animus_node::storage::sqlite::ExperienceQuery;
    let tmp = TempDir::new("search");
    let db = tmp.path.join("history.db");
    let mut store = SqliteStore::open(&db).unwrap();
    let exp = Uuid::now_v7();
    let message = |text: &str| EventPayload::InputRecorded {
        experience_id: exp, origin: InputOrigin::UserClient, content: text.into(),
    };
    let first = env(10, "mac", message("苹果和香蕉 \"OR\""));
    let second = env(10, "pc", EventPayload::AgentStepCompleted {
        experience_id: exp, model: "demo".into(), tool_results: vec![],
        outputs: vec![
            ModelOutputItem::Reasoning {
                item_id: None, summary: vec!["internal private".into()], encrypted_content: None,
            },
            ModelOutputItem::Message { text: "苹果和香蕉".into() },
        ],
    });
    store.append_local_batch(&[
        first.clone(), second.clone(), env_for("other", 11, "pc", message("苹果和香蕉")),
    ]).unwrap();
    drop(store);
    let mut store = SqliteStore::open(&db).unwrap();
    let q = |text: &str| ExperienceQuery { query: text.into(), ..Default::default() };
    let hits = store.search_experiences("cloudra", q("苹果和香蕉")).unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].event_id, second.event_id.to_string());
    let mut next = q("苹果");
    next.before = Some(hits[0].cursor);
    assert_eq!(store.search_experiences("cloudra", next).unwrap().len(), 1);
    assert!(store.search_experiences("cloudra", q("private")).unwrap().is_empty());
    assert_eq!(store.search_experiences("cloudra", q("\"OR\"")).unwrap().len(), 1);
    let mut filter = q("");
    filter.source_device_id = Some("mac".into());
    assert_eq!(store.search_experiences("cloudra", filter).unwrap().len(), 1);
    store.append_local(&env(20, "pc", EventPayload::EventRevoked {
        experience_id: exp, target_event_ids: vec![first.event_id], reason: None,
    })).unwrap();
    store.append_local(&env(1, "vps", message("late arrival"))).unwrap();
    assert_eq!(store.search_experiences("cloudra", q("苹果")).unwrap().len(), 1);
    assert_eq!(store.search_experiences("cloudra", q("late")).unwrap().len(), 1);
}
