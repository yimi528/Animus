# Animus 桌面客户端

在本机启动并配置好监听 `127.0.0.1:8787` 的 animus-node，创建至少一个角色。在本目录运行 `pnpm install --frozen-lockfile` 和 `pnpm start`。客户端会列出角色和最近经历；选择角色可以发送消息并查看流式回复。经历选择器用于阅读历史，节点决定新消息归属的经历。

窗口关闭后节点继续运行。模型密钥、角色和历史保存在节点。开发时可以在本目录单独运行 `pnpm run build` 编译共享的 TypeScript SDK。
