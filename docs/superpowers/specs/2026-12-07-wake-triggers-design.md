# Wake Triggers Design (Event-Driven Self-Wakeup)

**Date**: 2026-12-07  
**Status**: Proposed (pending approval)

---

## 1. Intent & Why

Animus characters currently only wake up when a human sends a message or a long-running `bash` command finishes. To give a character genuine autonomous agency ("Animus"), the default toolset should include a `wake` capability so the character itself can decide **when and under what conditions to wake up** — via timers, incoming webhooks, or zero-token read-only bash polling with stdout matching — and sync those rules across devices through the existing Cloudflare D1 event ledger.

---

## 2. Goals, Non-Goals, and Anti-Goals

**Goals**
- Expose a default character-scoped toolset (`core.wake`: `wake.create`, `wake.list`, `wake.delete`) allowing a character to manage its own wake rules.
- Support four trigger kinds: one-shot timer (`once`), recurring interval (`interval`), incoming HTTP webhook (`webhook`), and read-only bash polling with stdout matching (`bash_condition`).
- Persist wake rules strictly as immutable `Priority`-channel events (`WakeRuleUpserted`, `WakeRuleDeleted`) folded into `CoreState`, so rules work offline and sync across Mac / PC / VPS automatically.
- Prevent duplicate wakeups across online devices via existing cloud `task_leases` for global rules, while allowing device-pinned rules (`target_device`).
- Wake the character through the existing `InputOrigin::ExternalTrigger` + `ServerPushEvent::CharacterStream` pipeline without invalidating Prefix Cache.

**Non-Goals**
- No separate `wake_rules` SQL table or custom sync protocol.
- No writable/arbitrary bash execution inside background polling.
- No Cloudflare Worker public webhook inbox in this phase (webhook endpoints are served by whichever peer node the agent chooses via `target_device`, consistent with Animus's peer-equality model; a Worker relay can be added later without changing the rule schema).

**Anti-Goals**
- **Token burn loops**: a level-triggered condition or 1-second timer repeatedly waking the LLM.
- **Replay side effects**: replaying historical ledger events on restart must never fire old timers or webhooks.
- **Cross-device double firing**: VPS and Mac both waking on the same global timer slot.
- **Privilege escalation**: external webhook callers accessing non-webhook node APIs, or polling commands mutating files.

---

## 3. Approaches Considered

### Approach A: Pure Event-Ledger Rules + Cloud Lease Deduplication (Selected)
Store rule mutations as two new `Priority`-channel `EventPayload` variants (`WakeRuleUpserted`, `WakeRuleDeleted`), fold them into `CoreState::wake_rules`, and run a lightweight background scheduler + dedicated webhook endpoint on each node. Global rules acquire a short slot lease via `task_leases` before firing.
- **Trade-offs**: Adds two event variants to `node` and `cloud/src/ledger.ts`, but reuses 100% of existing offline SQLite persistence, Priority sync, backup, and deterministic `fold` guarantees with zero new tables.

### Approach B: Separate `wake_rules` CRUD Table & Sync Endpoint (Rejected)
Maintain a mutable `wake_rules` table in SQLite and D1 outside the event stream.
- **Trade-offs**: Avoids touching `EventPayload`, but violates Animus's event-sourced core and forces duplicating offline queueing, sync cursors, and backup logic.

---

## 4. Architecture & Data Model

### 4.1 Core Events (`node/src/core/event.rs` & `cloud/src/ledger.ts`)
Add two `Priority`-channel variants to `EventPayload`:
- `WakeRuleUpserted { rule: WakeRule }` (`"wake_rule_upserted"`)
- `WakeRuleDeleted { rule_id: Uuid }` (`"wake_rule_deleted"`)

`WakeRule`:
```rust
pub struct WakeRule {
    pub rule_id: Uuid,
    pub name: String,
    pub prompt: String,              // Note injected into [external_trigger] when fired
    pub kind: WakeTriggerKind,
    pub target_device: Option<String>, // None = global (lease-guarded); Some(id) = pinned device
    pub cooldown_secs: u64,          // Minimum gap between wakeups (default 60)
    pub enabled: bool,
}

pub enum WakeTriggerKind {
    Once {
        fire_at_ms: i64,
    },
    Interval {
        every_secs: u64,             // Minimum 60s
        anchor_ms: i64,
    },
    Webhook {
        secret_token: String,        // Per-rule random bearer token
    },
    BashCondition {
        command: String,             // Read-only validated command
        interval_secs: u64,          // Minimum 30s
        match_mode: StdoutMatchMode, // Contains | Regex | NonEmpty | Equals
        pattern: String,
        edge_triggered: bool,        // Default true (fire only on false -> true transition)
    },
}
```

Validation invariants:
- `name` and `prompt` non-empty; `Interval.every_secs >= 60`; `BashCondition.interval_secs >= 30`; `BashCondition.command` passes static read-only validation; `Regex` pattern compiles.
- Max active rules per character: `32` (enforced in `wake.create`).
- `CoreState` folds `WakeRuleUpserted` / `WakeRuleDeleted` into `pub wake_rules: BTreeMap<Uuid, WakeRule>`.

### 4.2 Static Read-Only Bash Validation
Before creating or executing a `BashCondition`:
1. Reject any command flagged by `match_high_risk_command(command)`.
2. Reject shell redirections (`>`, `>>`, `1>`, `2>`, `&>`), backgrounding (`&`), command substitution / in-place editors (`sed -i`, `perl -i`), and mutating commands (`rm`, `mv`, `cp`, `mkdir`, `rmdir`, `touch`, `chmod`, `chown`, `tee`, `dd`, `truncate`, `kill`, `pkill`, `killall`, `sudo`, `su`, `git commit/push/reset/checkout/clean`).
3. Execute with a 10-second timeout and cap captured stdout at 16 KiB.

### 4.3 Default Toolset (`core.wake`, `node/src/runtime/tools/wake.rs`)
Registered alongside `core.memory` for every character:
- `wake.list()` → returns all active `wake_rules` (including webhook path `/api/v1/webhooks/<character_id>/<rule_id>`).
- `wake.create({ name, prompt, kind, ..., target_device?, cooldown_secs? })` → validates, generates `rule_id` (and random `secret_token` for webhooks), appends `WakeRuleUpserted`, returns `{ rule_id, webhook_path?, webhook_token? }`.
- `wake.delete({ rule_id })` → appends `WakeRuleDeleted`, returns `{ rule_id, deleted: true }`.

### 4.4 Runtime Execution & Deduplication
- **Background Wake Worker** (`spawn_wake_worker` in `node/src/network/state.rs`):
  - Ticks every 5 seconds, tracking ephemeral per-rule runtime state (`last_checked_ms`, `last_fired_ms`, `last_matched`) in memory.
  - Skips disabled rules and rules whose `target_device` does not match this node's `device_id`.
  - For `Once`: if `now_ms >= fire_at_ms`, fires once and immediately appends `WakeRuleDeleted` so restarts never re-fire it. (If `fire_at_ms` is older than a 5-minute grace window at startup, marks it expired without firing to avoid stale replay storms.)
  - For `Interval`: computes slot index `(now_ms - anchor_ms) / (every_secs * 1000)` and fires at most once per slot, respecting `cooldown_secs`.
  - For `BashCondition`: polls every `interval_secs`, matches stdout against `match_mode` + `pattern`; when `edge_triggered == true`, fires only on `false -> true` transition, respecting `cooldown_secs`.
  - **Global Lease Guard**: when `target_device.is_none()` and cloud sync is configured, acquires lease `wake:<character_id>:<rule_id>:<slot>` via `CloudSyncClient::acquire_lease` (TTL = `max(cooldown_secs, 60)`). Only the lease winner wakes the character.
  - **Wake Delivery**: injects `InputOrigin::ExternalTrigger` containing the rule name, trigger details (e.g. matched stdout snippet or webhook payload), and `rule.prompt`, then runs a streaming turn under the character's `AsyncMutex` and broadcasts `ServerPushEvent::CharacterStream` to connected clients.
- **Webhook Endpoint** (`POST /api/v1/webhooks/:character_id/:rule_id`):
  - Every peer node exposes this route identically (there is no "local-only" concept in Animus). When creating a `Webhook` rule, the agent itself chooses which peer node hosts the intake via `target_device` (e.g. a publicly reachable `vps` node, or `None` to allow any peer node that receives the request).
  - If `rule.target_device` is set to another device, a node rejects the request with `404` instead of firing.
  - Bypasses the node's global bearer token middleware and authenticates strictly via per-rule `Authorization: Bearer <secret_token>` or `X-Wake-Token: <secret_token>` (constant-time compare).
  - Caps payload body at 16 KiB, enforces `cooldown_secs`, and wakes the character through the same `ExternalTrigger` path.

---

## 5. Defaults & Builder Decisions

- Webhook endpoints are served on any peer node the agent picks via `target_device` (`/api/v1/webhooks/:character_id/:rule_id`); Cloudflare Worker public relay is deferred.
- Safety floors: `interval >= 60s`, `bash_condition.interval_secs >= 30s`, `cooldown_secs` default `60s`, max `32` active rules per character, stdout/webhook body cap `16 KiB`.
- `Once` rules older than 5 minutes on cold start are not retroactively fired.
