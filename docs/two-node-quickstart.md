# 用两个节点验证 P2P 配对

本例让 A 向 B 查询可用工具。你可以用同一台 Mac 或 Linux 电脑的两个进程完成练习，也可以在两台电脑上运行。需要 Rust、Cargo、系统 C 编译工具、curl 和 jq。整个练习只使用设备身份和能力查询，无需模型密钥或 Cloudflare 账户。

## 启动 A 和 B

在仓库根目录运行 `cargo build --locked --manifest-path node/Cargo.toml`。在两个终端中分别从仓库根目录启动节点，保留两个终端。示例使用独立数据目录，以便每个进程生成自己的设备身份。

```sh
# 终端 A
ANIMUS_DATA_DIR="$HOME/.local/share/animus-demo-a" ANIMUS_ADDR=127.0.0.1:8787 node/target/debug/animus-node
```

```sh
# 终端 B
ANIMUS_DATA_DIR="$HOME/.local/share/animus-demo-b" ANIMUS_ADDR=127.0.0.1:8788 node/target/debug/animus-node
```

等两个终端都显示 `iroh p2p ready` 和 `animus-node listening`。数据目录包含设备私钥，请将其留在本机，不要加入 Git。

## 交换公开地址

在另一个终端执行下面两条命令。使用两台电脑时，在各自电脑上查询本机身份，然后通过可信渠道交换这两个 JSON 文件。后面的 B 端命令需要 A 的文件，A 端命令需要 B 的文件。

```sh
curl -fsS http://127.0.0.1:8787/api/v1/network/identity | jq -e 'select(.enabled and .endpoint_addr != null)' > a-identity.json
curl -fsS http://127.0.0.1:8788/api/v1/network/identity | jq -e 'select(.enabled and .endpoint_addr != null)' > b-identity.json
```

## 在 B 上允许 A 查询能力

核对 A 的 `endpoint_id`，再将 A 加入 B 的配对列表。权限列表只需 `capabilities`，这次查询不会执行工具。

```sh
jq '{peer_id:.endpoint_id, label:"A", scopes:["capabilities"], endpoint_addr:.endpoint_addr}' a-identity.json |
  curl -fsS -H 'Content-Type: application/json' --data-binary @- http://127.0.0.1:8788/api/v1/network/peers
```

## 从 A 查询 B

下面的请求交给 A 的本机 HTTP 接口，A 根据文件中的地址通过 Iroh 连接 B。成功时输出包含 B 的设备 ID 和工具名称列表，并核对响应中的端点 ID 确实属于 B。

```sh
jq '{target:.endpoint_addr, request:{type:"get_capabilities"}}' b-identity.json |
  curl -fsS -H 'Content-Type: application/json' --data-binary @- http://127.0.0.1:8787/api/v1/network/rpc |
  jq -e --slurpfile b b-identity.json 'select(.type == "capabilities" and .endpoint_id == $b[0].endpoint_id) | {device_id, tools}'
```

若收到 `unauthorized` 或 `forbidden`，请核对 **B** 保存的 A 端点 ID 和权限。若 A 无法连接 B，检查 B 是否在线，重新导出 B 的地址后再试。两个 HTTP 端口都保持监听回环地址即可。

练习结束后，在两个节点终端按 Ctrl+C。下次沿用相同数据目录即可保留身份和配对记录。
