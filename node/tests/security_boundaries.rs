use std::fs;
use std::path::PathBuf;

use animus_node::network::{ApiState, build_api_router};
use animus_node::runtime::{
    NodeConfig, PluginRegistry, SecurityGuardrails, register_coding_tools_with_guardrails,
};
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let plugins = PluginRegistry::new();
    let guardrails = SecurityGuardrails::default_for_data_dir(
        Some(paths.root()),
        &[],
        Some(addr.port()),
        true,
    );
    register_coding_tools_with_guardrails(
        &plugins,
        ws.clone(),
        paths.blobs_dir.clone(),
        guardrails,
        None,
    )
    .unwrap();

    let state =
        ApiState::new(paths.clone(), store, plugins.clone(), cfg).with_api_token("secret-tok");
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

    // 6. Personal-agent model: ordinary files outside `ws` are freely readable,
    //    while Animus trust roots (`config.json`, `device.key`, `api.token`) and
    //    symlinks pointing to them are denied for both `read` and `bash`.
    let outside_note = dir.path.join("notes.txt");
    fs::write(&outside_note, "personal-note-ok").unwrap();
    let read_ok = plugins
        .invoke("read", json!({ "path": outside_note.to_string_lossy() }), None)
        .await
        .expect("ordinary file outside default_cwd must be readable");
    assert_eq!(read_ok["content"], "personal-note-ok");

    let token_file = paths.root().join("api.token");
    fs::write(&token_file, "TOP_SECRET_API_TOKEN\n").unwrap();

    let err_cfg = plugins
        .invoke(
            "read",
            json!({ "path": paths.root().join("config.json").to_string_lossy() }),
            None,
        )
        .await
        .expect_err("reading Animus config.json must be denied");
    assert!(err_cfg.contains("access denied"), "got: {err_cfg}");

    #[cfg(unix)]
    {
        let symlink_path = ws.join("sneaky_link");
        std::os::unix::fs::symlink(&token_file, &symlink_path).unwrap();
        let err_link = plugins
            .invoke("read", json!({ "path": "sneaky_link" }), None)
            .await
            .expect_err("symlink pointing to api.token must be denied");
        assert!(err_link.contains("access denied"), "got: {err_link}");
    }

    // 7. OS-level `bash` sandbox blocks reading protected Animus secrets and
    //    prevents reaching the local Animus HTTP API port (macOS sandbox-exec).
    #[cfg(target_os = "macos")]
    {
        let bash_secret = plugins
            .invoke(
                "bash",
                json!({
                    "command": format!("cat '{}'", token_file.display()),
                    "wait_ms": 5000
                }),
                None,
            )
            .await
            .expect("bash invocation returns result");
        assert_ne!(
            bash_secret["exit_code"].as_i64(),
            Some(0),
            "sandbox-exec must block cat of api.token: {bash_secret}"
        );
        assert!(
            !bash_secret["output"]
                .as_str()
                .unwrap_or("")
                .contains("TOP_SECRET_API_TOKEN"),
            "api.token content must not leak: {bash_secret}"
        );

        let bash_note = plugins
            .invoke(
                "bash",
                json!({
                    "command": format!("cat '{}'", outside_note.display()),
                    "wait_ms": 5000
                }),
                None,
            )
            .await
            .expect("bash ordinary file read");
        assert_eq!(bash_note["exit_code"].as_i64(), Some(0));
        assert!(
            bash_note["output"]
                .as_str()
                .unwrap_or("")
                .contains("personal-note-ok")
        );

        let bash_api = plugins
            .invoke(
                "bash",
                json!({
                    "command": format!("curl -fsS --max-time 2 http://127.0.0.1:{}/health", addr.port()),
                    "wait_ms": 5000
                }),
                None,
            )
            .await
            .expect("bash localhost port probe");
        assert_ne!(
            bash_api["exit_code"].as_i64(),
            Some(0),
            "sandbox-exec must block bash from calling local Animus HTTP API port: {bash_api}"
        );
    }

    // 8. Bash child environment is cleaned (does not inherit host secrets like ANIMUS_API_TOKEN).
    let bash_env = plugins
        .invoke(
            "bash",
            json!({
                "command": "env",
                "wait_ms": 5000
            }),
            None,
        )
        .await
        .expect("bash env");
    assert_eq!(bash_env["exit_code"].as_i64(), Some(0));
    let env_out = bash_env["output"].as_str().unwrap_or("");
    assert!(!env_out.contains("ANIMUS_API_TOKEN="));
    assert!(!env_out.contains("OPENAI_API_KEY="));

    server.abort();
}
