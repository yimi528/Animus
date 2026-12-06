use std::fs;
use std::path::PathBuf;

use animus_node::network::{ApiState, build_api_router, register_plugin_discover_tool};
use animus_node::runtime::{
    NodeConfig, PluginManager, PluginPatch, PluginRegistry, PluginStatus, SecurityGuardrails,
    register_coding_tools,
};
use animus_node::storage::{DataPaths, SqliteStore, StoreHandle};
use reqwest::StatusCode;
use serde_json::{Value, json};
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
async fn js_command_and_mcp_plugins_load_isolate_prefix_and_support_discover() {
    let dir = TempDir::new("plugin-eco");
    let paths = DataPaths::from_root(&dir.path);
    paths.ensure_dirs().unwrap();
    let ws = dir.path.join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("hello.txt"), "world_from_file").unwrap();

    let plugins = PluginRegistry::new();
    plugins.register_tool_docs_capability().unwrap();
    register_plugin_discover_tool(&plugins, "mac").unwrap();
    register_coding_tools(&plugins, ws.clone(), paths.blobs_dir.clone(), None).unwrap();

    let guardrails = SecurityGuardrails::default_for_data_dir(Some(paths.root()), &[], None, true);
    let manager = PluginManager::new(paths.root(), plugins.clone(), guardrails);

    // 1. Global pure JS plugin (composes `callTool("read", ...)` inside QuickJS).
    let js_dir = manager.plugins_dir().join("demo.js");
    fs::create_dir_all(&js_dir).unwrap();
    fs::write(
        js_dir.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "id": "demo.js",
            "name": "Demo JS Plugin",
            "version": "1.0.0",
            "description": "Reads a file and uppercases it via JS.",
            "scope": "global",
            "kind": "js",
            "entry": "index.js",
            "capabilities": [{
                "name": "demo.read_upper",
                "signature": "{ path: string } -> { upper: string }",
                "description": "Read file and return uppercased text.",
                "export": "read_upper"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        js_dir.join("index.js"),
        r#"
        module.exports = {
            read_upper: async (args, { callTool }) => {
                const file = await callTool("read", { path: args.path });
                return { upper: String(file.content).toUpperCase() };
            }
        };
        "#,
    )
    .unwrap();

    // 2. Node-scoped command plugin (must NOT appear in O(1) prompt prefix).
    let cmd_dir = manager.plugins_dir().join("demo.cmd");
    fs::create_dir_all(&cmd_dir).unwrap();
    fs::write(
        cmd_dir.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "id": "demo.cmd",
            "name": "Demo Node Command",
            "version": "0.1.0",
            "description": "Node-only GPU/script tool.",
            "scope": "node",
            "kind": "command",
            "command": ["python3", "run.py"],
            "capabilities": [{
                "name": "demo.node_double",
                "signature": "{ n: number } -> { doubled: number }",
                "description": "Doubles a number on this node."
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cmd_dir.join("run.py"),
        r#"import json, sys
req = json.load(sys.stdin)
n = req["args"]["n"]
print(json.dumps({"doubled": n * 2}))
"#,
    )
    .unwrap();

    // 3. Real MCP stdio plugin (JSON-RPC 2.0 initialize + tools/list + tools/call).
    let mcp_dir = manager.plugins_dir().join("demo.mcp");
    fs::create_dir_all(&mcp_dir).unwrap();
    fs::write(
        mcp_dir.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "id": "demo.mcp",
            "name": "Demo MCP Server",
            "version": "0.1.0",
            "description": "Real stdio MCP test server.",
            "scope": "node",
            "kind": "mcp",
            "mcp": {
                "transport": "stdio",
                "command": ["python3", "-u", "server.py"]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        mcp_dir.join("server.py"),
        r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if mid is None:
        continue
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "demo-mcp", "version": "0.1"}}}
    elif method == "tools/list":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "add", "description": "Add two numbers via MCP", "inputSchema": {"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}}}]}}
    elif method == "tools/call":
        args = msg["params"]["arguments"]
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": str(args["a"] + args["b"])}], "sum": args["a"] + args["b"]}}
    else:
        resp = {"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "not found"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();

    let summary = manager.reload_all().await;
    assert!(
        summary.errors.is_empty(),
        "expected zero plugin load errors, got: {:?}",
        summary.errors
    );
    assert_eq!(summary.loaded.len(), 3);

    // Prefix isolation check: global JS plugin appears in prefix; node-scoped cmd & mcp do NOT.
    let prefix_desc = plugins.describe_for_context(None);
    assert!(prefix_desc.contains("demo.read_upper"));
    assert!(!prefix_desc.contains("demo.node_double"));
    assert!(!prefix_desc.contains("demo.mcp.add"));

    // Agent discovers node-scoped plugins on demand via `plugins.discover`.
    let discovered = plugins
        .invoke("plugins.discover", json!({ "query": "mcp" }), None)
        .await
        .expect("plugins.discover");
    let discovered_str = discovered.to_string();
    assert!(discovered_str.contains("demo.mcp.add"), "got: {discovered_str}");

    // Invoke all three plugin drivers end-to-end.
    let js_out = plugins
        .invoke("demo.read_upper", json!({ "path": "hello.txt" }), None)
        .await
        .expect("js plugin invoke");
    assert_eq!(js_out["upper"], "WORLD_FROM_FILE");

    let cmd_out = plugins
        .invoke("demo.node_double", json!({ "n": 21 }), None)
        .await
        .expect("command plugin invoke");
    assert_eq!(cmd_out["doubled"], 42);

    let mcp_out = plugins
        .invoke("demo.mcp.add", json!({ "a": 7, "b": 35 }), None)
        .await
        .expect("mcp plugin invoke");
    assert_eq!(mcp_out["sum"], 42);

    // Disable JS plugin -> persisted & immediately unregistered from PluginRegistry.
    let patched = manager
        .patch_plugin(
            "demo.js",
            PluginPatch {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("disable plugin");
    assert_eq!(patched.status, PluginStatus::Disabled);
    assert!(
        plugins
            .invoke("demo.read_upper", json!({ "path": "hello.txt" }), None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn plugins_http_api_lists_global_and_nodes_imports_patches_and_protects_builtins() {
    let dir = TempDir::new("plugin-http");
    let paths = DataPaths::from_root(&dir.path);
    paths.ensure_dirs().unwrap();
    let ws = dir.path.join("ws");
    fs::create_dir_all(&ws).unwrap();

    let cfg = NodeConfig::load_or_create(&paths.root().join("config.json"), ws.clone()).unwrap();
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let plugins = PluginRegistry::new();
    plugins.register_tool_docs_capability().unwrap();
    register_plugin_discover_tool(&plugins, &cfg.device_id).unwrap();
    register_coding_tools(&plugins, ws.clone(), paths.blobs_dir.clone(), None).unwrap();

    let state = ApiState::new(paths.clone(), store, plugins, cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, build_api_router(state)).await.unwrap();
    });

    let base = format!("http://{addr}");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();

    // Prepare an external global plugin folder outside data_dir and import via API.
    let import_src = dir.path.join("external_pkg");
    fs::create_dir_all(&import_src).unwrap();
    fs::write(
        import_src.join("manifest.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "id": "ext.greet",
            "name": "Greeter",
            "version": "0.2.0",
            "description": "Simple greeter plugin.",
            "scope": "global",
            "kind": "js",
            "entry": "index.js",
            "capabilities": [{
                "name": "ext.hello",
                "signature": "{ name: string } -> { msg: string }",
                "description": "Greet by name.",
                "export": "hello"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        import_src.join("index.js"),
        "module.exports = { hello: async (a) => ({ msg: 'hi ' + a.name }) };",
    )
    .unwrap();

    let imp_res = http
        .post(format!("{base}/api/v1/plugins/import"))
        .json(&json!({ "source_dir": import_src }))
        .send()
        .await
        .unwrap();
    assert_eq!(imp_res.status(), StatusCode::OK);
    let imp_val: Value = imp_res.json().await.unwrap();
    assert_eq!(imp_val["plugin"]["id"], "ext.greet");
    assert_eq!(imp_val["plugin"]["status"], "loaded");

    let list_val: Value = http
        .get(format!("{base}/api/v1/plugins"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        list_val["global"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "ext.greet")
    );
    assert_eq!(list_val["nodes"].as_array().unwrap().len(), 1);

    // Built-in core plugin cannot be deleted.
    let del_builtin = http
        .delete(format!("{base}/api/v1/plugins/core.coding"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_builtin.status(), StatusCode::BAD_REQUEST);

    // External plugin can be deleted cleanly.
    let del_ext = http
        .delete(format!("{base}/api/v1/plugins/ext.greet"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_ext.status(), StatusCode::OK);

    server.abort();
}
