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

    let transfer = RpcRequest::SendFile { name: "test.txt".into(), data: "aGk=".into() };
    let denied = node_pc.call_peer(mac_addr.clone(), transfer.clone()).await.unwrap();
    assert!(matches!(denied, RpcResponse::Error { code, .. } if code == "forbidden"));
    assert!(store_mac.files().await.unwrap().is_empty());

    peers_mac.upsert_peer(&pc_id, "My PC", [PeerScope::FileReceive]).unwrap();
    for _ in 0..2 {
        let ack = node_pc.call_peer(mac_addr.clone(), transfer.clone()).await.unwrap();
        assert_eq!(ack, RpcResponse::Ack { ok: true });
    }
    let files = store_mac.files().await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].sender, pc_id);
    assert_eq!(store_mac.file_content(files[0].id).await.unwrap().unwrap(), b"hi");
    assert!(store_mac.delete_file(files[0].id).await.unwrap());
    assert!(store_mac.file_content(files[0].id).await.unwrap().is_none());
    peers_mac.upsert_peer(&pc_id, "My PC", [PeerScope::Capabilities]).unwrap();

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

#[tokio::test]
async fn p2p_remote_read_image_delivers_input_image_to_caller_runtime() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use animus_node::core::{
        ContextItem, FunctionCallOutputContent, InputContentPart, ModelOutputItem,
    };
    use animus_node::runtime::tools::fs::encode_image_data_url;
    use animus_node::runtime::{
        CharacterConfig, CharacterRuntime, LlmProvider, ModelRequest, RUN_JS_TOOL_NAME,
    };

    struct RemoteImageLlm {
        turn: AtomicUsize,
        expected_url: String,
    }

    impl LlmProvider for RemoteImageLlm {
        fn complete<'a>(
            &'a self,
            request: ModelRequest<'a>,
        ) -> BoxFuture<'a, Result<Vec<ModelOutputItem>, String>> {
            let step = self.turn.fetch_add(1, Ordering::SeqCst);
            let expected_url = self.expected_url.clone();
            let mut saw_expected_img = false;
            let mut leaked_raw = false;
            for item in request.input {
                if let ContextItem::FunctionCallOutput {
                    output: FunctionCallOutputContent::Parts(parts),
                    ..
                } = item
                {
                    for p in parts {
                        match p {
                            InputContentPart::InputText { text } => {
                                if text.contains("__animus_media")
                                    || text.contains("data:image/png;base64,")
                                {
                                    leaked_raw = true;
                                }
                            }
                            InputContentPart::InputImage { image_url } => {
                                if image_url == &expected_url {
                                    saw_expected_img = true;
                                }
                            }
                        }
                    }
                }
            }

            Box::pin(async move {
                if step == 0 {
                    Ok(vec![ModelOutputItem::ToolCall {
                        call_id: "call_p2p_img".into(),
                        tool_name: RUN_JS_TOOL_NAME.into(),
                        arguments_json: json!({
                            "code": r#"return await callTool("read", { path: "remote_plot.png", device: "node-a" });"#
                        })
                        .to_string(),
                    }])
                } else {
                    assert!(!leaked_raw, "sideband/base64 must not leak into InputText");
                    assert!(
                        saw_expected_img,
                        "caller runtime must receive exact PNG InputImage from remote peer"
                    );
                    Ok(vec![ModelOutputItem::Message {
                        text: "Inspected remote_plot.png from node-a.".into(),
                    }])
                }
            })
        }
    }

    let dir_a = TempDir::new("p2p-img-a");
    let dir_b = TempDir::new("p2p-img-b");
    let paths_a = DataPaths::from_root(&dir_a.path);
    let paths_b = DataPaths::from_root(&dir_b.path);
    let ws_a = dir_a.path.join("ws");
    let ws_b = dir_b.path.join("ws");
    fs::create_dir_all(&ws_a).unwrap();
    fs::create_dir_all(&ws_b).unwrap();

    let png_bytes = vec![
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0xca, 0xfe, 0xba, 0xbe,
    ];
    let expected_url = encode_image_data_url("image/png", &png_bytes);
    fs::write(ws_a.join("remote_plot.png"), &png_bytes).unwrap();

    let store_a = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_a).unwrap());
    let store_b = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_b).unwrap());

    let plugins_a = PluginRegistry::new();
    register_coding_tools(&plugins_a, ws_a.clone(), paths_a.blobs_dir.clone(), None).unwrap();
    let plugins_b = PluginRegistry::new();
    register_coding_tools(&plugins_b, ws_b.clone(), paths_b.blobs_dir.clone(), None).unwrap();

    let peers_a = PeerStore::load_or_empty(paths_a.root().join("peers.json")).unwrap();
    let peers_b = PeerStore::load_or_empty(paths_b.root().join("peers.json")).unwrap();

    let node_a = P2pNode::start(
        "node-a",
        &paths_a.device_key,
        peers_a.clone(),
        store_a,
        plugins_a.clone(),
        None,
        false,
    )
    .await
    .unwrap();
    let node_b = P2pNode::start(
        "node-b",
        &paths_b.device_key,
        peers_b.clone(),
        store_b.clone(),
        plugins_b.clone(),
        None,
        false,
    )
    .await
    .unwrap();

    peers_a
        .upsert_peer_with_addr(
            node_b.endpoint_id(),
            "node-b",
            [PeerScope::Capabilities, PeerScope::RpcTool],
            Some(node_b.endpoint_addr()),
        )
        .unwrap();
    peers_b
        .upsert_peer_with_addr(
            node_a.endpoint_id(),
            "node-a",
            [PeerScope::Capabilities, PeerScope::RpcTool],
            Some(node_a.endpoint_addr()),
        )
        .unwrap();

    attach_p2p_routing(&plugins_b, node_b.clone()).unwrap();

    let config = CharacterConfig::new("cloudra", "Cloudra", "Be concise.", "gpt-5");
    let sandbox = JsSandbox::new(SandboxConfig::default());
    let llm = Arc::new(RemoteImageLlm {
        turn: AtomicUsize::new(0),
        expected_url,
    });

    let mut runtime_b = CharacterRuntime::load(
        config.clone(),
        "node-b",
        store_b.clone(),
        llm.clone(),
        plugins_b.clone(),
        sandbox.clone(),
    )
    .await
    .unwrap();

    let outcome = runtime_b
        .handle_user_input("Check remote_plot.png on node-a")
        .await
        .expect("p2p image read turn");
    assert_eq!(
        outcome.final_message.as_deref(),
        Some("Inspected remote_plot.png from node-a.")
    );
    drop(runtime_b);

    // Persisted SQLite event stores only lightweight metadata (no inline_data_url).
    let stream = store_b
        .load_experience_stream("cloudra", outcome.experience_id)
        .await
        .unwrap();
    let persisted_att = stream
        .iter()
        .find_map(|env| match &env.payload {
            EventPayload::AgentStepCompleted { tool_results, .. } => {
                tool_results.first().and_then(|r| r.attachments.first())
            }
            _ => None,
        })
        .expect("persisted attachment metadata");
    assert_eq!(persisted_att.source_device_id.as_deref(), Some("node-a"));
    assert_eq!(persisted_att.inline_data_url, None);
    assert!(persisted_att.source_path.ends_with("remote_plot.png"));

    // Reloading Node B's runtime degrades remote image gracefully to [image_unavailable:].
    let reloaded_b = CharacterRuntime::load(
        config,
        "node-b",
        store_b,
        llm,
        plugins_b,
        sandbox,
    )
    .await
    .unwrap();
    let degraded = reloaded_b.context().items().iter().any(|item| {
        matches!(
            item,
            ContextItem::FunctionCallOutput {
                output: FunctionCallOutputContent::Parts(parts),
                ..
            } if parts.len() == 1
                && matches!(
                    &parts[0],
                    InputContentPart::InputText { text }
                        if text.contains("[image_unavailable:")
                            && text.contains("remote_plot.png")
                            && text.contains("node-a")
                )
        )
    });
    assert!(
        degraded,
        "reloading remote attachment on another device must degrade gracefully"
    );

    node_b.shutdown().await;
    node_a.shutdown().await;
}

#[tokio::test]
async fn p2p_client_rpc_lists_characters_updates_soul_and_enforces_pairing() {
    let dir_host = TempDir::new("p2p-client-host");
    let dir_phone = TempDir::new("p2p-client-phone");
    let paths_host = DataPaths::from_root(&dir_host.path);
    let paths_phone = DataPaths::from_root(&dir_phone.path);
    paths_host.ensure_dirs().unwrap();
    paths_phone.ensure_dirs().unwrap();

    let store_host = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_host).unwrap());
    let store_phone = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_phone).unwrap());
    let plugins_host = PluginRegistry::new();
    let plugins_phone = PluginRegistry::new();
    let peers_host = PeerStore::load_or_empty(paths_host.root().join("peers.json")).unwrap();
    let peers_phone = PeerStore::load_or_empty(paths_phone.root().join("peers.json")).unwrap();

    let node_host = P2pNode::start(
        "mac",
        &paths_host.device_key,
        peers_host.clone(),
        store_host.clone(),
        plugins_host.clone(),
        None,
        false,
    )
    .await
    .unwrap();
    let node_phone = P2pNode::start(
        "android",
        &paths_phone.device_key,
        peers_phone,
        store_phone,
        plugins_phone,
        None,
        false,
    )
    .await
    .unwrap();

    let cfg_host = animus_node::runtime::NodeConfig::default_for_root(dir_host.path.clone());
    let api_host = animus_node::network::ApiState::new(paths_host, store_host, plugins_host, cfg_host)
        .with_p2p(node_host.clone());
    api_host
        .save_character(&animus_node::runtime::CharacterConfig::new(
            "endra",
            "Endra",
            "You are Endra.",
            "deepseek-v4-pro",
        ))
        .unwrap();

    // Unpaired phone is rejected.
    let denied = node_phone
        .call_peer(
            node_host.endpoint_addr(),
            RpcRequest::ClientCall {
                action: "list_characters".into(),
                payload_json: "{}".into(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(denied, RpcResponse::Error { ref code, .. } if code == "unauthorized"));

    let claim = |token: Uuid| RpcRequest::ClientCall {
        action: "request_pairing".to_string(),
        payload_json: json!({"token": token}).to_string(),
    };
    let expired = peers_host.invite();
    let token = peers_host.invite();
    let wrong = node_phone.call_peer(node_host.endpoint_addr(), claim(expired)).await.unwrap();
    assert!(matches!(wrong, RpcResponse::Error { .. }));
    let pending = node_phone.call_peer(node_host.endpoint_addr(), claim(token)).await.unwrap();
    assert!(matches!(pending, RpcResponse::ClientJson { .. }));
    assert_eq!(peers_host.candidate(token), Some(Some(node_phone.endpoint_id())));
    assert!(peers_host.list_peers().is_empty());
    assert!(peers_host.finish_invite(token, Some("wrong-device")).is_err());
    peers_host.finish_invite(token, Some(&node_phone.endpoint_id())).unwrap();
    let record = peers_host.resolve(&node_phone.endpoint_id()).unwrap();
    assert_eq!(record.scopes.len(), 2);
    assert!(record.scopes.contains(&PeerScope::ClientChat));
    assert!(record.scopes.contains(&PeerScope::Capabilities));
    let replay = node_phone.call_peer(node_host.endpoint_addr(), claim(token)).await.unwrap();
    assert!(matches!(replay, RpcResponse::Error { .. }));
    assert!(peers_host.finish_invite(token, Some(&node_phone.endpoint_id())).is_err());

    // Pair phone with only `Capabilities`: node metadata is allowed, but chat & admin are forbidden.
    peers_host
        .upsert_peer(node_phone.endpoint_id(), "android-phone", [PeerScope::Capabilities])
        .unwrap();

    let node_info = node_phone
        .call_peer(
            node_host.endpoint_addr(),
            RpcRequest::ClientCall {
                action: "get_node_info".into(),
                payload_json: "{}".into(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(node_info, RpcResponse::ClientJson { .. }));

    for forbidden_action in ["list_characters", "get_active_stream", "get_memory", "put_memory"] {
        let resp = node_phone
            .call_peer(
                node_host.endpoint_addr(),
                RpcRequest::ClientCall {
                    action: forbidden_action.into(),
                    payload_json: json!({ "character_id": "endra" }).to_string(),
                },
            )
            .await
            .unwrap();
        assert!(
            matches!(resp, RpcResponse::Error { ref code, .. } if code == "forbidden"),
            "Capabilities-only peer must be forbidden from `{forbidden_action}`, got {resp:?}"
        );
    }

    // Grant `ClientChat`: listing characters & reading active stream work, but memory/admin stay forbidden.
    peers_host
        .upsert_peer(
            node_phone.endpoint_id(),
            "android-phone",
            [PeerScope::Capabilities, PeerScope::ClientChat],
        )
        .unwrap();

    let listed = node_phone
        .call_peer(
            node_host.endpoint_addr(),
            RpcRequest::ClientCall {
                action: "list_characters".into(),
                payload_json: "{}".into(),
            },
        )
        .await
        .unwrap();
    let RpcResponse::ClientJson { body_json } = listed else {
        panic!("expected ClientJson, got {listed:?}");
    };
    let parsed: Value = serde_json::from_str(&body_json).unwrap();
    assert_eq!(parsed["characters"][0]["character_id"], "endra");

    let active_stream = node_phone
        .call_peer(
            node_host.endpoint_addr(),
            RpcRequest::ClientCall {
                action: "get_active_stream".into(),
                payload_json: json!({ "character_id": "endra" }).to_string(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(active_stream, RpcResponse::ClientJson { .. }));

    for admin_action in ["get_memory", "put_memory", "delete_character", "trigger_dream"] {
        let resp = node_phone
            .call_peer(
                node_host.endpoint_addr(),
                RpcRequest::ClientCall {
                    action: admin_action.into(),
                    payload_json: json!({ "character_id": "endra" }).to_string(),
                },
            )
            .await
            .unwrap();
        assert!(
            matches!(resp, RpcResponse::Error { ref code, .. } if code == "forbidden"),
            "ClientChat-only peer must be forbidden from `{admin_action}`, got {resp:?}"
        );
    }

    // Grant `ClientAdmin`: memory read/write now succeeds end-to-end.
    peers_host
        .upsert_peer(
            node_phone.endpoint_id(),
            "android-phone",
            [
                PeerScope::Capabilities,
                PeerScope::ClientChat,
                PeerScope::ClientAdmin,
            ],
        )
        .unwrap();

    let inbox = RpcRequest::ClientCall { action: "list_inbox".into(), payload_json: "{}".into() };
    let denied = node_phone.call_peer(node_host.endpoint_addr(), inbox.clone()).await.unwrap();
    assert!(matches!(denied, RpcResponse::Error { code, .. } if code == "forbidden"));
    peers_host.upsert_peer(node_phone.endpoint_id(), "android-phone", [
        PeerScope::ClientAdmin, PeerScope::ClientInbox, PeerScope::ClientChat, PeerScope::Capabilities,
    ]).unwrap();
    let reply = node_phone.call_peer(node_host.endpoint_addr(), inbox).await.unwrap();
    assert!(matches!(reply, RpcResponse::ClientJson { body_json } if body_json.contains("messages")));

    let put_soul = node_phone
        .call_peer(
            node_host.endpoint_addr(),
            RpcRequest::ClientCall {
                action: "put_memory".into(),
                payload_json: json!({
                    "character_id": "endra",
                    "layer": "soul",
                    "content": "Mobile peer touched my soul."
                })
                .to_string(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(put_soul, RpcResponse::ClientJson { .. }));

    let mem = node_phone
        .call_peer(
            node_host.endpoint_addr(),
            RpcRequest::ClientCall {
                action: "get_memory".into(),
                payload_json: json!({ "character_id": "endra" }).to_string(),
            },
        )
        .await
        .unwrap();
    let RpcResponse::ClientJson { body_json } = mem else {
        panic!("expected ClientJson memory");
    };
    let mem_val: Value = serde_json::from_str(&body_json).unwrap();
    assert_eq!(mem_val["soul"]["content"], "Mobile peer touched my soul.");
    assert_eq!(mem_val["soul"]["revision"], 1);

    let list = RpcRequest::ClientCall {
        action: "list_approvals".into(), payload_json: "{}".into(),
    };
    let denied = node_phone.call_peer(node_host.endpoint_addr(), list.clone()).await.unwrap();
    assert!(matches!(denied, RpcResponse::Error { code, .. } if code == "forbidden"));

    peers_host.upsert_peer(node_phone.endpoint_id(), "phone", [PeerScope::ApproveOperations]).unwrap();
    api_host.config.write().unwrap().bash.review_all_mutations = true;
    let registry = api_host.plugins.clone();
    let waiting = tokio::spawn(async move {
        registry.approvals().unwrap().authorize(
            "write", &json!({"path":"sample.txt","content":"hello"}), Some("endra"), None,
        ).await.is_ok()
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while api_host.plugins.approvals().unwrap().pending().is_empty() {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    let RpcResponse::ClientJson { body_json } = node_phone.call_peer(node_host.endpoint_addr(), list).await.unwrap()
        else { panic!("expected approval list") };
    let data: Value = serde_json::from_str(&body_json).unwrap();
    let decide = RpcRequest::ClientCall {
        action: "decide_approval".into(),
        payload_json: json!({"id": data["requests"][0]["id"],"choice":"once"}).to_string(),
    };
    assert!(matches!(node_phone.call_peer(node_host.endpoint_addr(), decide.clone()).await.unwrap(),
        RpcResponse::ClientJson { .. }));
    assert!(waiting.await.unwrap());
    assert!(matches!(node_phone.call_peer(node_host.endpoint_addr(), decide).await.unwrap(),
        RpcResponse::Error { .. }));

    node_phone.shutdown().await;
    node_host.shutdown().await;
}

#[tokio::test]
async fn work_device_one_way_control_blocks_all_inbound_chat_access() {
    let dir_personal = TempDir::new("work-personal");
    let dir_work = TempDir::new("work-exec");
    let paths_personal = DataPaths::from_root(&dir_personal.path);
    let paths_work = DataPaths::from_root(&dir_work.path);
    paths_personal.ensure_dirs().unwrap();
    paths_work.ensure_dirs().unwrap();

    let store_personal = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_personal).unwrap());
    let store_work = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths_work).unwrap());
    let plugins_personal = PluginRegistry::new();
    let plugins_work = PluginRegistry::new();
    plugins_work
        .register_plugin("work-tools", None, vec![Arc::new(EchoTool)])
        .unwrap();

    let peers_personal = PeerStore::load_or_empty(dir_personal.path.join("peers.json")).unwrap();
    let peers_work = PeerStore::load_or_empty(dir_work.path.join("peers.json")).unwrap();

    let node_personal = P2pNode::start(
        "my-mac",
        &paths_personal.device_key,
        peers_personal.clone(),
        store_personal.clone(),
        plugins_personal.clone(),
        None,
        false,
    )
    .await
    .unwrap();
    let node_work = P2pNode::start(
        "work-pc",
        &paths_work.device_key,
        peers_work.clone(),
        store_work,
        plugins_work,
        None,
        false,
    )
    .await
    .unwrap();

    let cfg_personal =
        animus_node::runtime::NodeConfig::default_for_root(dir_personal.path.clone());
    let api_personal = animus_node::network::ApiState::new(
        paths_personal,
        store_personal,
        plugins_personal.clone(),
        cfg_personal,
    )
    .with_p2p(node_personal.clone());
    api_personal
        .save_character(&animus_node::runtime::CharacterConfig::new(
            "endra",
            "Endra",
            "Private persona.",
            "deepseek-v4-pro",
        ))
        .unwrap();
    animus_node::network::attach_p2p_routing(&plugins_personal, node_personal.clone()).unwrap();

    // Personal node pairs work-pc with EMPTY inbound scopes (addressing only).
    peers_personal
        .upsert_peer_with_addr(
            node_work.endpoint_id(),
            "work-pc",
            [],
            Some(node_work.endpoint_addr()),
        )
        .unwrap();

    // Work device grants personal node Capabilities + RpcTool.
    peers_work
        .upsert_peer(
            node_personal.endpoint_id(),
            "my-mac",
            [PeerScope::Capabilities, PeerScope::RpcTool],
        )
        .unwrap();

    // Personal node can invoke tools on work-pc one-way.
    let out = plugins_personal
        .invoke("remote.echo", json!({ "device": "work-pc", "text": "run job" }), None)
        .await
        .unwrap();
    assert_eq!(out["echoed"], "mac:run job");

    // Work device cannot access anything on personal node.
    for req in [
        RpcRequest::GetCapabilities,
        RpcRequest::ClientCall {
            action: "list_characters".into(),
            payload_json: "{}".into(),
        },
        RpcRequest::ClientCall {
            action: "get_active_stream".into(),
            payload_json: json!({ "character_id": "endra" }).to_string(),
        },
        RpcRequest::ClientCall {
            action: "get_memory".into(),
            payload_json: json!({ "character_id": "endra" }).to_string(),
        },
    ] {
        let resp = node_work
            .call_peer(node_personal.endpoint_addr(), req)
            .await
            .unwrap();
        assert!(
            matches!(resp, RpcResponse::Error { ref code, .. } if code == "forbidden"),
            "work device with empty scopes must be forbidden, got {resp:?}"
        );
    }

    node_work.shutdown().await;
    node_personal.shutdown().await;
}

#[tokio::test]
async fn partial_transfers_resume_after_restart_and_hide_bytes_until_verified() {
    use animus_node::storage::sqlite::FileChunk;
    use sha2::{Digest, Sha256};
    let dir = TempDir::new("chunks");
    let paths = DataPaths::from_root(&dir.path);
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let bytes = vec![73; 1048576 + 324];
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    let part = |offset: usize| FileChunk {
        sender: "out:phone".into(), name: "output.pdf".into(), digest: digest.clone(),
        size: bytes.len() as i64, offset: offset as i64, bytes: bytes[offset..(offset+1048576).min(bytes.len())].to_vec(),
    };
    assert_eq!(store.append_file(part(0)).await.unwrap(), 1048576);
    assert!(store.files().await.unwrap().is_empty());
    assert!(store.file_part(1,0,Some("phone".into())).await.unwrap().is_none());
    drop(store);
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    assert_eq!(store.append_file(part(0)).await.unwrap(), 1048576);
    assert_eq!(store.append_file(part(1048576)).await.unwrap(), bytes.len() as i64);
    let id = store.files().await.unwrap()[0].id;
    assert!(store.file_part(id,0,Some("other".into())).await.unwrap().is_none());
    assert_eq!(store.file_part(id,1048576,Some("phone".into())).await.unwrap().unwrap(), bytes[1048576..]);
    assert!(store.delete_file(id).await.unwrap());
    assert_eq!(store.append_file(part(0)).await.unwrap(), 1048576);
    let mut altered = part(1048576);
    altered.bytes[0] ^= 1;
    assert!(store.append_file(altered).await.is_err());
    assert!(store.files().await.unwrap().is_empty());
    assert_eq!(store.append_file(part(0)).await.unwrap(), 1048576);
}

#[tokio::test]
async fn artifact_publish_requires_an_allowed_recipient_and_a_workspace_path() {
    use animus_node::network::ApiState;
    use animus_node::runtime::{CharacterConfig, NodeConfig};
    let dir = TempDir::new("publish");
    let paths = DataPaths::from_root(dir.path.join("node"));
    let ws = dir.path.join("workspace");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("report.txt"), "delivered").unwrap();
    fs::write(dir.path.join("outside"), "private").unwrap();
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let state = ApiState::new(paths, store.clone(), PluginRegistry::new(), NodeConfig::default_for_root(ws));
    state.save_character(&CharacterConfig::new("a", "A", "Hi", "model")).unwrap();
    let _runtime = state.get_or_load_runtime("a").await.unwrap();
    let publish = |path: &str| state.plugins.invoke("artifact.publish",
        json!({"path": path, "recipient":"Phone"}), Some("a".into()));
    state.peers.upsert_peer("android", "Phone", [PeerScope::ClientChat]).unwrap();
    assert!(publish("report.txt").await.is_err());
    state.peers.upsert_peer("android", "Phone", [PeerScope::FileCollect]).unwrap();
    assert!(publish("../outside").await.is_err());
    publish("report.txt").await.unwrap();
    let files = store.files().await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(store.file_part(files[0].id, 0, Some("android".into())).await.unwrap().unwrap(), b"delivered");
}
