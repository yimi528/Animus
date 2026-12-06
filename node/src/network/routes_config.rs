use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::runtime::{NodeConfigPatch, PublicNodeConfig};

use super::state::ApiState;

pub fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/config", get(get_config).patch(patch_config))
        .route("/api/v1/tools", get(list_tools))
        .route("/api/v1/plugins/{plugin_id}", delete(unregister_plugin))
}

async fn get_config(State(state): State<ApiState>) -> Json<PublicNodeConfig> {
    Json(state.config_snapshot().to_public())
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

async fn unregister_plugin(
    State(state): State<ApiState>,
    Path(plugin_id): Path<String>,
    Query(query): Query<ScopeQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let removed = state
        .plugins
        .unregister_plugin(&plugin_id, query.character_id)
        .map_err(internal_err)?;
    Ok(Json(json!({
        "plugin_id": plugin_id,
        "removed_tools": removed,
    })))
}

fn internal_err(msg: String) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": msg })),
    )
}
