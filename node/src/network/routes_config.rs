use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::runtime::{NodeConfigPatch, PublicNodeConfig};

use super::state::ApiState;

pub fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/usage", get(usage))
        .route("/api/v1/config", get(get_config).patch(patch_config))
        .route("/api/v1/diagnostics", get(diagnostics))
        .route("/api/v1/tools", get(list_tools))
        .route("/api/v1/approvals", get(approvals).post(decide).delete(clear_grants))
}

async fn approvals(State(state): State<ApiState>) -> Result<Json<Value>, StatusCode> {
    let center = state.plugins.approvals().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let log = state.store.recent_approvals().await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({
        "requests": center.pending(), "history": log, "temporary": center.grant_count(),
        "review_all": state.config_snapshot().bash.review_all_mutations,
    })))
}

async fn decide(
    State(state): State<ApiState>,
    Json(choice): Json<crate::runtime::approvals::Decision>,
) -> Result<Json<bool>, StatusCode> {
    let center = state.plugins.approvals().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    center.decide(choice, "desktop").map_err(|_| StatusCode::CONFLICT)?;
    Ok(Json(true))
}

async fn clear_grants(State(state): State<ApiState>) -> Result<Json<bool>, StatusCode> {
    state.plugins.approvals().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?.clear_grants();
    Ok(Json(true))
}

async fn get_config(State(state): State<ApiState>) -> Json<PublicNodeConfig> {
    Json(state.config_snapshot().to_public())
}

async fn usage(State(state): State<ApiState>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let rows = state.config_snapshot().llm.policy.totals(&state.store).await.map_err(internal_err)?;
    Ok(Json(json!(rows)))
}

async fn patch_config(
    State(state): State<ApiState>,
    Json(patch): Json<NodeConfigPatch>,
) -> Result<Json<PublicNodeConfig>, (StatusCode, Json<Value>)> {
    let updated = {
        let mut guard = state.config.write().unwrap();
        guard.apply_patch(patch);
        guard.clone()
    };

    updated
        .save_atomic(&state.config_file_path())
        .map_err(internal_err)?;
    state.evict_all_runtimes();

    Ok(Json(updated.to_public()))
}

async fn diagnostics(State(state): State<ApiState>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let settings = serde_json::to_value(state.config_snapshot().to_public()).map_err(|e| internal_err(e.to_string()))?;
    let policy = &settings["llm"]["policy"];
    let db = state.store.diagnostics(policy["rates"].to_string())
        .await.map_err(|e| internal_err(e.to_string()))?;
    Ok(Json(state.health.report(db, policy, state.shell_observer.running())))
}

#[derive(Debug, Default, Deserialize)]
struct ScopeQuery {
    character_id: Option<String>,
}

async fn list_tools(
    State(state): State<ApiState>,
    Query(query): Query<ScopeQuery>,
) -> Json<Value> {
    let specs: Vec<Value> = state
        .plugins
        .list_specs(query.character_id.as_deref())
        .into_iter()
        .map(|s| {
            json!({
                "name": s.name,
                "signature": s.signature,
                "description": s.description,
            })
        })
        .collect();
    Json(json!({ "tools": specs }))
}

fn internal_err(msg: String) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": msg })),
    )
}
