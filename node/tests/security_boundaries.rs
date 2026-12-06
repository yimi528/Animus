use std::fs;
use std::path::PathBuf;

use animus_node::network::{ApiState, build_api_router};
use animus_node::runtime::{NodeConfig, PluginRegistry, register_coding_tools};
use animus_node::storage::{DataPaths, SqliteStore, StoreHandle};
use reqwest::StatusCode;
use serde_json::json;
use tokio::net::TcpListener;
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

#[tokio::test]
async fn local_api_enforces_bearer_token_host_guard_and_character_id_validation() {
    let dir = TempDir::new("sec-api");
    let paths = DataPaths::from_root(&dir.path);
    paths.ensure_dirs().unwrap();

    let ws = dir.path.join("workspace");
    fs::create_dir_all(&ws).unwrap();
    let cfg = NodeConfig::load_or_create(&paths.root().join("config.json"), ws.clone()).unwrap();
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let plugins = PluginRegistry::new();
    register_coding_tools(&plugins, ws.clone(), paths.blobs_dir.clone(), None).unwrap();

    let state =
        ApiState::new(paths.clone(), store, plugins.clone(), cfg).with_api_token("secret-tok");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, build_api_router(state)).await.unwrap();
    });

    let base = format!("http://{addr}");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. `/health` works on localhost without auth token.
    let res = http.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 2. DNS rebinding Host header is rejected with 403.
    let res = http
        .get(format!("{base}/api/v1/config"))
        .header("Host", "evil.example.com:8787")
        .bearer_auth("secret-tok")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // 3. Missing or wrong Bearer token is rejected with 401.
    let res = http.get(format!("{base}/api/v1/config")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // 4. Valid Bearer token succeeds.
    let res = http
        .get(format!("{base}/api/v1/config"))
        .bearer_auth("secret-tok")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 5. Path traversal `character_id: "../config"` is rejected with 400 and cannot touch config.json.
    let before_cfg = fs::read_to_string(paths.root().join("config.json")).unwrap();
    let res = http
        .post(format!("{base}/api/v1/characters"))
        .bearer_auth("secret-tok")
        .json(&json!({
            "character_id": "../config",
            "display_name": "Pwned",
            "base_instructions": "x",
            "model": "gpt-5"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        fs::read_to_string(paths.root().join("config.json")).unwrap(),
        before_cfg
    );

    // 6. Filesystem tools block `..` and absolute path escape outside workspace_root.
    let outside = dir.path.join("secret.txt");
    fs::write(&outside, "top-secret").unwrap();
    let err_rel = plugins
        .invoke("read", json!({ "path": "../secret.txt" }), None)
        .await
        .unwrap_err();
    assert!(err_rel.contains("escapes workspace root"), "got: {err_rel}");

    let err_abs = plugins
        .invoke("read", json!({ "path": outside.to_string_lossy() }), None)
        .await
        .unwrap_err();
    assert!(err_abs.contains("escapes workspace root"), "got: {err_abs}");

    server.abort();
}
