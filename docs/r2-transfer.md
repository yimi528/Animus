# R2 加密备份副本

这个功能按需启用，复用 `cloud/wrangler.toml` 中已有的 `BACKUP_BUCKET` 绑定，并在 Cloudflare D1 上执行 `cloud/migrations/0003_vault.sql` 迁移。不要公开 R2 桶。没有绑定 `BACKUP_BUCKET` 时，其他同步接口继续正常工作。

为了遵守全栈端到端加密原则，R2 通道**严禁上传任何明文工作区文件**，仅允许上传和下载本机 `backups/` 目录中经 `ANIMUSB2`（Argon2id + `XChaCha20-Poly1305`）加密的 `.animus` 便携备份包。节点上传前会校验 `ANIMUSB2` 文件头魔数，云端 D1 约束与 Worker 也会强制拒绝任何非 `backup` / 非 `.animus` 请求。本机 `.auto`、`backup.key`、`vault.enc` 和设备私钥永远不会上传到 R2。

云端接口全部复用现有的 5 个混合后量子签名请求头（`authenticateOwnerRequest`），仅放行已在 D1 登记的主人名下 `full_territory` 自有领地设备（拒绝 `standard_device` 与未签名请求），并在 D1 的 `vault_objects` 表中按 `owner_user_id` 严格隔离，不同主人无法查看或下载彼此的备份。

每个归档上限 4 GiB，按 4 MiB 分块传输，支持断点续传、条件写入以及分块与全文件 SHA-256 校验。下载完成后自动写入 `backups/r2-<id>.animus` 且不覆盖已有文件，可直接配合「加密备份与恢复」向导验证与恢复。请在 Cloudflare 之外同时保留一份离线副本和单独保管的口令。
