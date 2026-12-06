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
