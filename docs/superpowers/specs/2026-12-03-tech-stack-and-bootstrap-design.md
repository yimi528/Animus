# Animus 技术栈与项目初始化设计

本文记录 Animus 已确定的技术栈选型、进程边界以及第一阶段项目初始化范围。所有选择均服从 [AGENTS.md](../../../AGENTS.md) 中的架构约束，保持实现简单、直接，不为未来需求提前搭框架。

---

## 1. 核心决策与路线权衡

### 1.1 节点语言：全 Rust 单一二进制
- **备选方案 A（已选）：全 Rust 节点**。Network、Storage、Core、Runtime 全部运行在同一个 Rust 进程（`animus-node`）中，通过函数直接调用。
  - 优点：与内嵌 Iroh（原生 Rust 生态）和本地 SQLite 零胶水层集成；单二进制跨 VPS（Linux）、Mac、PC 部署，常驻内存低；Rust 的 `enum` 与模式匹配天然契合不可变事件流、`fold` 状态归约及 Functional Core / Imperative Shell。
  - 代价：编写模型调用与业务迭代时需适应 Rust 编译与类型系统（适合在代码 Agent 协作下边写边学）。
- **备选方案 B（未选）：Python / TypeScript 写核心 + Rust 包装 Iroh 侧车或 FFI**。
  - 未选原因：引入双语言构建、跨进程通信或原生绑定维护成本，偏离“内嵌 Iroh、少拆进程、单包分发”的约束。

### 1.2 模型接口：自写轻量 Responses API 客户端
- **备选方案 A（已选）：基于 `reqwest` + `eventsource-stream` 自写薄客户端，主打 OpenAI Responses API**。
  - 强制采用**无状态模式（`store: false`）**，不使用 `previous_response_id` 将上下文状态寄存在供应商服务端。本地 Context 自行维护 append-only `input` 列表，并配合 `prompt_cache_key` 命中 Prefix Cache，保证身份与记忆完全归本地所有。
  - 优点：不受社区维护 SDK 更新滞后或严格反序列化报错的掣肘，完全掌控请求 JSON 的字段顺序与稳定序列化，便于后续扩展其他原生协议。
- **备选方案 B（未选）：依赖社区 `async-openai` 等第三方 SDK**。
  - 未选原因：OpenAI 官方未提供 Rust SDK，Responses API 及缓存相关字段迭代较快，社区库容易在非标准或新增字段上卡壳。

### 1.3 桌面形态与进程边界：Electron 套壳 + 本地 `animus-node` 进程
- **选择**：桌面端采用 **Electron**，与 Rust 节点彻底解耦。
- `animus-node` 对本机（`127.0.0.1`）暴露轻量的本地 HTTP 与 WebSocket 接口：
  - **VPS** 上直接无界面常驻运行 `animus-node`。
  - **Mac / PC** 上由 Electron 启动或连接本机 `animus-node`，Electron 仅负责界面渲染与交互，不直接接触 SQLite、同步协议或 Iroh。
  - 开发期无需启动 Electron 即可通过 CLI 或测试脚本直接调试节点；后续若扩展手机端或 Web 端，可直接复用该本地/节点协议。

---

## 2. 确定的技术栈

| 层级 | 技术选型 | 核心依赖与说明 |
| --- | --- | --- |
| **完整节点（`node/`）** | Rust（本机 `rustc 1.98`） | `tokio`（异步运行时）、`rusqlite`（本地 SQLite）、`iroh`（内嵌 P2P 与自托管 Relay）、`axum`（本机 HTTP/WS 接口）、`reqwest` + `eventsource-stream`（无状态 Responses API 与云端请求）、`serde` / `serde_json`（稳定序列化）、`uuid`（UUIDv7） |
| **云端账本与租约（`cloud/`）** | TypeScript + Cloudflare Workers | `wrangler`（开发与部署）、Cloudflare D1（权威事件账本与租约）、Cloudflare R2（备份存储）；包管理使用 `pnpm` |
| **桌面客户端（`desktop/`，后续）** | Electron | 纯前端界面壳，通过本机 HTTP/WS 连接 `animus-node` |

---

## 3. 第一阶段（Bootstrap）范围与目录结构

第一阶段只搭建最小可运行骨架，不提前引入 Rust Cargo Workspace 多子包，也不提前初始化 Electron 工程（等 `animus-node` 的本地事件账本、Responses API 对话循环与云端同步跑通后再建 `desktop/`）。

拟定仓库结构：

```text
Animus/
├── AGENTS.md
├── .gitignore
├── docs/
│   └── superpowers/
│       └── specs/
│           └── 2026-12-03-tech-stack-and-bootstrap-design.md
├── node/                     # 单一 Rust crate（animus-node）
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs           # 入口与配置加载
│       ├── core/             # 纯函数状态归约、事件与上下文模型（无副作用）
│       ├── storage/          # 本地 SQLite 与同步协议客户端
│       ├── network/          # Iroh P2P 与本地 HTTP/WS 服务
│       └── runtime/          # Responses API 客户端、工具执行与后台循环
└── cloud/                    # Cloudflare Worker（薄同步与备份接口）
    ├── package.json
    ├── tsconfig.json
    ├── wrangler.toml
    └── src/
        └── index.ts
```

初始化完成的验收标准：
1. 仓库完成 `git init`，配好涵盖 Rust（`target/`）、Node（`node_modules/`、`.wrangler/`）、本地 SQLite 数据库文件与环境变量的 `.gitignore`。
2. `node/` 可通过 `cargo check` 与 `cargo test`，且启动后能响应本机 `/health` 接口。
3. `cloud/` 可通过 TypeScript 类型检查，配置好 D1/R2 绑定占位与 `/health` 路由。
4. 同步更新 `AGENTS.md` 第 8 节，移除已确定的语言、模型协议与桌面形态条目，避免文档互相矛盾。

---

## 4. 留待后续阶段决定的事项

以下内容不在初始化阶段预先实现，待进入具体模块开发时再定：
- 事件账本的完整事件类型枚举与 D1/SQLite 表结构。
- Iroh 配对流程、RPC 协议编码与权限校验细则。
- `animus-node` 给 Electron 暴露的完整 HTTP/WS API 契约。
- Compact 阈值、Dreaming 调度策略与 Electron 前端框架选择。
