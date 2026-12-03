# Animus Core：不可变事件模型与状态归约设计

本文定义 `node/src/core/` 第一阶段的纯函数核心设计，包括不可变事件信封、载荷枚举、构造不变式以及确定性状态归约（`fold`）。该模块零 I/O、零网络、零数据库依赖，严格遵守 [AGENTS.md](../../../AGENTS.md) 中的 Functional Core / Imperative Shell 边界。

---

## 1. 设计约束与五层记忆映射

记忆按衰减速度由慢到快分为五层，该顺序同时也是本地 Context 从前到后最利于命中 Prefix Cache 的排列顺序：

1. **第一层（`SelfIdentity`）**：Agent 自身的身份与行为准则，极少变更。
2. **第二层（`UserLongTerm`）**：用户的长期身份、背景与核心原则，慢速演进。
3. **第三层（`UserRecent`）**：用户的近期偏好与阶段性状态，随 Dreaming 滚动更新、淘汰或晋升至第二层。
4. **第四层（`Experience`）**：情景记忆，由轻量目录（Index）与详细过程（Stream）组成，原始记录持久保留。
5. **第五层（`Context`）**：单台设备本地的短期工作记忆，append-only，超长时通过 `CompactCheckpoint` 浓缩并按需重建。

核心边界约束：
- **事件本体生来不可变**：`cloud_seq`、本地同步状态等账本元数据剥离到 `storage/` 的外层包装结构中，不进入 `EventEnvelope`，从类型上杜绝同步协议元数据泄露到 `core/` 或模型 prompt。
- **不以 LLM `role` 区分消息来源**：事件层只记录真实语义来源（`InputOrigin`）。将不同来源映射为 API 的 `user` / `system` 角色属于后续渲染层职责，前端展示与 Dreaming 也各自按语义来源过滤。
- **单步模型输出与工具结果原子落盘**：一次无状态 Responses API 输出（含必选推理 `Reasoning`、工具调用 `ToolCall`、文本 `Message`）及其触发的全部 `ToolCallResult` 打包为单个 `AgentStepCompleted` 事件，避免进程崩溃或部分同步产生“有 `tool_call` 无配对 `tool_result`”的非法上下文。
- **杜绝无主消息**：当本地无活跃 Experience 时收到新输入，由本地先写入一条 `title: None` 的 `ExperienceCreated`，再挂载 `InputRecorded`，后续由 Agent 自行命名、完结或另开新经历。

---

## 2. 事件数据结构

### 2.1 外层信封（`EventEnvelope`）

```rust
pub struct EventEnvelope {
    pub event_id: Uuid,           // UUIDv7，全局唯一引用与去重
    pub character_id: String,     // 归属的独立角色 ID（五层记忆按角色严格隔离）
    pub occurred_at: i64,         // 发生时间戳（Unix ms）
    pub source_device_id: String, // 来源设备持久身份 ID
    pub payload: EventPayload,
}
```

### 2.2 辅助枚举与值对象

```rust
pub enum MemoryLayer {
    SelfIdentity,
    UserLongTerm,
    UserRecent,
}

pub enum MemoryUpdateSource {
    Manual,
    Dreaming,
    ConflictFix,
}

pub enum ExperienceStatus {
    Active,
    Completed,
}

pub enum InputOrigin {
    UserClient,        // 用户在客户端发出的消息
    SystemPrompt,      // 系统级指令或规则注入
    PostToolGuidance,  // 工具执行后的 Harness 引导或截断提示
    ExternalTrigger,   // 外部触发：定时 Heartbeat、提醒、Webhook 等
    SyncDirectoryHint, // 跨设备目录增量通知
    PeerRelay,         // 通过 Iroh 从其他设备异步回传的消息
    RuntimeNotice,     // 本机运行时状态告知（如任务中断、远端离线）
}

pub enum ModelOutputItem {
    Reasoning {
        item_id: Option<String>,
        summary: Vec<String>,
        encrypted_content: Option<String>,
    },
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments_json: String,
    },
    Message {
        text: String,
    },
}

pub enum CompactTrigger {
    ContextLimit,
    Manual,
}

pub struct CompactReference {
    pub kind: String,         // 如 "skill" / "file" / "experience"
    pub target: String,       // 引用名称、路径或 ID
    pub note: Option<String>, // 可选简短说明
}

pub struct ToolCallResult {
    pub call_id: String,
    pub output: String,
    pub is_error: bool,
}
```

### 2.3 事件载荷（`EventPayload`）

```rust
pub enum EventPayload {
    // 前三层 Memory 与冲突（各自独立 revision 与乐观锁）
    MemoryUpdated {
        layer: MemoryLayer,
        source: MemoryUpdateSource,
        content: String,
        base_revision: u64,
        digested_event_ids: Vec<Uuid>,
        resolves_conflict_id: Option<Uuid>,
    },
    ConflictRecorded {
        layer: MemoryLayer,
        rejected_event_id: Uuid,
        base_revision: u64,
        cloud_revision: u64,
        local_content: String,
    },

    // 第四层 Experience 目录（轻量，优先同步）
    ExperienceCreated {
        experience_id: Uuid,
        title: Option<String>,
    },
    ExperienceUpdated {
        experience_id: Uuid,
        title: Option<String>,
        status: Option<ExperienceStatus>,
    },

    // 第四层 Experience Stream（Agent 工作流主体，批量同步 / 按需拉取）
    InputRecorded {
        experience_id: Uuid,
        origin: InputOrigin,
        content: String,
    },
    AgentStepCompleted {
        experience_id: Uuid,
        model: String,
        outputs: Vec<ModelOutputItem>,
        tool_results: Vec<ToolCallResult>,
    },

    // 第五层短期工作记忆检查点（不删除原始 Stream）
    CompactCheckpoint {
        experience_id: Uuid,
        trigger: CompactTrigger,
        model: String,
        previous_checkpoint_id: Option<Uuid>,
        covered_event_ids: Vec<Uuid>,
        references: Vec<CompactReference>,
        summary: String,
    },
}
```

### 2.4 同步通道分类

`EventPayload` 提供纯函数 `sync_channel(&self) -> SyncChannel`，便于后续 `storage/` 按通道维护独立游标：
- `SyncChannel::Priority`：`MemoryUpdated`、`ConflictRecorded`、`ExperienceCreated`、`ExperienceUpdated`
- `SyncChannel::Stream`：`InputRecorded`、`AgentStepCompleted`、`CompactCheckpoint`

---

## 3. 构造不变式与校验

提供纯函数校验（及受检构造器）拦截非法事件：
- **`AgentStepCompleted` 配对不变式**：
  - `outputs` 中每个 `ModelOutputItem::ToolCall` 的 `call_id` 必须在当前步内唯一；
  - `tool_results` 中的 `call_id` 集合必须与 `outputs` 中的 `ToolCall` `call_id` 集合严格一一对应（不能缺结果，不能多出未知 `call_id`，不能重复）。
- 校验失败返回显式错误枚举 `CoreError`，拒绝构造或拒绝写入账本。

---

## 4. 纯函数状态归约（`fold`）

核心状态 `CoreState` 完全由已提交/本地事件按顺序归约得到，任何派生索引都可以随时重算：

- **`memories: BTreeMap<MemoryLayer, MemoryDoc>`**：每层独立记录 `content: String`、`revision: u64`（初始 `0`）、`digested_event_ids: BTreeSet<Uuid>`。
  - 遇到 `MemoryUpdated`：仅当 `base_revision == current.revision` 时应用更新，将 `revision` 推进到 `base_revision + 1`，更新 `content` 并合并 `digested_event_ids`；若携带 `resolves_conflict_id`，同步从 `open_conflicts` 移除该冲突。
  - 若 `base_revision != current.revision`（例如本地重放时遇到过时或未按序的写入），忽略该次覆盖以保持确定性（云端权威层已通过乐观锁拦截并记录 `ConflictRecorded`）。
- **`open_conflicts: BTreeMap<Uuid, OpenConflict>`**：键为 `ConflictRecorded` 事件自身的 `event_id`。
  - 遇到 `ConflictRecorded`：写入待解决冲突记录（含 `layer`、`rejected_event_id`、`base_revision`、`cloud_revision`、`local_content`）。
- **`experiences: BTreeMap<Uuid, ExperienceSummary>`**：第四层目录索引，记录 `experience_id`、`title`、`status`、`source_device_id`、`created_at`、`last_active_at`、`latest_checkpoint: Option<CheckpointSummary>`（其中 `CheckpointSummary` 保留最新 checkpoint 的 `event_id`、`previous_checkpoint_id`、`references` 与累计已覆盖的 `covered_event_ids`，以便重建 Context 时跳过已浓缩事件，并提示模型按需重读此前引用过的 skill、文件或经历）。
  - `ExperienceCreated` 创建目录条目并更新活跃经历；
  - `ExperienceUpdated` 按非 `None` 字段更新 `title` 或 `status`；
  - `InputRecorded`、`AgentStepCompleted`、`CompactCheckpoint` 更新对应经历的 `last_active_at`（`CompactCheckpoint` 同时更新 `latest_checkpoint`）。
- **幂等去重（`seen_event_ids: BTreeSet<Uuid>`）**：同一 `event_id` 重复投递时直接跳过，状态完全不变。
- **纯函数接口**：
  - `CoreState::apply(&self, event: &EventEnvelope) -> CoreState`（或 `apply_in_place` + `fold(events)` 组合，保证无副作用且重放结果严格一致）。
  - `CoreState::resolve_target_experience(&self) -> Option<Uuid>`：返回当前最近活跃的 `Active` Experience ID；返回 `None` 时，调用方应先构造 `ExperienceCreated { title: None }` 再写入 `InputRecorded`。

---

## 5. 测试范围

按 [AGENTS.md](../../../AGENTS.md) 2.2 只写防真实 bug 的测试，放在 `node/src/core/` 单元测试或集成测试中：
1. `AgentStepCompleted` 配对不变式：缺工具结果、多余工具结果、重复 `call_id` 均被拦截；合法推理+工具调用+配对结果和纯推理+文本均通过。
2. 三层 Memory 独立版本与冲突闭环：改第三层不影响第一、二层版本号；冲突记录进入 `open_conflicts`，携带 `resolves_conflict_id` 且版本匹配的新 `MemoryUpdated` 原子解决冲突并推进版本；跨层晋升（第三层移入第二层）各自独立推进。
3. 重复投递幂等性：同一 `EventEnvelope` 连续归约两次，状态与版本号不发生变化。
4. 重放一致性：将同一批事件拆成增量单步归约与从零全量 `fold`，最终 `CoreState` 完全相等。
5. Experience 目录生命周期与 `CompactCheckpoint` 更新：创建、改名、完结、活跃时间推进以及 `resolve_target_experience` 行为正确。
6. JSON 序列化往返：`EventEnvelope`（含所有 `EventPayload` 变体）序列化与反序列化无损且字段名稳定。

---

## 6. 留待下一阶段

- `storage/`：SQLite 事件表、pending/synced 包装结构（`cloud_seq` 存放于此）、本地索引缓存与启动重放。
- `runtime/`：无状态 OpenAI Responses API 客户端、Context 渲染层（将五层记忆与 `InputOrigin` 映射为保 Prefix Cache 的 `input` 列表）与单机对话循环。
