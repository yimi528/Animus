# Animus 多模态 `read`（首期：图片）设计

本文定义 Animus `read` 工具与核心上下文的多模态图片支持，遵循 [AGENTS.md](../../../AGENTS.md) 节点平权、避免过度工程与“大文件存引用不塞事件流”的原则。

---

## 1. 目标与范围

- **本次实现**：让 Agent 通过 `read` 读取图片（PNG / JPEG / GIF / WebP），无论目标在本机还是通过 `device` 参数走 Iroh P2P 读取已配对远端设备，模型都能在 Responses API 的 `function_call_output` 中直接看到图片。
- **扩展预留**：底层采用通用的 `MediaAttachment` 与 `InputContentPart` 结构，后续扩展 PDF、音频或客户端聊天发图时无需重写核心模型，但不提前实现未使用的分支。
- **暂不做**：桌面端聊天框上传/粘贴图片 UI、图片缩放转码依赖（不引入 `image` 等重型 crate）、云端 R2 图床上传。

---

## 2. 方案对比与取舍

- **方案 A（采用）：宿主侧信道收集 + 事件轻量引用**
  - `ReadTool` 读取图片并附带内部侧信道载荷，本地与 P2P 远端复用同一条 `InvokeTool` 链路；`JsSandbox` 在进入 QuickJS 前剥离载荷，避免撑爆 32 MiB 沙箱堆；事件账本（SQLite / D1）只存路径、来源设备与 MIME 等轻量引用；发送给模型时按需渲染为 `data:<mime>;base64,...` 的 `input_image`。
  - 优点：零重型依赖、原图无损、D1 事件账本保持极小、本地与 P2P 完全平权。
  - 取舍：重启或跨设备重放旧经历时，若原文件被删除或位于远端设备，降级为文本占位提示，由 Agent 按需再次 `read`。
- **方案 B（放弃）：压缩转码后将 base64 内联写入事件账本**
  - 需引入重型图像编解码依赖、压缩会破坏截图/图表文字清晰度，且会迅速撑爆 D1 事件流与同步带宽，违背 `AGENTS.md` §6.2 原则。

---

## 3. 详细设计

### 3.1 `ReadTool` 图片识别与上限（`node/src/runtime/tools/fs.rs`）

- 依赖：在 `node/Cargo.toml` 新增轻量 `base64` crate。
- 在 `ReadTool::invoke` 解析完沙箱内路径后，先读文件头部字节按魔数识别图片类型（优先于扩展名）：
  - PNG (`\x89PNG\r\n\x1a\n`) → `image/png`
  - JPEG (`\xff\xd8\xff`) → `image/jpeg`
  - GIF (`GIF87a` / `GIF89a`) → `image/gif`
  - WebP (`RIFF....WEBP`) → `image/webp`
- 体积限制：单张图片上限默认 `10 MiB`（超限返回明确错误，不静默截断）。
- 命中图片时不再调用 `fs::read_to_string`，而是返回：
  ```json
  {
    "path": "/abs/path/to/img.png",
    "kind": "image",
    "mime_type": "image/png",
    "bytes": 123456,
    "attached": true,
    "__animus_media": {
      "kind": "image",
      "mime_type": "image/png",
      "bytes": 123456,
      "source_path": "/abs/path/to/img.png",
      "data_url": "data:image/png;base64,..."
    }
  }
  ```
- 非图片文件保持原有纯文本逻辑与 Pi-style 头部截断不变。

### 3.2 Iroh P2P 跨设备透传（`node/src/network/p2p/node.rs`）

- 因为 `PluginRegistry` 已将带 `device` 参数的 `read` 自动转发至远端节点的 `RpcRequest::InvokeTool`，远端 `ReadTool` 生成的上述 JSON 会经 `RpcResponse::ToolOutput` 原样传回发起方节点，无需新增 RPC 类型。
- 将 `node/src/network/p2p/node.rs` 中的 `MAX_RPC_BYTES` 从 `4 MiB` 提升至 `16 MiB`，以容纳 10 MiB 原始图片经 base64 编码（约 13.3 MiB）后的 JSON 响应。

### 3.3 QuickJS 宿主侧信道拦截（`node/src/runtime/sandbox.rs`）

- `JsSandbox` 在 `__host_call_tool` 拿到 `PluginRegistry::invoke` 返回的 `Value` 后、序列化交给 QuickJS 之前，检查并移除 `__animus_media` 字段：
  - 将提取出的媒体连同调用参数中的 `device`（若未指定则记为本机 `device_id`）收集到本次 `run_js` 的宿主侧 `Vec<MediaAttachment>`（设单次 `run_js` 上限：最多 8 张、累计原始字节不超过 20 MiB，超限报错）。
  - 返回给 JS 代码的对象不含 `__animus_media`，仅保留 `{ path, kind, mime_type, bytes, attached: true }`，不占用 QuickJS 32 MiB 内存，也避免模型误将 base64 当文本返回。
- `SandboxOutput` 新增 `pub attachments: Vec<MediaAttachment>`，由 `CharacterRuntime::execute_tool_call` 写入 `ToolCallResult.attachments`。

### 3.4 事件模型与 Context 渲染（`node/src/core/event.rs`, `node/src/core/context.rs`）

- **事件模型**（完全向后兼容已有 SQLite/D1 历史数据）：
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct MediaAttachment {
      pub kind: MediaKind,          // 目前仅 Image
      pub mime_type: String,
      pub bytes: u64,
      pub source_path: String,
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub source_device_id: Option<String>,
      /// 仅在当前进程内存中承载已编码的 data URL，绝不写入 SQLite/D1 事件账本。
      #[serde(skip)]
      pub inline_data_url: Option<String>,
  }
  ```
  `ToolCallResult` 新增：
  ```rust
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub attachments: Vec<MediaAttachment>,
  ```
- **Responses API 渲染**：
  - `ContextItem::FunctionCallOutput.output` 改为 `FunctionCallOutputContent`（`#[serde(untagged)]`）：
    - 无附件时序列化为 `Text(String)`，与现有 wire 格式字节级一致，不破坏 Prefix Cache。
    - 有附件时序列化为 `Parts(Vec<InputContentPart>)`：首项为原有的 `InputContentPart::InputText { text }`，其后每张可用图片追加 `InputContentPart::InputImage { image_url }`。
  - 图片解析顺序（渲染时）：
    1. 若 `inline_data_url` 在内存中存在（本轮刚读到的本地或 P2P 远端图片），直接使用；
    2. 否则，若该附件属于本机（`source_device_id` 为 `None` 或等于本机 `device_id`）且 `source_path` 可读且未超 10 MiB，则现场读取并编码为 `data:<mime>;base64,...`；
    3. 否则（文件已删除或来自其他设备），不报错，在 `input_text` 中追加一行占位说明（标注原路径、来源设备与 MIME），提示模型如需重看可再次调用 `read`。

---

## 4. 验收测试

1. **纯核心与序列化**：`ToolCallResult` 含/不含 `attachments` 的 JSON 往返兼容；`inline_data_url` 确不落盘序列化；`FunctionCallOutput` 无附件时保持纯字符串，有附件时正确序列化为 `[input_text, input_image]`。
2. **工具与沙箱**：`read` 正确识别 PNG/JPEG/GIF/WebP 魔数、拒绝超限图片、不影响普通文本文件；在真实 QuickJS 沙箱中执行 `await callTool("read", { path })` 后，JS 仅看到轻量元信息且不含 base64，`SandboxOutput.attachments` 完整捕获图片；`CharacterRuntime` 端到端将 `input_image` 送入 mock `LlmProvider`。
3. **P2P 跨设备读图**：真实双节点 Iroh QUIC 测试，节点 B 调用 `read({ path, device: "node-a" })` 读取节点 A 上的 PNG 图片，验证经 QUIC 透传后在节点 B 的 `SandboxOutput.attachments` 与发给模型的 `ContextItem` 中正确产出 `input_image`。
4. **重放降级**：删掉本地图片或模拟跨设备重放后重建 `LocalContext`，确认不报错且优雅降级为文本占位说明。
