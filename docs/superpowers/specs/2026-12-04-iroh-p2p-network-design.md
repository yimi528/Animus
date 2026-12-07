# Animus Network：内嵌 Iroh P2P 多设备互通设计

本文定义 `node/src/network/p2p/` 的设计，遵循 [AGENTS.md](../../../AGENTS.md) 第 4 节约束：内嵌 `iroh` 随单二进制分发，不依赖 VPN 或第三方公共中继，严格区分“网络连通”与“权限授权”，只承担必要通信。

---

## 1. 持久身份与配对授权

- **持久身份（`device.key`）**：节点首次启动时生成 Ed25519 `iroh::SecretKey`，原子写入数据目录 `device.key`（类 Unix 下收紧文件权限为 `0600`）。对应的 `EndpointId` 即本机持久网络身份，不与设备名或 IP 绑定。
- **配对与细粒度权限（`peers.json`）**：
  - 已配对设备存储在数据目录 `peers.json`，记录 `peer_id`、`label`、`scopes`、`added_at`。
  - 七种最小权限域（`PeerScope`）：
    - `capabilities`：查询对端设备名、已加载工具/插件摘要与节点基础元信息（`GetCapabilities`、`get_node_info`）；
    - `client_chat`：作为轻量客户端列角色、拉取当前对话流与发送聊天消息（`ClientChatStream`、`accept_mobile_chat`、`get_active_stream`、`list_characters`）；
    - `client_admin`：作为轻量客户端读写 Memory、增删改角色、手动触发 compact / dream；
    - `experience_pull`：热拉取对端尚未同步至云端的近期经历（明确标为 `provisional: true`）；
    - `notify`：发送轻量跨设备通知（如目录更新提示）；
    - `rpc_tool`：调用对端 `PluginRegistry` 中注册的非高危工具（需显式授予）；
    - `rpc_shell`：高危叠加权限，与 `rpc_tool` 同时授予时允许远程调用 `bash`、`write`、`edit`、`task_kill`。
  - 所有入站 QUIC 连接经 Iroh 双向 Ed25519 TLS 认证拿到不可伪造的 `remote_id()`，必须先通过 `PeerStore::is_authorized(peer_id, required_scope)` 校验才允许执行。

---

## 2. 轻量 RPC 协议（ALPN: `animus/rpc/1`）

每条双向 QUIC 流承载一次简单的 `JSON Request + EOF -> JSON Response + EOF` 交互，不构建虚拟局域网或重型消息总线：

- `GetCapabilities` → `Capabilities { device_id, endpoint_id, characters, tools }`
- `PullExperienceTail { character_id, experience_id, after_event_id? }` → `ExperienceTail { character_id, experience_id, provisional: true, events }`
- `Notify { character_id, experience_id?, message }` → `Ack { ok: true }`
- `InvokeTool { tool_name, arguments_json }` → `ToolOutput { output_json }`
- 鉴权失败或执行错误统一返回 `Error { code, message }`（`unauthorized` / `forbidden` / `bad_request` / `internal`）。

---

## 3. 中继与离线容错

- `NodeConfig` 支持可选的自托管 Relay URL 配置；直连优先，NAT 穿透失败时走中继。
- Iroh 初始化或中继不可达绝不阻塞本地 SQLite 对话与单机运行。

---

## 4. 验收测试（`node/tests/p2p_iroh.rs`）

在真实本机网络上同时启动两个独立 `P2pNode` 实例，通过真实 Iroh QUIC 连接验证：
1. 未配对节点被拒绝（`unauthorized`），缺权限节点被拒绝（`forbidden`）。
2. 配对并授予 `experience_pull` 后，节点 B 经 QUIC 热拉取节点 A 本地尚未上云的 `pending` 经历，返回 `provisional: true` 与完整事件。
3. 授予 `rpc_tool` 后，节点 B 经 QUIC 远程调用节点 A 的热插拔工具并拿到正确结果。
