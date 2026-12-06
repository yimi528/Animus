# Multimodal Image `read` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Enable Animus agents to read images (PNG, JPEG, GIF, WebP) locally and across paired Iroh P2P devices via `read`, delivering them to the model as OpenAI Responses API `input_image` content parts without leaking base64 into the QuickJS heap or D1 event ledger.

**Architecture:** `ReadTool` sniffs image magic bytes and attaches an internal `__animus_media` sideband object to its JSON output, which travels unchanged across both local calls and Iroh `RpcRequest::InvokeTool`. `JsSandbox` strips `__animus_media` in the host bridge before entering QuickJS and returns it in `SandboxOutput.attachments`. The pure functional `core` layer persists only lightweight `MediaAttachment` references (skipping `inline_data_url` during serialization) and renders `FunctionCallOutput` as either a plain string (when empty) or `[input_text, input_image...]` parts, while `CharacterRuntime` (imperative shell) hydrates local attachments from disk on replay.

**Tech Stack:** Rust (edition 2024), `base64` 0.22, `rquickjs` 0.15, `iroh` 1.6, `serde` / `serde_json`, `tokio`.

**Spec:** [docs/superpowers/specs/2026-12-06-multimodal-image-read-design.md](../specs/2026-12-06-multimodal-image-read-design.md)

## Global Constraints

- `node/src/core/` must remain strictly pure and free of filesystem or network I/O (`AGENTS.md` §2.4).
- Only add the lightweight `base64` crate (`0.22`); do not add image decoding/resizing crates (`image`, etc.).
- Image detection uses file header magic bytes (PNG, JPEG, GIF, WebP), never trusting file extension alone.
- Single-image size limit: `10 MiB` (`10 * 1024 * 1024` bytes); per-`run_js` sideband limits: max `8` attachments and `20 MiB` cumulative raw bytes.
- `MAX_RPC_BYTES` in `node/src/network/p2p/node.rs` is raised from `4 MiB` to `16 MiB` to fit base64-encoded 10 MiB images over Iroh QUIC.
- Event ledger compatibility: `ToolCallResult.attachments` uses `#[serde(default, skip_serializing_if = "Vec::is_empty")]`, and `MediaAttachment.inline_data_url` uses `#[serde(skip)]` so base64 is never persisted to SQLite or synced to Cloudflare D1.
- When `attachments` is empty, `ContextItem::FunctionCallOutput.output` must serialize as a plain JSON string (byte-compatible with existing Prefix Cache wire format).

## Review Focus

- **Misleading file extension (e.g., `.png` containing plain UTF-8 text, or `.txt` containing PNG bytes):** `ReadTool` must decide strictly by magic bytes so text files with image extensions still read as text and PNGs with arbitrary extensions still attach as `image/png` (covered in Task 2).
- **Truncated/tiny files (< 12 bytes):** Magic-byte sniffing must never panic on empty or 1–11 byte files (covered in Task 2).
- **Non-image binary file (e.g., `.zip` / random invalid UTF-8 bytes):** Must still return a clear error rather than misclassifying as an image (covered in Task 2).
- **Multiple images in one `run_js` exceeding the 8-image or 20 MiB cumulative cap:** `JsSandbox` must reject the exceeding `callTool` cleanly with a descriptive error instead of OOMing (covered in Task 3).
- **Replay when local image is deleted or originated on another device:** `LocalContext` must not fail to build and must emit a clear `[image_unavailable: ...]` fallback note inside `input_text` (covered in Task 1 & Task 3).

---

### Task 1: Core Multimodal Event Model & Pure Context Rendering

**Files:**
- Modify: `node/src/core/event.rs:114-120`
- Modify: `node/src/core/context.rs:36-61,259-270`
- Modify: `node/src/core/mod.rs:9-13`
- Modify: `node/tests/core_fold_and_context.rs`
- Modify: `node/tests/compact_tools_and_device_scope.rs`

**Interfaces:**
- Produces in `crate::core::event`:
  - `pub enum MediaKind { Image }` (`#[serde(rename_all = "snake_case")]`)
  - `pub struct MediaAttachment { pub kind: MediaKind, pub mime_type: String, pub bytes: u64, pub source_path: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub source_device_id: Option<String>, #[serde(skip)] pub inline_data_url: Option<String> }`
  - `ToolCallResult` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub attachments: Vec<MediaAttachment>`
- Produces in `crate::core::context`:
  - `pub enum InputContentPart { InputText { text: String }, InputImage { image_url: String } }` (`#[serde(tag = "type", rename_all = "snake_case")]`)
  - `pub enum FunctionCallOutputContent { Text(String), Parts(Vec<InputContentPart>) }` (`#[serde(untagged)]`) with `pub fn contains(&self, pat: &str) -> bool` and `pub fn text_content(&self) -> Option<&str>`
  - `ContextItem::FunctionCallOutput { call_id: String, output: FunctionCallOutputContent }`
- Re-exports all new public types from `node/src/core/mod.rs`.

- [ ] **Step 1: Write failing tests in `node/tests/core_fold_and_context.rs`**

Add tests:
1. `tool_call_result_attachments_roundtrip_and_skip_inline_data_url`: serialize a `ToolCallResult` containing one `MediaAttachment` with `inline_data_url: Some("data:image/png;base64,AAAA".into())`; assert the serialized JSON does NOT contain `"data:image/png;base64,AAAA"` or `"inline_data_url"`, and deserializing back yields `inline_data_url == None` with `mime_type == "image/png"`, `bytes == 42`, `source_path == "/tmp/a.png"`, `source_device_id == Some("mac-1".into())`. Also verify a legacy JSON `ToolCallResult` without an `"attachments"` field deserializes with `attachments.is_empty()`.
2. `function_call_output_renders_plain_string_without_attachments_and_parts_with_images`: build `LocalContext` from two steps—one without attachments and one with two `MediaAttachment`s (first has `inline_data_url: Some("data:image/png;base64,AA==".into())`, second has `inline_data_url: None`). Serialize `ctx.items()` to `serde_json::Value` and assert:
   - Step 1 `function_call_output.output` is a JSON string (`is_string()`).
   - Step 2 `function_call_output.output` is a JSON array of length 2: element 0 is `{ "type": "input_text", "text": ... }` containing the original output text AND an `[image_unavailable:` notice referencing the second attachment's `source_path` and `source_device_id`; element 1 is `{ "type": "input_image", "image_url": "data:image/png;base64,AA==" }`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path node/Cargo.toml --test core_fold_and_context`
Expected: FAIL to compile (`MediaAttachment`, `MediaKind`, `attachments` not found).

- [ ] **Step 3: Implement core types and pure rendering**

- In `node/src/core/event.rs`: add `MediaKind`, `MediaAttachment`, and `attachments` on `ToolCallResult`.
- In `node/src/core/context.rs`: add `InputContentPart` and `FunctionCallOutputContent` (with `contains` checking either `Text` or all `InputText` parts, and `text_content` returning the first text slice). Update `ContextItem::FunctionCallOutput` and `append_payload_items` so:
  - `result.attachments.is_empty()` emits `FunctionCallOutputContent::Text(base_text)`.
  - Non-empty `result.attachments` collects available `InputImage` parts from `att.inline_data_url` and appends one `[image_unavailable: <source_path> (device=<dev>, mime=<mime>); call read again if needed]` line to `base_text` for each attachment whose `inline_data_url` is `None`, emitting `FunctionCallOutputContent::Parts(parts)` with `InputText` first followed by all `InputImage` parts.
- In `node/src/core/mod.rs`: re-export `FunctionCallOutputContent`, `InputContentPart`, `MediaAttachment`, `MediaKind`.
- Update existing `ToolCallResult { ... }` literals in `node/src/runtime/engine.rs`, `node/tests/core_fold_and_context.rs`, and `node/tests/compact_tools_and_device_scope.rs` to include `attachments: Vec::new()`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path node/Cargo.toml`
Expected: All existing and new tests PASS.

- [ ] **Step 5: Commit**

```bash
git add node/src/core/ node/src/runtime/engine.rs node/tests/core_fold_and_context.rs node/tests/compact_tools_and_device_scope.rs
git commit -m "feat(core): add multimodal MediaAttachment and FunctionCallOutput content parts"
```

---

### Task 2: `ReadTool` Image Sniffing & Iroh P2P 16 MiB RPC Cap

**Files:**
- Modify: `node/Cargo.toml`
- Modify: `node/src/runtime/tools/fs.rs:1-30,116-158`
- Modify: `node/src/network/p2p/node.rs:16`
- Test: `node/tests/tools_pi_and_background.rs`

**Interfaces:**
- Produces in `crate::runtime::tools::fs`:
  - `pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;`
  - `pub const ANIMUS_MEDIA_FIELD: &str = "__animus_media";`
  - `pub fn detect_image_mime(bytes: &[u8]) -> Option<&'static str>`
  - `pub fn encode_image_data_url(mime_type: &str, bytes: &[u8]) -> String`
  - `pub fn read_local_image_data_url(path: &Path, expected_mime: Option<&str>) -> Option<String>` (used by Task 3 replay hydration; verifies file exists, size `<= MAX_IMAGE_BYTES`, magic matches image mime).
- `ReadTool::invoke` returns `{ path, kind: "image", mime_type, bytes, attached: true, "__animus_media": { kind: "image", mime_type, bytes, source_path, data_url } }` for images, or rejects images `> MAX_IMAGE_BYTES` with an error containing `"exceeds max image size"`.

- [ ] **Step 1: Add `base64 = "0.22"` to `node/Cargo.toml` and write failing tests in `node/tests/tools_pi_and_background.rs`**

Add tests:
1. `read_tool_detects_png_jpeg_gif_webp_by_magic_and_ignores_misleading_extensions`:
   - Write valid magic-byte fixtures for PNG (saved as `sample.txt`), JPEG (`a.jpg`), GIF (`b.gif`), WebP (`c.webp`), a plain UTF-8 text file named `fake.png`, an empty 0-byte file `empty.bin`, a 4-byte text file `tiny.txt`, and invalid non-image binary bytes `blob.bin` (`[0x00, 0xff, 0xfe, 0x01]`).
   - Invoke `ReadTool` directly on each and assert:
     - All 4 image fixtures return `kind == "image"`, exact `mime_type`, `attached == true`, and `__animus_media.data_url` starting with `data:<mime>;base64,`.
     - `fake.png`, `empty.bin`, `tiny.txt` read as normal text (`content` present, no `__animus_media`).
     - `blob.bin` returns `Err` (non-UTF-8 non-image).
2. `read_tool_rejects_oversized_image`:
   - Write a file starting with PNG magic bytes of size `10 * 1024 * 1024 + 1` bytes in a temp dir.
   - Invoke `ReadTool` and assert `Err` containing `"exceeds max image size"`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path node/Cargo.toml --test tools_pi_and_background read_tool_`
Expected: FAIL (`ReadTool` errors on binary PNG bytes with UTF-8 error).

- [ ] **Step 3: Implement image sniffing in `node/src/runtime/tools/fs.rs` and raise `MAX_RPC_BYTES` in `node/src/network/p2p/node.rs`**

- In `node/src/runtime/tools/fs.rs`:
  - Implement `detect_image_mime(&[u8]) -> Option<&'static str>` checking PNG (`8` bytes), JPEG (`3` bytes), GIF (`6` bytes: `GIF87a` / `GIF89a`), WebP (`12` bytes: `RIFF` at `0..4` and `WEBP` at `8..12`).
  - Implement `encode_image_data_url` using `base64::engine::general_purpose::STANDARD.encode(bytes)`.
  - Implement `read_local_image_data_url(path, expected_mime)` reading metadata first to enforce `<= MAX_IMAGE_BYTES`, reading bytes, verifying `detect_image_mime`, and returning `Some(encode_image_data_url(...))`.
  - Update `ReadTool::spec` description to note image support (`PNG/JPEG/GIF/WebP up to 10 MiB`).
  - In `ReadTool::invoke`: read the first 12 bytes (using `std::fs::File` + `Read`) to sniff magic bytes before reading the whole file. If `detect_image_mime` matches: check `metadata.len() <= MAX_IMAGE_BYTES as u64`, read full bytes, encode data URL, and return the JSON payload with `__animus_media`. Otherwise fall through to existing `fs::read_to_string` + `slice_head`.
- In `node/src/network/p2p/node.rs:16`: change `MAX_RPC_BYTES` from `4 * 1024 * 1024` to `16 * 1024 * 1024`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path node/Cargo.toml --test tools_pi_and_background`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add node/Cargo.toml node/Cargo.lock node/src/runtime/tools/fs.rs node/src/network/p2p/node.rs node/tests/tools_pi_and_background.rs
git commit -m "feat(tools): detect and encode images in ReadTool and raise P2P RPC limit to 16 MiB"
```

---

### Task 3: QuickJS Host Sideband Collection & `CharacterRuntime` Wiring + Replay Hydration

**Files:**
- Modify: `node/src/runtime/sandbox.rs:29-34,82-193`
- Modify: `node/src/runtime/engine.rs:100-290,565-621`
- Test: `node/tests/tools_pi_and_background.rs`
- Test: `node/tests/runtime_loop.rs`

**Interfaces:**
- Consumes: `MediaAttachment`, `MediaKind` from `crate::core`; `ANIMUS_MEDIA_FIELD`, `read_local_image_data_url` from `crate::runtime::tools::fs`.
- Produces in `crate::runtime::sandbox`:
  - `pub const MAX_ATTACHMENTS_PER_EXEC: usize = 8;`
  - `pub const MAX_ATTACHMENT_BYTES_PER_EXEC: u64 = 20 * 1024 * 1024;`
  - `SandboxOutput` gains `pub attachments: Vec<MediaAttachment>`
  - `JsSandbox::execute_with_timeout` strips `__animus_media` from any `PluginRegistry::invoke` JSON object before returning it to QuickJS, extracts `MediaAttachment` (populating `source_device_id` from `args.device` when present), and enforces the 8-image / 20 MiB cumulative caps.
- Produces in `crate::runtime::engine`:
  - `CharacterRuntime::execute_tool_call` sets `source_device_id` to `Some(self.device_id.clone())` when `None` and attaches `out.attachments` to `ToolCallResult`.
  - Private helper `hydrate_local_attachments(events: &mut [EventEnvelope], local_device_id: &str)` called in `CharacterRuntime::load`, `refresh_from_ledger`, and `compact_now` right before `LocalContext::build_initial`.

- [ ] **Step 1: Write failing tests**

1. In `node/tests/tools_pi_and_background.rs`:
   - `sandbox_strips_media_sideband_from_js_and_collects_attachments`: execute JS `const r = await callTool("read", { path: "pic.png" }); return r;` against a `PluginRegistry` with `ReadTool`. Assert `out.value_json` does NOT contain `"__animus_media"` or `"data:image/png;base64,"`, contains `"attached":true`, and `out.attachments.len() == 1` with `inline_data_url.is_some()`.
   - `sandbox_enforces_max_attachments_per_exec`: loop `callTool("read", { path: "pic.png" })` 9 times in one `run_js`; assert execution returns `Err` mentioning attachment limit.
2. In `node/tests/runtime_loop.rs`:
   - `runtime_read_image_delivers_input_image_and_hydrates_or_falls_back_on_reload`:
     - Run a 2-step turn with a mock `LlmProvider` where step 1 calls `run_js` doing `return await callTool("read", { path: "diagram.png" });`. Assert step 2 receives `ContextItem::FunctionCallOutput` with `FunctionCallOutputContent::Parts` containing `InputContentPart::InputImage { image_url }` starting with `data:image/png;base64,`.
     - Reload `CharacterRuntime::load` while `diagram.png` still exists → assert hydrated context still contains `InputImage`.
     - Delete `diagram.png` and reload `CharacterRuntime::load` → assert reload succeeds and context falls back to `[image_unavailable:` inside `InputText` with zero `InputImage` parts.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path node/Cargo.toml --test tools_pi_and_background sandbox_` and `cargo test --manifest-path node/Cargo.toml --test runtime_loop runtime_read_image`
Expected: FAIL (`out.attachments` does not exist).

- [ ] **Step 3: Implement sideband stripping in `node/src/runtime/sandbox.rs` and runtime wiring/hydration in `node/src/runtime/engine.rs`**

- In `node/src/runtime/sandbox.rs`:
  - Add `attachments: Arc<Mutex<(Vec<MediaAttachment>, u64)>>` alongside `logs`.
  - In `__host_call_tool`: after `reg.invoke(&name, parsed, cid).await` returns `Ok(mut val)`, if `val.as_object_mut()` removes `ANIMUS_MEDIA_FIELD`, parse `{ kind, mime_type, bytes, source_path, data_url }`, enforce `MAX_ATTACHMENTS_PER_EXEC` and `MAX_ATTACHMENT_BYTES_PER_EXEC` (returning `{ ok: false, error: ... }` to JS if exceeded), record `source_device_id` from `parsed.get("device").and_then(Value::as_str).map(String::from)`, and push `MediaAttachment`.
  - Populate `SandboxOutput { value_json, logs, attachments }`.
- In `node/src/runtime/engine.rs`:
  - In `execute_tool_call`: fill `att.source_device_id.get_or_insert_with(|| self.device_id.clone())` and pass `out.attachments` into `ToolCallResult`.
  - Add `hydrate_local_attachments(events: &mut [EventEnvelope], local_device_id: &str)`: iterate `EventPayload::AgentStepCompleted { tool_results, .. }` -> `result.attachments`; when `att.inline_data_url.is_none()` and `att.source_device_id.as_deref().is_none_or(|d| d == local_device_id)`, set `att.inline_data_url = read_local_image_data_url(Path::new(&att.source_path), Some(&att.mime_type))`.
  - Call `hydrate_local_attachments(&mut stream, &device_id)` before `LocalContext::build_initial` in `load`, `refresh_from_ledger`, and `compact_now`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path node/Cargo.toml --test tools_pi_and_background` and `cargo test --manifest-path node/Cargo.toml --test runtime_loop`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add node/src/runtime/sandbox.rs node/src/runtime/engine.rs node/tests/tools_pi_and_background.rs node/tests/runtime_loop.rs
git commit -m "feat(runtime): collect image sideband in JsSandbox and hydrate local attachments on replay"
```

---

### Task 4: Iroh P2P Cross-Device Image `read` Integration Test & Full Regression

**Files:**
- Modify: `node/tests/p2p_iroh.rs`

**Interfaces:**
- Consumes: `ReadTool`, `JsSandbox`, `CharacterRuntime`, `P2pNode`, `attach_p2p_routing`, `FunctionCallOutputContent`, `InputContentPart`.

- [ ] **Step 1: Add real two-node Iroh P2P image `read` test in `node/tests/p2p_iroh.rs`**

Add test `p2p_remote_read_image_delivers_input_image_to_caller_runtime`:
- Start Node A (with `ReadTool` rooted at temp workspace A containing `remote_plot.png`) and Node B (paired with Node A with `PeerScope::RpcTool` and `label: "node-a"`).
- Attach `attach_p2p_routing` on Node B's `PluginRegistry`.
- Run a `CharacterRuntime` turn on Node B where step 1 executes `run_js` calling `return await callTool("read", { path: "remote_plot.png", device: "node-a" });`.
- Assert:
  - Step 2's mock `LlmProvider` receives `ContextItem::FunctionCallOutput` with `FunctionCallOutputContent::Parts` containing `InputContentPart::InputImage { image_url }` matching Node A's PNG bytes, and the `InputText` does NOT contain `"__animus_media"` or raw base64.
  - The persisted event in Node B's SQLite store has `attachments[0].source_device_id == Some("node-a".into())` and `attachments[0].inline_data_url == None`.
  - Reloading Node B's `CharacterRuntime::load` succeeds and renders `[image_unavailable:` referencing `remote_plot.png` and `node-a`.

- [ ] **Step 2: Run P2P test and full workspace test suite**

Run: `cargo test --manifest-path node/Cargo.toml --test p2p_iroh p2p_remote_read_image`
Run: `cargo test --manifest-path node/Cargo.toml`
Expected: All tests PASS with zero warnings/errors.

- [ ] **Step 3: Commit**

```bash
git add node/tests/p2p_iroh.rs
git commit -m "test(p2p): verify cross-device image read over Iroh QUIC"
```
