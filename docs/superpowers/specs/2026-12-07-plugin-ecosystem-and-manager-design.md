# Animus 统一插件生态与分布式插件管理设计

本文定义 Animus 能力插件的分布模型、Agent 按需发现协议与桌面端管理模块设计，严格遵循 [AGENTS.md](../../../AGENTS.md) 的**节点平权（无本地特权）**、**O(1) 稳定 Prefix Cache** 与 **按需查阅（类似 `experience.open`）** 原则。

---

## 1. 核心架构：云端全局目录 + 节点插件按需发现

Animus 面对的是可扩展的个人设备集群（VPS、Mac、PC、工作站等），节点数量会持续增长。如果把每台设备的插件都塞进 Agent 的系统前缀，上下文会被集群规模撑爆，且节点上下线会反复破坏 Prefix Cache。

因此，插件在架构上严格分为两层，**彻底消除“当前本地设备特权”的概念**：

1. **全局共享层（Cloud / Global Plugins）——进入 Agent 上下文目录**
   - 由云端权威账本统一托管声明（以及跨平台便携代码包，如纯 JS 自迭代插件、跨平台 MCP 声明），随同步机制分发到所有节点。
   - 无论 Agent 在哪台节点上运行，其上下文前缀中可见的只有**内置核心能力 + 云端全局插件的轻量目录**，体量与集群节点数无关（`O(1)`），前缀绝对稳定。
2. **节点专属层（Node-Scoped Plugins）——不进上下文前缀，由 Agent 自主发现**
   - 散落在具体节点上的平台/硬件专属插件（如 macOS GUI 操控、工作站上的计算脚本、某台机器独有的本地工具），**一律不注入任何节点的 Prompt 前缀**（包括插件所在节点自身）。
   - Agent 需要调用某类特定设备能力时，通过统一的发现工具按需查询：
     - `devices.list()`：查看集群节点、标签与在线状态；
     - `plugins.discover({ device?, query? })`：查询指定节点（或按关键词搜索集群缓存快照）上挂载的专属插件及其函数摘要，再配合 `get-tool-docs` 按需读取参数签名，并通过 `callTool(name, { ..., device })` 经 Iroh P2P 透明调用。

```text
Agent Prompt Prefix (O(1), 全集群一致，不随节点数膨胀)
  └── 内置核心能力 (core.coding / core.p2p / core.memory)
  └── 云端全局插件轻量目录 (scope: "global", 纯 JS / 跨平台能力)

集群各节点专属插件 (scope: "node", 不进前缀，零本地特权)
  ├── Mac 节点插件 ──┐
  ├── PC/工作站插件 ─┼──▶ 节点变动时发布轻量快照；Agent 通过 `plugins.discover` 自主发现并经 Iroh 调用
  └── VPS 节点插件 ──┘
```

---

## 2. 统一目录包与 Registry 兼容 `manifest.json`

与桌面端 `ui-plugins/<id>/manifest.json` 同源，插件以标准目录包组织：

```text
<animus_data_dir>/
├── plugins.json                 # 本节点启停状态、character_scope、本地私有 settings/env
└── plugins/
    └── <plugin-id>/
        ├── manifest.json        # 标准元信息 + 作用域 + 驱动类型 + 能力清单
        └── index.js / tool.py   # 插件实现
```

### 2.1 `manifest.json`（兼容未来远程 Registry 索引）

```json
{
  "schema_version": 1,
  "id": "chem.smiles",
  "name": "SMILES Toolkit",
  "version": "0.1.0",
  "description": "Compute basic molecular properties and format SMILES.",
  "author": "cloudrayyy",
  "license": "MIT",
  "repository": "https://github.com/...",
  "scope": "global",
  "kind": "js",
  "entry": "index.js",
  "capabilities": [
    {
      "name": "chem.parse_smiles",
      "signature": "{ smiles: string } -> { formula: string, atoms: number }",
      "description": "Parse a SMILES string and return basic counts."
    }
  ]
}
```

- `scope`：
  - `"global"`：云端全局插件。声明（`id`, `version`, `kind`, `sha256`, `source_device_id`, `capabilities`）写入云端账本并进入 Agent 全局目录；代码包通过 Iroh P2P 从来源节点直拉（离线回退 Cloudflare R2），校验 `sha256` 后热加载进 `PluginRegistry`。
  - `"node"`：节点专属插件。仅驻留在对应节点，不进入 Agent 前缀，节点在插件变动时异步发布轻量设备能力快照供集群检索与 Agent 自主发现。
- **防横向移动与密钥隔离**：纯 `js` 插件运行在受限 QuickJS 沙箱中，随 `"global"` 同步到新节点后可自动热启用；带宿主进程执行能力的 `command` 插件同步到新节点默认 `enabled: false` 需显式启用；插件私有 `env`/密钥仅留本节点，不随插件包明文广播。
- 安全校验：`id` 仅允许 `[a-z0-9._-]+`，禁止包含符号链接的插件目录。

### 2.2 三种外部驱动，统一收敛为 QuickJS 可调函数

1. **`kind: "js"`（纯 JS 函数插件，首期核心，直接服务自迭代）**：在受控 QuickJS 沙箱执行导出函数，可组合调用 `await callTool(...)`，Agent 写完文件热重载即长出新能力。
2. **`kind: "command"`（本地脚本/CLI 插件，首期核心）**：JSON stdin/stdout 协议，强制套用已有的 `SecurityGuardrails`（环境变量清洗 + OS 级红线沙箱）。
3. **`kind: "mcp"`（MCP 适配器，后续扩展）**：桥接 stdio / HTTP MCP Server，`tools/list` 动态注册进 `PluginRegistry`，卸载时按 Cordis 生命周期回收。

---

## 3. 后端 `PluginManager`、发现工具与 HTTP API

### 3.1 `PluginManager`（`node/src/runtime/plugin_manager.rs`）

- 负责扫描 `<animus_data_dir>/plugins/`、持久化 `plugins.json`、热插拔 `PluginRegistry`（Cordis 清理与挂载），并明确区分：
  - `describe_for_context` **只输出内置核心 + `scope: "global"` 插件目录**，绝不把 `scope: "node"` 插件塞进前缀；
  - `scope: "node"` 插件照常注册在当前节点的 `PluginRegistry` 中供 `callTool` 执行，但只通过 `plugins.discover` 暴露给 Agent。
- 节点插件变动时更新一份轻量 `NodePluginSnapshot`（`device_id`, `updated_at`, `plugins`），供本地缓存、云端异步同步与 Iroh 增量刷新使用（彻底避免打开界面或发现时对 N 个节点做阻塞扇出，离线节点也可见上次快照）。

### 3.2 Agent 自主发现工具

- `plugins.discover({ device?: string, query?: string })`：
  - 指定 `device` 时，优先查实时在线节点（经 Iroh）或最新缓存快照，返回该节点上的专属插件与能力摘要；
  - 指定 `query` 时，跨集群快照按关键词检索匹配的插件及所在 `device_id`，让 Agent 自己决定去哪台节点调用。
- 拿到工具名后，Agent 通过既有的 `get-tool-docs` 查精确参数签名，再用 `callTool(name, { ..., device })` 调用。

### 3.3 HTTP API（`node/src/network/routes_plugins.rs`）

- `GET /api/v1/plugins`：返回两个顶层维度：
  - `global`：云端全局插件列表（及其在集群各节点的同步状态摘要）；
  - `nodes`：集群所有节点（本机与已配对节点完全平权，按设备选择器/搜索组织，含在线状态、快照时间与该节点的专属插件列表）。
- `POST /api/v1/plugins/reload` / `PATCH /api/v1/plugins/{id}` / `POST /api/v1/plugins/import` / `DELETE /api/v1/plugins/{id}`：完成热重载、启停持久化、目录导入与卸载（内置核心插件不可删除）。

---

## 4. 前端插件管理模块（`desktop/` & `client/`）

统一弹窗 `PluginManagerModal`（所有桌面 Shell 共享入口），分为三块清晰视图：
1. **云端全局插件（Global）**：展示进入 Agent 全局目录的插件、暴露的 JS 函数签名、启停开关、热重载、导入与集群同步覆盖状态（如 `4/5 节点已同步`）。
2. **集群节点插件（Nodes）**：左侧/顶部为可搜索的节点选择器（按设备分开，本机与远端平权显示，不垂直平铺 N 台机器），选中任意节点查看该节点的专属插件、在线状态与暴露能力（离线节点展示上次快照）。
3. **界面插件（UI Shells & Widgets）**：收拢桌面端 Shell 与 Slot 小组件的切换、导入与删除。

---

## 5. 分阶段实施路线

- **Phase 1（后端插件底座 + `O(1)` 前缀隔离 + `plugins.discover`）**：实现 `PluginManager`、`plugins.json`、`kind: "js"` 与 `kind: "command"` 驱动、`describe_for_context` 只放全局目录、`plugins.discover` 自主发现（含 Iroh 跨节点发现与调用）以及 `/api/v1/plugins*` API 与集成测试。
- **Phase 2（前端插件管理模块）**：补齐 `@animus/client` 插件接口，落地 `PluginManagerModal`（全局 / 节点选择器 / 界面插件）并接入桌面端。
- **Phase 3（云端全局插件同步分发 + MCP 适配器 + 远程 Registry 索引）**：打通 `scope: "global"` 插件经云端账本 + Iroh/R2 哈希拉包分发、节点快照上云异步同步、`kind: "mcp"` 桥接与远程 `registry.json`。
