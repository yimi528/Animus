# Animus Storage：本地 SQLite 原子事件账本设计

本文定义 `node/src/storage/` 第一阶段的本地持久化设计：数据目录布局、单写连接 WAL 配置、事件与游标表结构、原子同步批次提交以及在线原子备份。所有设计均服从 [AGENTS.md](../../../AGENTS.md) 第 5 节的存储与备份约束。

---

## 1. 数据目录布局

节点数据目录按以下优先级解析：
1. 环境变量 `ANIMUS_DATA_DIR`（显式覆盖，便于测试与多实例调试）。
2. 环境变量 `XDG_DATA_HOME`（若已设置，使用 `$XDG_DATA_HOME/animus`）。
3. 平台默认路径：类 Unix（macOS / Linux）统一使用 `~/.local/share/animus`，Windows 使用 `%LOCALAPPDATA%\animus`。

目录内职责划分：
- `ledger.db`：本地 SQLite 主库，统一存放不可变事件、同步元数据与双通道同步游标，保证事件写入与游标推进在同一原子事务内完成。
- `blobs/`：大体积工具输出与附件的原始文件目录（账本只存引用，避免撑大 SQLite WAL 与备份）。
- `backups/`：本地一致快照备份目录。
- `device.key`：本机持久设备身份密钥（留待 Iroh 阶段落盘并收紧文件权限）。

---

## 2. 并发模型与原子性保证

SQLite 在 WAL 模式下虽然读写不互斥，但多连接并发写及默认 `BEGIN DEFERRED` 事务升级仍会导致瞬间触发 `SQLITE_BUSY`（`database is locked`）。

本节点采用**单进程单写连接**模型彻底消除写-写竞争：
- 同一台设备上只有 `animus-node` 进程读写 `ledger.db`（Electron 与 CLI 仅通过本机 HTTP/WS 交互）。
- 进程内物理上只维护唯一一条写连接：由专职后台 OS 线程独占 `SqliteStore`，异步调用方通过可 `Clone` 的 `StoreHandle` 经有界 `tokio::sync::mpsc` 通道 FIFO 排队交互，零互斥锁且绝不阻塞 `tokio` 工作线程，也绝不在事务内执行网络或模型 I/O。
- 连接初始化强制开启：`PRAGMA journal_mode = WAL`、`PRAGMA synchronous = NORMAL`、`PRAGMA foreign_keys = ON`、`PRAGMA busy_timeout = 5000`。
- 所有写操作均使用显式 `BEGIN IMMEDIATE` 事务（`TransactionBehavior::Immediate`）：要么全部落盘，要么整体回滚。

---

## 3. SQLite 表结构

### 3.1 `events` 表

同步元数据（`cloud_seq`、`sync_state`、`local_seq`）完全留在存储层，不进入 `core::EventEnvelope`：

```sql
CREATE TABLE IF NOT EXISTS events (
    local_seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id         TEXT    NOT NULL UNIQUE,
    character_id     TEXT    NOT NULL,
    channel          TEXT    NOT NULL CHECK (channel IN ('priority', 'stream')),
    experience_id    TEXT,
    occurred_at      INTEGER NOT NULL,
    source_device_id TEXT    NOT NULL,
    payload_json     TEXT    NOT NULL,
    cloud_seq        INTEGER UNIQUE,
    sync_state       TEXT    NOT NULL CHECK (sync_state IN ('pending', 'synced', 'rejected'))
);

CREATE INDEX IF NOT EXISTS idx_events_character_experience_seq
    ON events (character_id, experience_id, cloud_seq, local_seq);

CREATE INDEX IF NOT EXISTS idx_events_character_sync_state
    ON events (character_id, sync_state, channel, local_seq);
```

### 3.2 `sync_cursors` 表

为 `priority` 与 `stream` 两个通道独立维护云端增量同步游标，防止拉取目录时跳过 Stream 游标：

```sql
CREATE TABLE IF NOT EXISTS sync_cursors (
    channel        TEXT    PRIMARY KEY CHECK (channel IN ('priority', 'stream')),
    last_cloud_seq INTEGER NOT NULL
);
```

---

## 4. 核心接口与重放顺序

- **`append_local(&mut self, event: &EventEnvelope)`**：先执行 `event.validate()`，在 `Immediate` 事务内以 `sync_state = 'pending'`、`cloud_seq = NULL` 幂等插入；若 `event_id` 已存在则静默返回 `AppendOutcome::AlreadyExists`。
- **`apply_sync_batch(...)`**：在一个 `Immediate` 事务内原子完成：
  1. 为本次确认上云的本地 `pending` 事件回填 `cloud_seq` 并将 `sync_state` 置为 `synced`；
  2. 将被云端乐观锁拒写的本地事件置为 `rejected`（避免后台同步无限重试）；
  3. 校验并幂等写入从云端拉回的新事件（`sync_state = 'synced'`）；
  4. 单调推进该通道的 `sync_cursors.last_cloud_seq`。
  任一步失败（例如远端事件校验失败或约束冲突）则整批回滚。
- **`load_for_fold(&self)` 与 `load_experience_stream(&self, experience_id)`**：
  - 跳过 `rejected` 事件；
  - 先按 `cloud_seq ASC` 返回全部已提交的权威 `synced` 事件，再按 `local_seq ASC` 追加尚未上云的 `pending` 事件。
- **`backup_to(&self, dest_path: &Path)`**：使用 SQLite Online Backup API 写入同目录临时文件后执行 `sync_all` 与原子 `rename`，备份同时包含 `synced` 与 `pending` 事件及游标，且不阻塞主库。

---

## 5. 测试范围

全部在真实临时目录的真实 SQLite 文件上验证：
1. 本地写入、重开数据库重放与 `event_id` 重复插入幂等。
2. 非法事件写入被拦截且不污染数据库。
3. `apply_sync_batch` 原子性：正常批次正确更新状态/游标且双通道游标互不干扰；异常批次整批回滚。
4. 重放排序：权威 `synced`（`cloud_seq ASC`）严格排在本地 `pending`（`local_seq ASC`）之前，`rejected` 不参与归约。
5. 在线原子备份与真实恢复：从备份文件打开新 `SqliteStore`，归约出的 `CoreState` 与游标与原库完全一致。
