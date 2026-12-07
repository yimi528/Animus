use std::fs;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use jni::JNIEnv;
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::jstring;
use serde_json::{Value, json};
use tokio::io::AsyncBufReadExt;
use tokio::runtime::Runtime;
use tokio::sync::RwLock;

const ANIMUS_RPC_ALPN: &[u8] = b"animus/rpc/1";
const MAX_RPC_BYTES: usize = 8 * 1024 * 1024;

struct BridgeState {
    rt: Runtime,
    endpoint: RwLock<Option<Endpoint>>,
}

static BRIDGE: OnceLock<Arc<BridgeState>> = OnceLock::new();
#[cfg(target_os = "android")]
static ANDROID_APP_CTX: OnceLock<GlobalRef> = OnceLock::new();

#[cfg(target_os = "android")]
fn ensure_android_dns_context(env: &JNIEnv, app_context: &JObject) {
    if ANDROID_APP_CTX.get().is_some() {
        return;
    }
    if let (Ok(vm), Ok(global_ctx)) = (env.get_java_vm(), env.new_global_ref(app_context)) {
        if ANDROID_APP_CTX.set(global_ctx).is_ok() {
            if let Some(stored) = ANDROID_APP_CTX.get() {
                unsafe {
                    iroh::dns::install_android_jni_context(
                        vm.get_java_vm_pointer() as *mut std::ffi::c_void,
                        stored.as_raw() as *mut std::ffi::c_void,
                    );
                }
            }
        }
    }
}

fn bridge() -> Result<Arc<BridgeState>, String> {
    if let Some(b) = BRIDGE.get() {
        return Ok(Arc::clone(b));
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build tokio runtime: {e}"))?;
    let state = Arc::new(BridgeState {
        rt,
        endpoint: RwLock::new(None),
    });
    let _ = BRIDGE.set(Arc::clone(&state));
    Ok(BRIDGE.get().cloned().unwrap_or(state))
}

fn load_or_create_key(path: &Path) -> Result<SecretKey, String> {
    if path.is_file() {
        let raw = fs::read(path).map_err(|e| format!("read key: {e}"))?;
        if raw.len() == 32 {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&raw);
            return Ok(SecretKey::from_bytes(&arr));
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create key dir: {e}"))?;
    }
    let mut bytes = [0u8; 32];
    getrandom_fill(&mut bytes)?;
    let key = SecretKey::from_bytes(&bytes);
    fs::write(path, key.to_bytes()).map_err(|e| format!("write key: {e}"))?;
    Ok(key)
}

fn getrandom_fill(buf: &mut [u8]) -> Result<(), String> {
    use std::io::Read;
    let mut f = fs::File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom: {e}"))?;
    f.read_exact(buf)
        .map_err(|e| format!("read /dev/urandom: {e}"))
}

fn jstr_to_rust(env: &mut JNIEnv, s: JString) -> Result<String, String> {
    env.get_string(&s)
        .map(|js| js.into())
        .map_err(|e| format!("invalid JNI string: {e}"))
}

fn rust_to_jstr(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s)
        .map(|js| js.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

fn ok_json(data: Value) -> String {
    json!({ "ok": true, "data": data }).to_string()
}

fn err_json(msg: impl Into<String>) -> String {
    json!({ "ok": false, "error": msg.into() }).to_string()
}

fn parse_endpoint_addr(raw: &str, direct_addr: &str) -> Result<EndpointAddr, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("peer endpoint ID is empty".to_string());
    }
    let mut addr = if trimmed.starts_with('{') {
        if let Ok(full) = serde_json::from_str::<EndpointAddr>(trimmed) {
            full
        } else if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if let Some(ep_addr) = val.get("endpoint_addr")
                && let Ok(full) = serde_json::from_value::<EndpointAddr>(ep_addr.clone())
            {
                full
            } else if let Some(id_str) = val
                .get("endpoint_id")
                .or_else(|| val.get("peer_id"))
                .and_then(Value::as_str)
            {
                let id: EndpointId = id_str
                    .trim()
                    .parse()
                    .map_err(|e| format!("invalid endpoint_id in JSON: {e}"))?;
                EndpointAddr::from(id)
            } else {
                return Err("JSON missing endpoint_id / endpoint_addr".to_string());
            }
        } else {
            return Err("invalid JSON in peer endpoint field".to_string());
        }
    } else {
        let id: EndpointId = trimmed
            .parse()
            .map_err(|e| format!("invalid peer endpoint ID: {e}"))?;
        EndpointAddr::from(id)
    };

    for part in direct_addr.split([',', ';', ' ']) {
        let s = part.trim();
        if s.is_empty() {
            continue;
        }
        if let Ok(sock) = s.parse::<std::net::SocketAddr>() {
            addr = addr.with_ip_addr(sock);
        } else if let Ok(relay) = s.parse::<RelayUrl>() {
            addr = addr.with_relay_url(relay);
        }
    }

    Ok(addr)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_animus_android_IrohBridge_nativeStart(
    mut env: JNIEnv,
    _class: JClass,
    app_context: JObject,
    key_path: JString,
    relay_url: JString,
) -> jstring {
    #[cfg(target_os = "android")]
    ensure_android_dns_context(&env, &app_context);
    #[cfg(not(target_os = "android"))]
    let _ = app_context;

    let key_path = match jstr_to_rust(&mut env, key_path) {
        Ok(v) => v,
        Err(e) => return rust_to_jstr(&mut env, &err_json(e)),
    };
    let relay_url = jstr_to_rust(&mut env, relay_url).unwrap_or_default();

    let res = (|| -> Result<String, String> {
        let state = bridge()?;
        let state_async = Arc::clone(&state);
        state.rt.block_on(async move {
            {
                let guard = state_async.endpoint.read().await;
                if let Some(ep) = guard.as_ref() {
                    return Ok(ep.id().to_string());
                }
            }
            let secret = load_or_create_key(Path::new(&key_path))?;
            let builder = if !relay_url.trim().is_empty() {
                let parsed: RelayUrl = relay_url
                    .trim()
                    .parse()
                    .map_err(|e| format!("invalid relay_url: {e}"))?;
                Endpoint::builder(presets::N0).relay_mode(RelayMode::Custom(RelayMap::from(parsed)))
            } else {
                Endpoint::builder(presets::N0)
            };
            let ep = builder
                .secret_key(secret)
                .alpns(vec![ANIMUS_RPC_ALPN.to_vec()])
                .bind()
                .await
                .map_err(|e| format!("failed to bind Iroh endpoint: {e:#}"))?;
            let _ = tokio::time::timeout(Duration::from_secs(3), ep.online()).await;
            let id = ep.id().to_string();
            let mut guard = state_async.endpoint.write().await;
            *guard = Some(ep);
            Ok(id)
        })
    })();

    let out = match res {
        Ok(endpoint_id) => ok_json(json!({ "endpoint_id": endpoint_id })),
        Err(e) => err_json(e),
    };
    rust_to_jstr(&mut env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_animus_android_IrohBridge_nativeClientCall(
    mut env: JNIEnv,
    _class: JClass,
    peer_id: JString,
    direct_addr: JString,
    action: JString,
    payload_json: JString,
) -> jstring {
    let peer_id = match jstr_to_rust(&mut env, peer_id) {
        Ok(v) => v,
        Err(e) => return rust_to_jstr(&mut env, &err_json(e)),
    };
    let direct_addr = jstr_to_rust(&mut env, direct_addr).unwrap_or_default();
    let action = match jstr_to_rust(&mut env, action) {
        Ok(v) => v,
        Err(e) => return rust_to_jstr(&mut env, &err_json(e)),
    };
    let payload_json = jstr_to_rust(&mut env, payload_json).unwrap_or_else(|_| "{}".to_string());

    let res = (|| -> Result<Value, String> {
        let addr = parse_endpoint_addr(&peer_id, &direct_addr)?;
        let state = bridge()?;
        let state_async = Arc::clone(&state);
        state.rt.block_on(async move {
            let ep = state_async
                .endpoint
                .read()
                .await
                .clone()
                .ok_or_else(|| "Iroh node is not started yet".to_string())?;

            let req = json!({
                "type": "client_call",
                "action": action,
                "payload_json": payload_json,
            });
            let req_bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;

            tokio::time::timeout(Duration::from_secs(25), async {
                let conn = ep
                    .connect(addr, ANIMUS_RPC_ALPN)
                    .await
                    .map_err(|e| format!("connect peer failed: {e:#}"))?;
                let (mut send, mut recv) = conn
                    .open_bi()
                    .await
                    .map_err(|e| format!("open stream failed: {e}"))?;
                send.write_all(&req_bytes)
                    .await
                    .map_err(|e| format!("write request failed: {e}"))?;
                send.finish().map_err(|e| format!("finish failed: {e}"))?;

                let raw = recv
                    .read_to_end(MAX_RPC_BYTES)
                    .await
                    .map_err(|e| format!("read response failed: {e}"))?;
                conn.close(0u32.into(), b"done");

                let resp: Value = serde_json::from_slice(&raw)
                    .map_err(|e| format!("parse response JSON failed: {e}"))?;
                match resp.get("type").and_then(Value::as_str) {
                    Some("client_json") => {
                        let body = resp
                            .get("body_json")
                            .and_then(Value::as_str)
                            .unwrap_or("{}");
                        serde_json::from_str::<Value>(body)
                            .map_err(|e| format!("parse client_json body: {e}"))
                    }
                    Some("error") => {
                        let code = resp
                            .get("code")
                            .and_then(Value::as_str)
                            .unwrap_or("error");
                        let msg = resp
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown peer error");
                        Err(format!("{code}: {msg}"))
                    }
                    _ => Err(format!("unexpected RPC response: {resp}")),
                }
            })
            .await
            .map_err(|_| "P2P request timed out after 25s".to_string())?
        })
    })();

    let out = match res {
        Ok(data) => ok_json(data),
        Err(e) => err_json(e),
    };
    rust_to_jstr(&mut env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_animus_android_IrohBridge_nativeChatStream(
    mut env: JNIEnv,
    _class: JClass,
    peer_id: JString,
    direct_addr: JString,
    character_id: JString,
    content: JString,
    callback: JObject,
) -> jstring {
    let peer_id = match jstr_to_rust(&mut env, peer_id) {
        Ok(v) => v,
        Err(e) => return rust_to_jstr(&mut env, &err_json(e)),
    };
    let direct_addr = jstr_to_rust(&mut env, direct_addr).unwrap_or_default();
    let character_id = match jstr_to_rust(&mut env, character_id) {
        Ok(v) => v,
        Err(e) => return rust_to_jstr(&mut env, &err_json(e)),
    };
    let content = match jstr_to_rust(&mut env, content) {
        Ok(v) => v,
        Err(e) => return rust_to_jstr(&mut env, &err_json(e)),
    };

    let res = (|| -> Result<(), String> {
        let addr = parse_endpoint_addr(&peer_id, &direct_addr)?;
        let state = bridge()?;
        let ep = state
            .rt
            .block_on(async { state.endpoint.read().await.clone() })
            .ok_or_else(|| "Iroh node is not started yet".to_string())?;

        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(64);
        let req = json!({
            "type": "client_chat_stream",
            "character_id": character_id,
            "content": content,
        });
        let req_bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;

        let worker = state.rt.spawn(async move {
            let conn = tokio::time::timeout(
                Duration::from_secs(20),
                ep.connect(addr, ANIMUS_RPC_ALPN),
            )
            .await
            .map_err(|_| "connect peer timed out".to_string())?
            .map_err(|e| format!("connect peer failed: {e:#}"))?;

            let (mut send, recv) = conn
                .open_bi()
                .await
                .map_err(|e| format!("open stream failed: {e}"))?;
            send.write_all(&req_bytes)
                .await
                .map_err(|e| format!("write chat request failed: {e}"))?;
            send.finish().map_err(|e| format!("finish failed: {e}"))?;

            let mut reader = tokio::io::BufReader::new(recv);
            let mut line = String::new();
            loop {
                line.clear();
                let n = tokio::time::timeout(Duration::from_secs(120), reader.read_line(&mut line))
                    .await
                    .map_err(|_| "chat stream idle timeout".to_string())?
                    .map_err(|e| format!("read stream line failed: {e}"))?;
                if n == 0 {
                    break;
                }
                let trimmed = line.trim();
                if !trimmed.is_empty() && tx.send(trimmed.to_string()).await.is_err() {
                    break;
                }
            }
            conn.close(0u32.into(), b"done");
            Ok::<(), String>(())
        });

        while let Some(ev_line) = rx.blocking_recv() {
            if let Ok(jline) = env.new_string(&ev_line) {
                let _ = env.call_method(
                    &callback,
                    "onEvent",
                    "(Ljava/lang/String;)V",
                    &[JValue::Object(&jline)],
                );
            }
        }

        state
            .rt
            .block_on(async { worker.await.map_err(|e| format!("stream task panicked: {e}"))? })
    })();

    let out = match res {
        Ok(()) => ok_json(json!({ "done": true })),
        Err(e) => err_json(e),
    };
    rust_to_jstr(&mut env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_animus_android_IrohBridge_nativeShutdown(
    _env: JNIEnv,
    _class: JClass,
) {
    if let Some(state) = BRIDGE.get() {
        state.rt.block_on(async {
            if let Some(ep) = state.endpoint.write().await.take() {
                ep.close().await;
            }
        });
    }
}
