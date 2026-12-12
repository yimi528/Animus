use std::convert::Infallible;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::core::{
    CompactReference, CompactTrigger, CoreState, EventEnvelope, EventPayload, MemoryLayer,
    MemoryUpdateSource,
};
use crate::runtime::{CharacterConfig, DreamingEngine, RuntimeStreamEvent};

use super::state::ApiState;

/// Character operations available to authenticated shared-workstation sessions.
#[cfg(unix)]
pub(super) fn shared_router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/characters", get(list_characters))
        .route("/api/v1/characters/{id}/memory", get(get_memory))
        .route("/api/v1/characters/{id}/memory/{layer}", put(put_memory_layer))
        .route("/api/v1/characters/{id}/active-stream", get(get_active_stream))
        .route("/api/v1/characters/{id}/messages", post(send_message))
}

pub fn router() -> Router<ApiState> {
    Router::new()
        .merge(super::skills::router())
        .route(
            "/api/v1/characters",
            get(list_characters).post(upsert_character),
        )
        .route(
            "/api/v1/characters/{id}",
            get(get_character)
                .patch(patch_character)
                .delete(delete_character),
        )
        .route("/api/v1/characters/{id}/memory", get(get_memory))
        .route("/api/v1/characters/{id}/memory/history", get(memory_history))
        .route(
            "/api/v1/characters/{id}/memory/{layer}",
            put(put_memory_layer),
        )
        .route("/api/v1/characters/{id}/experiences", get(list_experiences))
        .route("/api/v1/characters/{id}/experiences/search", post(search_experiences))
        .route(
            "/api/v1/characters/{id}/experiences/{exp_id}/stream",
            get(get_experience_stream),
        )
        .route("/api/v1/characters/{id}/active-stream", get(get_active_stream))
        .merge(super::projects::router())
        .route("/api/v1/characters/{id}/revoke", post(revoke_events))
        .route("/api/v1/characters/{id}/dream", post(trigger_dream))
        .route("/api/v1/characters/{id}/compact", post(trigger_compact))
        .route("/api/v1/characters/{id}/messages", post(send_message))
        .route(
            "/api/v1/characters/{id}/messages/stream",
            post(send_message_stream),
        )
}

async fn list_characters(
    State(state): State<ApiState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let chars = state.list_characters().map_err(internal_err)?;
    Ok(Json(json!({ "characters": chars })))
}

async fn upsert_character(
    State(state): State<ApiState>,
    Json(cfg): Json<CharacterConfig>,
) -> Result<Json<CharacterConfig>, (StatusCode, Json<Value>)> {
    if let Err(err) = CharacterConfig::validate_id(&cfg.character_id) {
        return Err(bad_request(&err));
    }
    state.save_character(&cfg).map_err(internal_err)?;
    state.evict_runtime(&cfg.character_id);
    Ok(Json(cfg))
}

async fn get_character(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<CharacterConfig>, (StatusCode, Json<Value>)> {
    if let Err(err) = CharacterConfig::validate_id(&id) {
        return Err(bad_request(&err));
    }
    state.load_character(&id).map(Json).map_err(not_found)
}

#[derive(Debug, Deserialize)]
struct CharacterPatch {
    display_name: Option<String>,
    base_instructions: Option<String>,
    model: Option<String>,
    max_steps: Option<usize>,
    max_recent_experiences: Option<usize>,
}

async fn patch_character(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(patch): Json<CharacterPatch>,
) -> Result<Json<CharacterConfig>, (StatusCode, Json<Value>)> {
    if let Err(err) = CharacterConfig::validate_id(&id) {
        return Err(bad_request(&err));
    }
    let mut cfg = state.load_character(&id).map_err(not_found)?;
    if let Some(v) = patch.display_name {
        cfg.display_name = v;
    }
    if let Some(v) = patch.base_instructions {
        cfg.base_instructions = v;
    }
    if let Some(v) = patch.model {
        cfg.model = v;
    }
    if let Some(v) = patch.max_steps {
        cfg.max_steps = v;
    }
    if let Some(v) = patch.max_recent_experiences {
        cfg.max_recent_experiences = v;
    }
    state.save_character(&cfg).map_err(internal_err)?;
    state.evict_runtime(&id);
    Ok(Json(cfg))
}

async fn delete_character(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if let Err(err) = CharacterConfig::validate_id(&id) {
        return Err(bad_request(&err));
    }
    let deleted = state.delete_character(&id).map_err(internal_err)?;
    state.evict_runtime(&id);
    Ok(Json(json!({ "character_id": id, "deleted": deleted })))
}

async fn get_memory(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let events = state
        .store
        .load_for_fold(&id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;
    let core = CoreState::fold(&id, &events);
    Ok(Json(json!({
        "character_id": id,
        "soul": {
            "content": core.memory(MemoryLayer::Soul).content,
            "revision": core.memory(MemoryLayer::Soul).revision,
        },
        "user_long_term": {
            "content": core.memory(MemoryLayer::UserLongTerm).content,
            "revision": core.memory(MemoryLayer::UserLongTerm).revision,
        },
        "user_recent": {
            "content": core.memory(MemoryLayer::UserRecent).content,
            "revision": core.memory(MemoryLayer::UserRecent).revision,
        },
    })))
}

/// Reconstruct only effective versions, in fold order. Digested IDs describe
/// input to a consolidation pass, not a claim that each fact came from it.
async fn memory_history(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    use crate::core::{InputOrigin, ModelOutputItem};
    use std::collections::HashMap;

    let events = state.store.load_for_fold(&id).await.map_err(|e| internal_err(e.to_string()))?;
    let mut core = CoreState::new(&id);
    let mut versions = Vec::new();
    let mut inputs = HashMap::new();
    for event in &events {
        if let EventPayload::MemoryUpdated { layer, base_revision, .. } = &event.payload {
            if core.memory(*layer).revision == *base_revision {
                core.apply_in_place(event);
                versions.push((event, core.memory(*layer).locked, core.memory(*layer).content.clone()));
            }
        } else {
            core.apply_in_place(event);
            if event.payload.sync_channel() == crate::core::SyncChannel::Stream {
                inputs.insert(event.event_id, event);
            }
        }
    }
    let mut rows = Vec::new();
    for (event, locked, content) in versions.into_iter().rev() {
        let EventPayload::MemoryUpdated { layer, base_revision, source, digested_event_ids, .. } =
            &event.payload else { continue };
        let mut evidence = Vec::new();
        for key in digested_event_ids {
            if core.revoked_event_ids.contains(key) { continue; }
            let Some(input) = inputs.get(key) else { continue };
            let text = match &input.payload {
                EventPayload::InputRecorded { origin: InputOrigin::UserClient, content, .. } => content,
                EventPayload::AgentStepCompleted { outputs, .. } => {
                    let Some(text) = outputs.iter().rev().find_map(|item| match item {
                        ModelOutputItem::Message { text } => Some(text),
                        _ => None,
                    }) else { continue };
                    text
                }
                _ => continue,
            };
            let Some(exp) = input.payload.experience_id() else { continue };
            evidence.push(json!({
                "event_id": key, "experience_id": exp, "time": input.occurred_at,
                "title": core.experiences.get(&exp).and_then(|x| x.title.as_deref()),
                "text": text.chars().take(500).collect::<String>()
            }));
        }
        rows.push(json!({
            "id": event.event_id, "layer": layer, "revision": base_revision + 1,
            "content": content, "locked": locked, "time": event.occurred_at,
            "device": event.source_device_id, "source": source, "evidence": evidence,
        }));
    }
    Ok(Json(json!(rows)))
}

#[derive(Debug, Deserialize)]
struct PutMemoryBody {
    content: String,
    expected_revision: Option<u64>,
    locked: Option<bool>,
}

async fn put_memory_layer(
    State(state): State<ApiState>,
    Path((id, layer_str)): Path<(String, String)>,
    Json(body): Json<PutMemoryBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let layer = match layer_str.as_str() {
        "soul" => MemoryLayer::Soul,
        "user_long_term" => MemoryLayer::UserLongTerm,
        "user_recent" => MemoryLayer::UserRecent,
        other => return Err(bad_request(format!("unknown memory layer `{other}`"))),
    };

    let events = state
        .store
        .load_for_fold(&id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;
    let core = CoreState::fold(&id, &events);
    let base_revision = core.memory(layer).revision;
    if body.expected_revision.is_some_and(|revision| revision != base_revision) {
        return Err((StatusCode::CONFLICT, Json(json!({"error": "Memory changed, reload first"}))));
    }
    let device_id = state.config_snapshot().device_id;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let envelope = EventEnvelope::new(
        Uuid::now_v7(),
        id.clone(),
        now_ms,
        device_id,
        EventPayload::MemoryUpdated {
            layer,
            source: MemoryUpdateSource::Manual,
            content: body.content,
            base_revision,
            digested_event_ids: vec![],
            locked: body.locked,
            resolves_conflict_id: None,
        },
    )
    .map_err(|e| bad_request(e.to_string()))?;

    if !state.store.commit_memory(vec![envelope]).await.map_err(|e| internal_err(e.to_string()))? {
        return Err((StatusCode::CONFLICT, Json(json!({"error": "Memory changed, reload first"}))));
    }
    state.evict_runtime(&id);
    state.publish_event(super::ServerPushEvent::StateChanged { character_id: Some(id.clone()) });
    state.coordinator.notify_priority_change();

    Ok(Json(json!({
        "character_id": id,
        "layer": layer_str,
        "revision": base_revision + 1,
    })))
}

async fn list_experiences(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let events = state
        .store
        .load_for_fold(&id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;
    let core = CoreState::fold(&id, &events);
    let mut list: Vec<_> = core.experiences.values().collect();
    list.sort_by(|a, b| b.last_active_at.cmp(&a.last_active_at));

    let items: Vec<Value> = list
        .into_iter()
        .map(|e| {
            json!({
                "experience_id": e.experience_id,
                "title": e.title,
                "status": e.status,
                "source_device_id": e.source_device_id,
                "created_at": e.created_at,
                "last_active_at": e.last_active_at,
                "latest_checkpoint_id": e.latest_checkpoint_id,
            })
        })
        .collect();
    Ok(Json(json!({ "experiences": items })))
}

async fn search_experiences(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(query): Json<crate::storage::sqlite::ExperienceQuery>,
) -> Result<Json<Vec<crate::storage::sqlite::SearchHit>>, (StatusCode, Json<Value>)> {
    CharacterConfig::validate_id(&id).map_err(|e| bad_request(&e))?;
    query.validate().map_err(bad_request)?;
    state.store.search_experiences(id, query).await.map(Json)
        .map_err(|e| internal_err(e.to_string()))
}

async fn get_experience_stream(
    State(state): State<ApiState>,
    Path((id, exp_id)): Path<(String, Uuid)>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let events = state
        .store
        .load_experience_stream(&id, exp_id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;
    Ok(Json(json!({
        "character_id": id,
        "experience_id": exp_id,
        "events": events,
    })))
}

async fn get_active_stream(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let device_id = state.config_snapshot().device_id;
    let all = state
        .store
        .load_for_fold(&id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;
    let core = CoreState::fold(&id, &all);
    let exp_id = core.resolve_active_experience_for_device(&device_id);
    let events = match exp_id {
        Some(eid) => state
            .store
            .load_experience_stream(&id, eid)
            .await
            .map_err(|e| internal_err(e.to_string()))?,
        None => Vec::new(),
    };
    let revoked_event_ids: Vec<Uuid> = core.revoked_event_ids.into_iter().collect();
    Ok(Json(json!({
        "character_id": id,
        "experience_id": exp_id,
        "events": events,
        "revoked_event_ids": revoked_event_ids,
    })))
}

#[derive(Debug, Deserialize)]
struct RevokeEventsBody {
    experience_id: Uuid,
    target_event_ids: Vec<Uuid>,
    #[serde(default)]
    reason: Option<String>,
}

async fn revoke_events(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<RevokeEventsBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if body.target_event_ids.is_empty() {
        return Err(bad_request("target_event_ids must not be empty"));
    }
    let device_id = state.config_snapshot().device_id;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let envelope = EventEnvelope::new(
        Uuid::now_v7(),
        &id,
        now_ms,
        device_id,
        EventPayload::EventRevoked {
            experience_id: body.experience_id,
            target_event_ids: body.target_event_ids.clone(),
            reason: body.reason,
        },
    )
    .map_err(|e| bad_request(e.to_string()))?;
    let event_id = envelope.event_id;
    state
        .store
        .append_local(envelope)
        .await
        .map_err(|e| internal_err(e.to_string()))?;
    state.evict_runtime(&id);

    Ok(Json(json!({
        "character_id": id,
        "revoke_event_id": event_id,
        "revoked_count": body.target_event_ids.len(),
    })))
}

async fn trigger_dream(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if let Err(err) = CharacterConfig::validate_id(&id) {
        return Err(bad_request(&err));
    }
    let char_cfg = state.load_character(&id).map_err(not_found)?;
    let node_cfg = state.config_snapshot();
    let llm = state.current_llm();

    // Acquire global exclusive Dreaming lease when cloud sync is configured (AGENTS.md §7).
    let _lease = if let Some(cloud) = state.coordinator.cloud_client() {
        match cloud
            .acquire_lease_with_watchdog(
                format!("dream:{id}"),
                &node_cfg.device_id,
                std::time::Duration::from_secs(60),
                std::time::Duration::from_secs(15),
            )
            .await
        {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => {
                return Err((
                    StatusCode::CONFLICT,
                    Json(json!({ "error": "another device currently holds the Dreaming lease" })),
                ));
            }
            Err(err) => return Err(internal_err(format!("failed to acquire Dreaming lease: {err}"))),
        }
    } else {
        None
    };

    let outcome = DreamingEngine::run_once(
        &id,
        &node_cfg.device_id,
        &char_cfg.model,
        &state.store,
        &llm,
    )
    .await
    .map_err(internal_err)?;
    state.evict_runtime(&id);
    state.coordinator.notify_priority_change();
    Ok(Json(json!({ "outcome": format!("{outcome:?}") })))
}

#[derive(Debug, Default, Deserialize)]
struct TriggerCompactBody {
    #[serde(default)]
    extra_references: Vec<CompactReference>,
}

async fn trigger_compact(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    body: Option<Json<TriggerCompactBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let rt_arc = state.get_or_load_runtime(&id).await.map_err(not_found)?;
    let extra_refs = body.map(|Json(b)| b.extra_references).unwrap_or_default();
    let mut rt = rt_arc.lock().await;
    let outcome = rt
        .compact_now(CompactTrigger::Manual, extra_refs)
        .await
        .map_err(internal_err)?;
    Ok(Json(json!(outcome)))
}

#[derive(Debug, Deserialize)]
struct SendMessageBody {
    text: String,
}

async fn send_message(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let rt_arc = state.get_or_load_runtime(&id).await.map_err(not_found)?;
    let mut rt = rt_arc.lock().await;
    let outcome = rt
        .handle_user_input(body.text)
        .await
        .map_err(internal_err)?;
    Ok(Json(json!(outcome)))
}

async fn send_message_stream(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, Json<Value>)> {
    let rt_arc = state.get_or_load_runtime(&id).await.map_err(not_found)?;

    let (tx, rx) = mpsc::channel::<RuntimeStreamEvent>(64);
    tokio::spawn(async move {
        let mut rt = rt_arc.lock().await;
        if let Err(err) = rt.handle_user_input_stream(body.text, tx.clone()).await {
            let _ = tx.send(RuntimeStreamEvent::Error { message: err }).await;
        }
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        let ev = rx.recv().await?;
        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
        Some((Ok(Event::default().data(data)), rx))
    });

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

fn bad_request(msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": msg.into() })),
    )
}

fn not_found(msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (StatusCode::NOT_FOUND, Json(json!({ "error": msg.into() })))
}

fn internal_err(msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": msg.into() })),
    )
}
