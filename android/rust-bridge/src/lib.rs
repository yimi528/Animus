use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use iroh::dns::{BoxIter, DnsError, DnsResolver, NameserverConfig, Resolver, TxtRecordData};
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
    cached_relays: RwLock<HashMap<EndpointId, RelayUrl>>,
}

static BRIDGE: OnceLock<Arc<BridgeState>> = OnceLock::new();
#[cfg(target_os = "android")]
static ANDROID_APP_CTX: OnceLock<GlobalRef> = OnceLock::new();

#[cfg(target_os = "android")]
mod android_tracing {
    use std::ffi::{CString, c_char, c_int};
    use std::fmt;
    use std::sync::Once;
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    struct MsgVisitor(String);
    impl Visit for MsgVisitor {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            if !self.0.is_empty() {
                self.0.push(' ');
            }
            if field.name() == "message" {
                let _ = fmt::write(&mut self.0, format_args!("{value:?}"));
            } else {
                let _ = fmt::write(&mut self.0, format_args!("{}={value:?}", field.name()));
            }
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            if !self.0.is_empty() {
                self.0.push(' ');
            }
            if field.name() == "message" {
                self.0.push_str(value);
            } else {
                let _ = fmt::write(&mut self.0, format_args!("{}={value}", field.name()));
            }
        }
    }

    struct AndroidLogSubscriber;
    impl Subscriber for AndroidLogSubscriber {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            let lvl = *metadata.level();
            lvl <= Level::WARN
        }
        fn new_span(&self, _span: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _span: &Id, _values: &Record<'_>) {}
        fn record_follows_from(&self, _span: &Id, _follows: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let meta = event.metadata();
            let prio: c_int = match *meta.level() {
                Level::ERROR => 6,
                Level::WARN => 5,
                Level::INFO => 4,
                Level::DEBUG => 3,
                Level::TRACE => 2,
            };
            let mut v = MsgVisitor(String::new());
            event.record(&mut v);
            let line = format!("[{}] {}", meta.target(), v.0);
            if let (Ok(tag), Ok(msg)) = (CString::new("IrohRust"), CString::new(line.replace('\0', " "))) {
                unsafe {
                    __android_log_write(prio, tag.as_ptr(), msg.as_ptr());
                }
            }
        }
        fn enter(&self, _span: &Id) {}
        fn exit(&self, _span: &Id) {}
    }

    static INIT: Once = Once::new();
    pub fn init() {
        INIT.call_once(|| {
            let _ = tracing::subscriber::set_global_default(AndroidLogSubscriber);
        });
    }
}

#[cfg(target_os = "android")]
fn ensure_android_dns_context(env: &JNIEnv, app_context: &JObject) {
    android_tracing::init();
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

#[derive(Debug)]
struct AndroidSystemResolver {
    txt_fallback: DnsResolver,
}

impl AndroidSystemResolver {
    fn new() -> Self {
        let txt_fallback = DnsResolver::builder()
            .add_nameserver_config(NameserverConfig::https(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))))
            .add_nameserver_config(NameserverConfig::https(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))))
            .add_nameserver_config(NameserverConfig::udp(IpAddr::V4(Ipv4Addr::new(223, 5, 5, 5))))
            .add_nameserver_config(NameserverConfig::udp(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))))
            .add_nameserver_config(NameserverConfig::udp(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))))
            .build();
        Self { txt_fallback }
    }
}

impl Resolver for AndroidSystemResolver {
    fn lookup_ipv4(
        &self,
        host: String,
    ) -> Pin<Box<dyn Future<Output = Result<BoxIter<Ipv4Addr>, DnsError>> + Send + 'static>> {
        let fallback = self.txt_fallback.clone();
        Box::pin(async move {
            let clean = host.trim_end_matches('.').to_string();
            if let Ok(addrs) = tokio::net::lookup_host((clean.as_str(), 0u16)).await {
                let v4s: Vec<Ipv4Addr> = addrs
                    .filter_map(|sa| match sa {
                        SocketAddr::V4(v4) => Some(*v4.ip()),
                        SocketAddr::V6(_) => None,
                    })
                    .collect();
                if !v4s.is_empty() {
                    return Ok(Box::new(v4s.into_iter()) as BoxIter<Ipv4Addr>);
                }
            }
            let iter = fallback.lookup_ipv4(host, Duration::from_secs(5)).await?;
            let v4s: Vec<Ipv4Addr> = iter
                .filter_map(|ip| match ip {
                    IpAddr::V4(v4) => Some(v4),
                    IpAddr::V6(_) => None,
                })
                .collect();
            Ok(Box::new(v4s.into_iter()) as BoxIter<Ipv4Addr>)
        })
    }

    fn lookup_ipv6(
        &self,
        host: String,
    ) -> Pin<Box<dyn Future<Output = Result<BoxIter<Ipv6Addr>, DnsError>> + Send + 'static>> {
        let fallback = self.txt_fallback.clone();
        Box::pin(async move {
            let clean = host.trim_end_matches('.').to_string();
            if let Ok(addrs) = tokio::net::lookup_host((clean.as_str(), 0u16)).await {
                let v6s: Vec<Ipv6Addr> = addrs
                    .filter_map(|sa| match sa {
                        SocketAddr::V6(v6) => Some(*v6.ip()),
                        SocketAddr::V4(_) => None,
                    })
                    .collect();
                return Ok(Box::new(v6s.into_iter()) as BoxIter<Ipv6Addr>);
            }
            let iter = fallback.lookup_ipv6(host, Duration::from_secs(5)).await?;
            let v6s: Vec<Ipv6Addr> = iter
                .filter_map(|ip| match ip {
                    IpAddr::V6(v6) => Some(v6),
                    IpAddr::V4(_) => None,
                })
                .collect();
            Ok(Box::new(v6s.into_iter()) as BoxIter<Ipv6Addr>)
        })
    }

    fn lookup_txt(
        &self,
        host: String,
    ) -> Pin<Box<dyn Future<Output = Result<BoxIter<TxtRecordData>, DnsError>> + Send + 'static>> {
        let fallback = self.txt_fallback.clone();
        Box::pin(async move {
            let iter = fallback.lookup_txt(host, Duration::from_secs(5)).await?;
            let rows: Vec<TxtRecordData> = iter.collect();
            Ok(Box::new(rows.into_iter()) as BoxIter<TxtRecordData>)
        })
    }

    fn clear_cache(&self) {
        self.txt_fallback.clear_cache();
    }

    fn reset(&self) -> Box<dyn Resolver> {
        Box::new(AndroidSystemResolver::new())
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
        cached_relays: RwLock::new(HashMap::new()),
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

    let res = (|| -> Result<(String, Value), String> {
        let state = bridge()?;
        let state_async = Arc::clone(&state);
        state.rt.block_on(async move {
            {
                let guard = state_async.endpoint.read().await;
                if let Some(ep) = guard.as_ref() {
                    let local_addr = serde_json::to_value(ep.addr()).unwrap_or(Value::Null);
                    return Ok((ep.id().to_string(), local_addr));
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
                .dns_resolver(DnsResolver::custom(AndroidSystemResolver::new()))
                .secret_key(secret)
                .alpns(vec![ANIMUS_RPC_ALPN.to_vec()])
                .bind()
                .await
                .map_err(|e| format!("failed to bind Iroh endpoint: {e:#}"))?;
            let _ = tokio::time::timeout(Duration::from_secs(5), ep.online()).await;
            let id = ep.id().to_string();
            let local_addr = serde_json::to_value(ep.addr()).unwrap_or(Value::Null);
            let mut guard = state_async.endpoint.write().await;
            *guard = Some(ep);
            Ok((id, local_addr))
        })
    })();

    let out = match res {
        Ok((endpoint_id, local_addr)) => ok_json(json!({
            "endpoint_id": endpoint_id,
            "endpoint_addr": local_addr,
        })),
        Err(e) => err_json(e),
    };
    rust_to_jstr(&mut env, &out)
}

const N0_PUBLIC_RELAYS: &[&str] = &[
    "https://usw1-1.relay.n0.iroh.link./",
    "https://use1-1.relay.n0.iroh.link./",
    "https://aps1-1.relay.n0.iroh.link./",
    "https://euc1-1.relay.n0.iroh.link./",
];

async fn connect_with_relay_fallback(
    state: &Arc<BridgeState>,
    ep: &Endpoint,
    addr: EndpointAddr,
) -> Result<iroh::endpoint::Connection, String> {
    let peer_id = addr.id;
    let cached_relay = state.cached_relays.read().await.get(&peer_id).cloned();

    // Fast path: if the caller gave an explicit IP or relay (or we have a cached
    // winning relay for this peer), try it first with a short timeout so LAN
    // (~17ms) and cached relays (~300ms) connect without extra relay dials.
    let mut primary = addr.clone();
    if primary.relay_urls().next().is_none()
        && let Some(ref r) = cached_relay
    {
        primary = primary.with_relay_url(r.clone());
    }
    let has_primary_hint =
        primary.ip_addrs().next().is_some() || primary.relay_urls().next().is_some();

    let mut last_err = String::new();
    if has_primary_hint {
        match tokio::time::timeout(
            Duration::from_secs(5),
            ep.connect(primary.clone(), ANIMUS_RPC_ALPN),
        )
        .await
        {
            Ok(Ok(conn)) => return Ok(conn),
            Ok(Err(e)) => last_err = format!("{e:#}"),
            Err(_) => last_err = "primary connect timed out".to_string(),
        }
    }

    // Fallback: race local home relay + all public n0 relays in parallel so
    // switching Wi-Fi / 5G / VPN or missing pkarr never blocks cross-network reachability.
    let mut candidates: Vec<RelayUrl> = Vec::new();
    let mut push_unique = |url: RelayUrl| {
        if !candidates.contains(&url) {
            candidates.push(url);
        }
    };
    for r in ep.addr().relay_urls() {
        push_unique(r.clone());
    }
    for raw in N0_PUBLIC_RELAYS {
        if let Ok(r) = raw.parse::<RelayUrl>() {
            push_unique(r);
        }
    }

    let mut set = tokio::task::JoinSet::new();
    for relay in candidates {
        let ep_c = ep.clone();
        let mut target = EndpointAddr::from(peer_id).with_relay_url(relay.clone());
        for ip in addr.ip_addrs() {
            target = target.with_ip_addr(*ip);
        }
        set.spawn(async move {
            let res = ep_c.connect(target, ANIMUS_RPC_ALPN).await;
            (relay, res)
        });
    }

    let race_deadline = tokio::time::Instant::now() + Duration::from_secs(18);
    while let Ok(Some(joined)) = tokio::time::timeout_at(race_deadline, set.join_next()).await {
        match joined {
            Ok((relay, Ok(conn))) => {
                set.abort_all();
                state.cached_relays.write().await.insert(peer_id, relay);
                return Ok(conn);
            }
            Ok((_, Err(e))) => {
                last_err = format!("{e:#}");
            }
            Err(_) => {}
        }
    }
    set.abort_all();

    let local_diag = serde_json::to_string(&ep.addr()).unwrap_or_default();
    let target_diag = serde_json::to_string(&addr).unwrap_or_default();
    if last_err.is_empty() {
        last_err = "all relay candidates timed out".to_string();
    }
    Err(format!(
        "connect peer failed: {last_err} | local={local_diag} | target={target_diag}"
    ))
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
                let conn = connect_with_relay_fallback(&state_async, &ep, addr).await?;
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
    request_id: JString,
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

    let request_id = match jstr_to_rust(&mut env, request_id) {
        Ok(id) => id,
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
        let mut req = json!({
            "type": "client_chat_stream",
            "character_id": character_id,
            "content": content,
        });
        if !request_id.is_empty() {
            // Older hosts reject the versioned type instead of silently ignoring the ID.
            req["type"] = json!("client_chat_stream_v2");
            req["request_id"] = json!(request_id);
        }
        let req_bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;

        let state_worker = Arc::clone(&state);
        let worker = state.rt.spawn(async move {
            let conn = connect_with_relay_fallback(&state_worker, &ep, addr).await?;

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
