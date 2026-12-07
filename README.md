<p align="center">
  <img src="desktop/assets/icon.svg" width="128" height="128" alt="Animus" />
</p>

<h1 align="center">Animus</h1>
<p align="center">你的小小幽灵。</p>

利用P2P网络和Cloudflare Workers搭建的多设备游离personal agent。
如果说“意识”来源于状态，我们剥离了系统的状态富集地。你的VPS，Mac，PC电脑，甚至你的安卓手机，都可以成为Animus的状态存储地，依靠cloudflare完成状态统一管理。

## 启动桌面端

1. 构建本机节点与桌面端：

```bash
cargo build --locked --manifest-path node/Cargo.toml --target-dir node/target
pnpm --dir desktop install
pnpm --dir desktop start
```

2. 在 macOS 上安装为原生应用入口（可直接从 Spotlight 搜索 `Animus` 或固定到 Dock 启动，无需打开终端）：

```bash
./scripts/install_mac_app.sh
```

桌面端启动时会自动检查并拉起本机 `animus-node`，单机体验无需配置 Cloudflare。打开右侧「配置与角色」填入接口地址、API Key 和模型即可开始对话；支持多角色切换、文件拖拽/点选附带本地路径、界面组件换肤（内置默认、`Cloudra`、`Caffeine Ink` 以及本地自定义组件包导入），以及设备节点图与手动/定时备份同步。

## 安卓客户端（内嵌 Iroh P2P 节点）

安卓端位于 `android/`，使用原生 Kotlin + Jetpack Compose 编写，并内嵌交叉编译的 Rust Iroh 动态库（`libanimus_iroh.so`）。手机安装 APK 后本身就是一个拥有独立持久身份的 Animus 对等节点，不依赖桌面浏览器壳，也不要求手机运行本地 bash。

### 1. 构建 APK

准备好 Android SDK / NDK 与 Rust `aarch64-linux-android` target 后，运行一键构建脚本：

```bash
./scripts/build_android_apk.sh
```

构建产物位于 `android/app/build/outputs/apk/debug/app-debug.apk`，传到手机直接安装即可。

### 2. 固定主机端口并配对连接

在电脑或 VPS 节点上运行端口固定脚本（默认固定 UDP 端口 `54259`，也可自行指定端口号），脚本会自动写入 `config.json` 并打印可供手机直接粘贴的 `Endpoint ID` 与 `Direct IP:Port`：

```bash
./scripts/pin_p2p_port.sh 54259
```

> 若此前未固定过端口，运行脚本后请重启一次桌面端或 `animus-node` 使固定端口生效。

随后完成一次双向信任配对即可直连：

1. 打开手机上的 Animus，复制手机自己的 **Endpoint ID**，在桌面端右侧底部「活动空间 / 节点配对」中把手机添加为已配对设备。
2. 在手机右上角打开「节点配对」面板，填入上一步脚本输出的 **Host Endpoint ID** 与 **Direct IP:Port**（同局域网 Wi-Fi 或 ZeroTier 下均可毫秒级 QUIC 直连；若节点已配置公网自托管 Relay，也可填写自定义 Relay URL），点击 **Pair & Connect** 即可直接进入角色列表并开始流式对话。

> **过渡说明**：目前需要手动运行脚本固定端口并复制粘贴 `Endpoint ID` / `IP:Port` 仅为早期过渡方案；后续会在桌面端与安卓端加入**扫描二维码一键完成双向配对与地址交换**的功能，彻底省去手动填写的繁琐步骤。

### 3. 发完消息后锁屏

请同时更新 Android 客户端和接单的 Mac / VPS 节点。新版手机会先把消息和唯一 ID 存在本机，主机写入 SQLite 后，手机显示 `Received by host`。此时可以锁屏；在线的主机会继续执行，重新打开该角色即可读取已保存的回复。

如果锁屏时主机还没接到消息，WorkManager 会在网络可用且系统允许时重试。重新打开角色也会重试，同一个 ID 只触发一次模型执行。主机睡眠时需要等待它恢复在线。系统设置里的“强行停止”会推迟后台投递，重新打开应用后可恢复。旧版主机仍可流式聊天，断线补发需要新版主机。
