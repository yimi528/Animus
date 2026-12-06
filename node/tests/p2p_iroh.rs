use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use animus_node::core::{EventEnvelope, EventPayload, InputOrigin};
use animus_node::network::{
    IncomingNotification, P2pNode, PeerScope, PeerStore, RpcRequest, RpcResponse,
    attach_p2p_routing,
};
use animus_node::runtime::{
    BoxFuture, CapabilitySpec, HostCapability, JsSandbox, PluginRegistry, SandboxConfig,
    register_coding_tools,
};
use animus_node::storage::{DataPaths, SqliteStore, StoreHandle};
use serde_json::{Value, json};
use tokio::sync::mpsc;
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

struct EchoTool;

impl HostCapability for EchoTool {
    fn spec(&self) -> CapabilitySpec {
        CapabilitySpec {
            name: "remote.echo".into(),
            signature: "{ text: string } -> { echoed: string }".into(),
            description: "Echoes text on the target device.".into(),
        }
    }

    fn invoke(&self, args: Value) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing `text`".to_string())?;
            Ok(json!({ "echoed": format!("mac:{text}") }))
        })
    }
}

#[tokio::test]
async fn two_iroh_nodes_enforce_pairing_pull_provisional_tail_and_invoke_remote_tool() {
    let dir_mac = TempDir::new("p2p-mac");
    let dir_pc = TempDir::new("p2p-pc");
    let paths_mac = DataPaths::from_root(&dir_mac.path);
    let paths_pc = DataPaths::from_root(&dir_pc.path);

    let store_mac = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_mac).unwrap());
    let store_pc = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_pc).unwrap());

    let plugins_mac = PluginRegistry::new();
    plugins_mac
        .register_plugin("remote-demo", None, vec![Arc::new(EchoTool)])
        .unwrap();
    let plugins_pc = PluginRegistry::new();

    let peers_mac = PeerStore::load_or_empty(paths_mac.root().join("peers.json")).unwrap();
    let peers_pc = PeerStore::load_or_empty(paths_pc.root().join("peers.json")).unwrap();

    let (notify_tx, mut notify_rx) = mpsc::channel::<IncomingNotification>(8);

    // Start two real embedded Iroh QUIC endpoints (LAN/local mode without external relays).
    let node_mac = P2pNode::start(
        "mac",
        &paths_mac.device_key,
        peers_mac.clone(),
        store_mac.clone(),
        plugins_mac,
        Some(notify_tx),
        false,
    )
    .await
    .expect("start mac iroh node");

    let node_pc = P2pNode::start(
        "pc",
        &paths_pc.device_key,
        peers_pc.clone(),
        store_pc.clone(),
        plugins_pc.clone(),
        None,
        false,
    )
    .await
    .expect("start pc iroh node");

    let mac_addr = node_mac.endpoint_addr();
    let pc_id = node_pc.endpoint_id();

    // 1. Unpaired PC must be rejected with `unauthorized`.
    let unauth = node_pc
        .call_peer(mac_addr.clone(), RpcRequest::GetCapabilities)
        .await
        .expect("RPC roundtrip");
    assert!(
        matches!(unauth, RpcResponse::Error { ref code, .. } if code == "unauthorized"),
        "expected unauthorized, got {unauth:?}"
    );

    // 2. Pair PC with only `Capabilities` scope: GetCapabilities works, InvokeTool is forbidden.
    peers_mac
        .upsert_peer(&pc_id, "My PC", [PeerScope::Capabilities])
        .unwrap();

    let caps = node_pc
        .call_peer(mac_addr.clone(), RpcRequest::GetCapabilities)
        .await
        .expect("capabilities RPC");
    match caps {
        RpcResponse::Capabilities {
            device_id, tools, ..
        } => {
            assert_eq!(device_id, "mac");
            assert!(tools.contains(&"remote.echo".to_string()));
        }
        other => panic!("expected Capabilities, got {other:?}"),
    }

    let forbidden = node_pc
        .call_peer(
            mac_addr.clone(),
            RpcRequest::InvokeTool {
                tool_name: "remote.echo".into(),
                arguments_json: r#"{"text":"nope"}"#.into(),
                character_id: None,
            },
        )
        .await
        .expect("forbidden RPC");
    assert!(
        matches!(forbidden, RpcResponse::Error { ref code, .. } if code == "forbidden"),
        "expected forbidden, got {forbidden:?}"
    );

    // 3. Seed Mac with a local pending (unsynced) experience, grant ExperiencePull, and pull tail.
    let exp_id = Uuid::now_v7();
    let e1 = EventEnvelope::new(
        Uuid::now_v7(),
        "cloudra",
        100,
        "mac",
        EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::UserClient,
            content: "first unsynced line".into(),
        },
    )
    .unwrap();
    let e2 = EventEnvelope::new(
        Uuid::now_v7(),
        "cloudra",
        110,
        "mac",
        EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::UserClient,
            content: "latest unsynced line".into(),
        },
    )
    .unwrap();
    store_mac
        .append_local_batch(vec![e1.clone(), e2.clone()])
        .await
        .unwrap();

    peers_mac
        .upsert_peer(
            &pc_id,
            "My PC",
            [
                PeerScope::Capabilities,
                PeerScope::ExperiencePull,
                PeerScope::Notify,
                PeerScope::RpcTool,
            ],
        )
        .unwrap();

    // Opening on PC combines a cached prefix with Mac's pending tail for this character.
    peers_pc.upsert_peer_with_addr(node_mac.endpoint_id(), "Mac",
        [PeerScope::Capabilities], Some(mac_addr.clone())).unwrap();
    store_pc.append_local_batch(vec![e1.clone()]).await.unwrap();
    animus_node::runtime::register_memory_tools(
        &plugins_pc, "cloudra", "pc", store_pc.clone(), Some(node_pc.clone()), None,
    ).unwrap();
    let opened = plugins_pc.invoke("experience.open", json!({
        "experience_id": exp_id, "source_peer": "Mac"
    }), Some("cloudra".into())).await.unwrap();
    assert_eq!(opened["events"], json!([e1, e2]));
    assert_eq!(opened["provisional_event_ids"], json!([e2.event_id]));
    assert_eq!(store_pc.load_experience_stream("cloudra", exp_id).await.unwrap(), vec![e1.clone()]);

    let pulled = node_pc
        .call_peer(
            mac_addr.clone(),
            RpcRequest::PullExperienceTail {
                character_id: "cloudra".into(),
                experience_id: exp_id,
                after_event_id: Some(e1.event_id),
            },
        )
        .await
        .expect("pull tail RPC");
    match pulled {
        RpcResponse::ExperienceTail {
            provisional,
            events,
            ..
        } => {
            assert!(provisional);
            assert_eq!(events, vec![e2]);
        }
        other => panic!("expected ExperienceTail, got {other:?}"),
    }

    // 4. Remote tool invocation and lightweight notification succeed once authorized.
    let rpc_out = node_pc
        .call_peer(
            mac_addr.clone(),
            RpcRequest::InvokeTool {
                tool_name: "remote.echo".into(),
                arguments_json: r#"{"text":"hello_iroh"}"#.into(),
                character_id: None,
            },
        )
        .await
        .expect("invoke tool RPC");
    match rpc_out {
        RpcResponse::ToolOutput { output_json } => {
            assert!(output_json.contains("mac:hello_iroh"));
        }
        other => panic!("expected ToolOutput, got {other:?}"),
    }

    let ack = node_pc
        .call_peer(
            mac_addr,
            RpcRequest::Notify {
                character_id: "cloudra".into(),
                experience_id: Some(exp_id),
                message: "PC updated experience directory".into(),
            },
        )
        .await
        .expect("notify RPC");
    assert_eq!(ack, RpcResponse::Ack { ok: true });

    let received = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv())
        .await
        .expect("notify recv timeout")
        .expect("notify channel open");
    assert_eq!(received.from_peer_id, pc_id);
    assert_eq!(received.message, "PC updated experience directory");

    node_pc.shutdown().await;
    node_mac.shutdown().await;
}

#[tokio::test]
async fn agent_quickjs_reads_writes_edits_across_devices_via_optional_device_param() {
    let dir_mac = TempDir::new("xdev-mac");
    let dir_pc = TempDir::new("xdev-pc");
    let paths_mac = DataPaths::from_root(&dir_mac.path);
    let paths_pc = DataPaths::from_root(&dir_pc.path);
    let ws_mac = dir_mac.path.join("ws");
    let ws_pc = dir_pc.path.join("ws");
    fs::create_dir_all(&ws_mac).unwrap();
    fs::create_dir_all(&ws_pc).unwrap();

    let store_mac = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_mac).unwrap());
    let store_pc = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_pc).unwrap());

    let plugins_mac = PluginRegistry::new();
    register_coding_tools(&plugins_mac, ws_mac.clone(), paths_mac.blobs_dir.clone(), None).unwrap();

    let plugins_pc = PluginRegistry::new();
    register_coding_tools(&plugins_pc, ws_pc.clone(), paths_pc.blobs_dir.clone(), None).unwrap();

    let peers_mac = PeerStore::load_or_empty(paths_mac.root().join("peers.json")).unwrap();
    let peers_pc = PeerStore::load_or_empty(paths_pc.root().join("peers.json")).unwrap();

    let node_mac = P2pNode::start(
        "mac",
        &paths_mac.device_key,
        peers_mac.clone(),
        store_mac,
        plugins_mac.clone(),
        None,
        false,
    )
    .await
    .unwrap();
    let node_pc = P2pNode::start(
        "pc",
        &paths_pc.device_key,
        peers_pc.clone(),
        store_pc,
        plugins_pc.clone(),
        None,
        false,
    )
    .await
    .unwrap();

    // Mutually pair Mac <-> PC with RpcTool first, verifying elevated write/bash require RpcShell.
    peers_mac
        .upsert_peer_with_addr(
            node_pc.endpoint_id(),
            "pc",
            [PeerScope::Capabilities, PeerScope::RpcTool, PeerScope::RpcShell],
            Some(node_pc.endpoint_addr()),
        )
        .unwrap();
    peers_pc
        .upsert_peer_with_addr(
            node_mac.endpoint_id(),
            "mac",
            [PeerScope::Capabilities, PeerScope::RpcTool],
            Some(node_mac.endpoint_addr()),
        )
        .unwrap();

    // Without RpcShell, remote `write` on PC must be rejected with `forbidden`.
    let denied_write = node_mac
        .call_peer(
            node_pc.endpoint_addr(),
            RpcRequest::InvokeTool {
                tool_name: "write".into(),
                arguments_json: r#"{"path":"nope.txt","content":"x"}"#.into(),
                character_id: None,
            },
        )
        .await
        .expect("rpc roundtrip");
    assert!(
        matches!(denied_write, RpcResponse::Error { ref code, .. } if code == "forbidden"),
        "expected forbidden without RpcShell, got {denied_write:?}"
    );

    // Multi-hop forwarding (`device` inside inbound InvokeTool args) must also be rejected.
    let denied_pivot = node_mac
        .call_peer(
            node_pc.endpoint_addr(),
            RpcRequest::InvokeTool {
                tool_name: "read".into(),
                arguments_json: r#"{"path":"x.txt","device":"other-peer"}"#.into(),
                character_id: None,
            },
        )
        .await
        .expect("rpc roundtrip");
    assert!(
        matches!(denied_pivot, RpcResponse::Error { ref code, .. } if code == "forbidden"),
        "expected forbidden for multi-hop pivot, got {denied_pivot:?}"
    );

    // Grant RpcShell to Mac on PC and verify full cross-device workflow succeeds.
    peers_pc
        .upsert_peer_with_addr(
            node_mac.endpoint_id(),
            "mac",
            [PeerScope::Capabilities, PeerScope::RpcTool, PeerScope::RpcShell],
            Some(node_mac.endpoint_addr()),
        )
        .unwrap();

    attach_p2p_routing(&plugins_mac, node_mac.clone()).unwrap();
    attach_p2p_routing(&plugins_pc, node_pc.clone()).unwrap();

    let sandbox = JsSandbox::new(SandboxConfig::default());
    let out = sandbox
        .execute(
            r#"
            const devs = await callTool("devices.list");
            // Omit `device` -> runs locally on Mac.
            await callTool("write", { path: "local.txt", content: "written on mac" });
            // Pass `device: "pc"` -> transparently runs over Iroh QUIC on PC.
            await callTool("write", { path: "remote.txt", content: "hello pc", device: "pc" });
            await callTool("edit", { path: "remote.txt", oldText: "pc", newText: "PC_WORLD", device: "pc" });
            const remoteRead = await callTool("read", { path: "remote.txt", device: "pc" });
            const remoteBash = await callTool("bash", { command: "echo ran_on_pc", device: "pc", wait_ms: 3000 });
            return {
                current: devs.current.device_id,
                peer_count: devs.peers.length,
                remote_content: remoteRead.content,
                bash_out: remoteBash.output
            };
            "#,
            plugins_mac,
            None,
        )
        .await
        .expect("cross-device QuickJS workflow");

    let val: Value = serde_json::from_str(&out.value_json).unwrap();
    assert_eq!(val["current"], "mac");
    assert_eq!(val["peer_count"], 1);
    assert_eq!(val["remote_content"], "hello PC_WORLD");
    assert_eq!(val["bash_out"], "ran_on_pc");

    // Verify physical disk separation: local.txt only on Mac, remote.txt only on PC.
    assert_eq!(fs::read_to_string(ws_mac.join("local.txt")).unwrap(), "written on mac");
    assert!(!ws_mac.join("remote.txt").exists());
    assert_eq!(fs::read_to_string(ws_pc.join("remote.txt")).unwrap(), "hello PC_WORLD");
    assert!(!ws_pc.join("local.txt").exists());

    node_pc.shutdown().await;
    node_mac.shutdown().await;
}
