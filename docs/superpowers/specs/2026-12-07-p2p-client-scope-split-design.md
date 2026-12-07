# P2P 客户端权限细化设计（PeerScope 拆分）

## 1. 背景与目标

当前 Animus 的 P2P 入站鉴权存在权限语义错位：`PeerScope::Capabilities` 在设计文档与桌面端 UI 中定义为无害的只读元数据探针（“查看设备能力”），但 `RpcRequest::ClientCall` 和 `RpcRequest::ClientChatStream` 也直接复用了 `PeerScope::Capabilities`。这导致只要给对端开了 `capabilities`，对端就能冒充轻量客户端拉取聊天记录、发消息、读写 Memory 甚至增删改角色。同时，桌面端配对界面漏掉了后端已有的 `rpc_shell`，且新增设备默认勾选了多项权限。

本次改动聚焦于**最小化、彻底的权限域拆分**，让节点继续保持平权定位，仅靠 `peers.json` 的单向/细粒度授权即可干净区分“自有设备（能发消息、看记录、管理角色）”与“工作设备（仅被主节点单向遥控执行工具，不具备任何回访主节点聊天记录或状态的权限）”。

**Non-goals**：
- 不引入特殊的 `worker` / `executor-only` 节点模式或第二套二进制，保持 `AGENTS.md` 节点平权原则。
- 不将聊天权限拆成“只发不读”等在实际客户端交互中无法独立使用的碎片开关。

---

## 2. 方案对比与选型

- **方案 A（采用）：三层清晰边界（`capabilities` / `client_chat` / `client_admin`）**
  - `capabilities` 回归本意，仅放行设备/插件/节点基础元信息探测（`GetCapabilities`、`ClientCall("get_node_info")`）。
  - 新增 `client_chat`：放行轻量客户端日常聊天与对话流读取（`ClientChatStream`、`accept_mobile_chat`、`get_active_stream`、`list_characters`）。
  - 新增 `client_admin`：放行敏感状态与角色管理（`get_memory`、`put_memory`、`create_character`、`patch_character`、`delete_character`、`trigger_compact`、`trigger_dream`）。
  - 保留既有 `experience_pull`、`notify`、`rpc_tool`、`rpc_shell`，共 7 个边界清晰、无冗余的 `PeerScope`。
- **方案 B（放弃）：按 CRUD 拆出十余个读写子权限（如 `chat_send` / `chat_read` / `memory_read` / `memory_write`）**
  - 单独授予 `chat_send` 而不给 `chat_read` 时，客户端甚至无法渲染当前对话流；配对勾选成本大幅上升，违背避免过度工程原则。

---

## 3. 核心设计

### 3.1 `PeerScope` 与 RPC 映射（Rust 后端）

在 `node/src/network/p2p/peers.rs` 的 `PeerScope` 枚举中新增 `ClientChat`（`client_chat`）和 `ClientAdmin`（`client_admin`）。

在 `node/src/network/p2p/protocol.rs` 中，`RpcRequest::required_scope(&self)` 改为：
- `GetCapabilities` → `PeerScope::Capabilities`
- `ClientChatStream { .. }` → `PeerScope::ClientChat`
- `ClientCall { action, .. }` → 按 `action` 精确分发：
  - `"get_node_info"` → `PeerScope::Capabilities`
  - `"list_characters" | "get_active_stream" | "accept_mobile_chat"` → `PeerScope::ClientChat`
  - `"get_memory" | "put_memory" | "create_character" | "patch_character" | "delete_character" | "trigger_compact" | "trigger_dream"` → `PeerScope::ClientAdmin`
  - 其余未知 `action` → 兜底要求 `PeerScope::ClientAdmin`（防止未来新增高危 action 忘记补映射时默认降权到低权限）。
- `PullExperienceTail { .. }` → `PeerScope::ExperiencePull`
- `Notify { .. }` → `PeerScope::Notify`
- `InvokeTool { .. }` → `PeerScope::RpcTool`（其中 `bash` / `write` / `edit` / `task_kill` 继续叠加校验 `PeerScope::RpcShell`）。

在 `node/src/network/p2p/node.rs` 的流式 `ClientChatStream` 入口中，将校验从 `PeerScope::Capabilities` 改为 `PeerScope::ClientChat`，并在错误信息中明确区分未配对（`unauthorized`）与缺少 `client_chat` 权限（`forbidden`）。

### 3.2 类型定义与桌面端配对 UI

- `client/src/types.ts`：`PeerScope` 联合类型同步补齐 `"client_chat" | "client_admin"`。
- `desktop/src/components/ActivitySpaceModal.tsx`：
  - `ALL_SCOPES` 完整列出全部 7 个权限域（含此前遗漏的 `rpc_shell` 与新增的 `client_chat`、`client_admin`）。
  - 新增配对设备时默认 `selectedScopes` 改为 `[]`（最小权限），避免手滑给非信任设备放权。
  - 提供三个一键预设按钮填充勾选框（用户仍可手动增减）：
    - **工作设备（仅我控它）**：`[]`（主节点留空入站权限，仅登记寻址信息，单向远程调用对方）
    - **手机轻量端**：`["capabilities", "client_chat", "client_admin"]`
    - **我的完整设备**：全部 7 项
- `desktop/src/i18n.ts`：补齐中/英/日三语下的 `client_chat`、`client_admin`、`rpc_shell` 与预设按钮文案。

### 3.3 验收标准与测试覆盖

更新 `node/tests/p2p_iroh.rs` 与 `node/tests/api_and_streaming.rs`，覆盖以下真实边界：
1. 仅持有 `Capabilities` 的节点只能调用 `GetCapabilities` 与 `get_node_info`，调用 `list_characters`、`get_active_stream`、`accept_mobile_chat`、`ClientChatStream`、`get_memory` 均返回 `forbidden`。
2. 持有 `ClientChat` 但无 `ClientAdmin` 的节点可正常发起聊天与拉取对话流，但调用 `get_memory`、`put_memory`、`delete_character`、`trigger_dream` 等管理动作均返回 `forbidden`。
3. 工作设备在主节点 `peers.json` 中 `scopes` 为空 `[]` 时，主节点可正常单向远程调用工作设备的工具，而工作设备反向调用主节点任意 RPC 均被拒绝。

### 3.4 留给实现阶段的细节

- `docs/superpowers/specs/2026-12-04-iroh-p2p-network-design.md` 同步补充新 scope 说明。
- 注意兼容提醒：已配对的手机/轻量客户端需要在主节点 `peers.json` 中补充 `client_chat`（及按需 `client_admin`）才能继续远程聊天。
