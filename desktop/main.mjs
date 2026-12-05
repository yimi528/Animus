import { app, BrowserWindow, ipcMain } from "electron";
import { fileURLToPath } from "node:url";
import { AnimusClient } from "./dist/sdk/client.js";

const client = new AnimusClient();
const page = new URL("./index.html", import.meta.url);
let window;
let activeTurn;

function handle(name, handler) {
  ipcMain.handle(name, (event, ...args) => {
    if (event.sender !== window?.webContents || event.senderFrame !== event.sender.mainFrame ||
        event.senderFrame.url !== page.href) throw new Error("Unexpected desktop page");
    return handler(...args);
  });
}

handle("characters", () => client.listCharacters());
handle("experiences", (id) => client.listExperiences(id));
handle("history", (id, experience) => client.getExperienceStream(id, experience));
handle("send", async (id, text) => {
  if (activeTurn) throw new Error("上一轮仍在进行中");
  const controller = new AbortController();
  activeTurn = controller;
  const contents = window.webContents;
  try {
    for await (const event of client.streamMessage(id, text, controller.signal)) {
      if (event.type === "error") throw new Error(event.message);
      if (event.type === "delta" && event.field === "message" && !contents.isDestroyed())
        contents.send("message-delta", event.delta);
      if (event.type === "turn_completed") return event.final_message;
    }
    throw new Error("节点在回复完成前断开了连接");
  } finally {
    activeTurn = undefined;
  }
});

function openWindow() {
  window = new BrowserWindow({
    width: 880, height: 680, minWidth: 450, minHeight: 440,
    webPreferences: {
      preload: fileURLToPath(new URL("./preload.cjs", import.meta.url)),
      contextIsolation: true, sandbox: true, nodeIntegration: false,
    },
  });
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", (event) => event.preventDefault());
  window.on("closed", () => { activeTurn?.abort(); window = undefined; });
  window.loadURL(page.href);
}

app.whenReady().then(openWindow);
app.on("activate", () => { if (!window) openWindow(); });
app.on("window-all-closed", () => { if (process.platform !== "darwin") app.quit(); });
