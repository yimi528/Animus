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

## 架构图：哪些组件运行在哪里？

每台设备都可以运行一个 Rust 节点（`animus-node`）。以 Mac 试聊为例，终端把消息交给本机节点；节点从本地记录构建上下文，直接调用模型 API，并在工具执行完后保存结果。增配云同步或配对设备后，同一个角色还可以读取其他设备上的经历。

```mermaid
flowchart TB
    UI["Mac 终端试聊 / 使用 TypeScript SDK 的客户端"]
    subgraph Device["设备 A · animus-node"]
        API["Axum 本地 HTTP API"]
        RT["角色运行时"]
        Tools["QuickJS 沙箱与工具注册表"]
        DB[("SQLite 事件账本")]
        BG["后台任务：记忆整理、同步、备份"]
        API --> RT
        RT <--> DB
        RT --> Tools
        BG <--> DB
    end
    UI -->|"HTTP；SDK 也可订阅 SSE"| API
    RT <-->|"Responses API"| Model["模型服务"]
    BG -->|"整理记忆时调用"| Model
    Tools --> Files["本机工作目录"]
    Tools <-->|"可选 · Iroh P2P"| Peer["设备 B · 已配对的节点"]
    BG <-->|"可选 · 同步事件"| Worker["Cloudflare Worker"]
    Worker <--> D1[("D1 云端事件账本")]
```

**角色、设备和经历各有一个 ID。** `character_id` 区分角色及其记忆，`device_id` 标记事件来自哪台设备，`experience_id` 将一次经历中的输入、模型步骤和工具结果串起来。角色记忆可以跨设备同步，每台设备按自己的当前经历构建模型上下文。

## 流程图：收到一条消息后，节点怎么决定下一步？

```mermaid
flowchart TD
    A["收到角色消息"] --> B["取出该角色的运行时；首次加载时从 SQLite 重建上下文"]
    B --> C["沿用本设备的活跃经历，或创建新经历；记录用户输入"]
    C --> D["用当前上下文请求模型"]
    D --> E{"模型请求了工具吗？"}
    E -->|"没有"| F["记录本步模型输出，结束本轮并返回结果"]
    E -->|"有"| G["执行工具，收集结果或错误"]
    G --> H["将模型输出与工具结果一起写入 SQLite，更新上下文"]
    H --> I{"还有可用步数？"}
    I -->|"有"| D
    I -->|"达到 max_steps"| J["结束本轮；可能没有最终文本"]
```

工具可以读写文件、查询记忆或打开旧经历。对话之外，后台的 **Dreaming** 会读取尚未整理的事件，提炼用户的近期和长期记忆。配置云同步时，它先为该角色申请限时租约，避免多台设备同时整理同一份记忆。

## 时序图：让助手读文件，谁在什么时候执行？

以“读一下工作目录里的 README”为例。图中是 Mac 终端使用普通消息接口、模型请求一次工具的成功路径。使用流式接口的客户端还可以在执行期间收到文本增量和工具状态。

```mermaid
sequenceDiagram
    participant C as 终端客户端
    participant N as 本机角色运行时
    participant S as 本机 SQLite
    participant M as 模型服务
    participant T as 本机工具
    C->>N: POST /api/v1/characters/{id}/messages
    N->>S: 写入用户输入，必要时同时创建经历
    N->>M: 发送上下文和可用工具说明
    M-->>N: 请求调用 run_js
    N->>T: 在沙箱内调用文件读取工具
    T-->>N: 返回文件内容
    N->>S: 记录本步模型输出和工具结果
    N->>M: 带着读取结果继续推理
    M-->>N: 返回答复文本
    N->>S: 记录最终模型步骤
    N-->>C: 返回本轮结果，终端显示答复
```

## 时序图：换台设备后，怎么接上之前的经历？

设备 A 写下的记忆变更和经历目录走优先同步通道（`Priority`）；逐条输入、模型步骤和压缩检查点走明细通道（`Stream`）。因此，设备 B 可能已经知道某段经历存在，但还需要按需读取正文。下面以 B 调用 `experience.open` 为例。

```mermaid
sequenceDiagram
    participant B as 设备 B
    participant S as B 的 SQLite
    participant W as Worker 与 D1
    participant A as 来源设备 A
    B->>S: 按角色和经历 ID 读取本地明细
    S-->>B: 返回已缓存的事件
    opt 本地明细为空且已配置云同步
        B->>W: 请求该经历已上传的明细
        W-->>B: 返回云端已提交事件
        B->>S: 缓存拉取到的事件
    end
    opt 显式指定已配对且有读取权限的来源设备
        B->>A: 通过 Iroh 拉取已知位置之后的事件
        A-->>B: 返回最近的事件
        B->>B: 按事件 ID 去重，标记本次补入的临时事件
    end
    B->>B: 按请求的范围返回经历明细
```

D1 为已提交的事件分配云端序号。P2P 补到的尾部事件可以立即用于本次读取，结果中的 `provisional_event_ids` 会标出这些事件。如果两台设备基于同一旧版本修改记忆，云端会记录版本冲突，节点在同步后尝试生成解决方案并再次提交。

相关实现见[角色消息接口](node/src/network/routes_characters.rs)、[运行循环](node/src/runtime/engine.rs)、[按需读取经历](node/src/runtime/tools/memory.rs)、[节点后台任务](node/src/network/state.rs)和[云端账本](cloud/src/ledger.ts)。
