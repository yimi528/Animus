import { app, BrowserWindow, dialog, ipcMain, nativeImage } from "electron";
import { ChildProcess, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";

const DEFAULT_API_URL = process.env.ANIMUS_URL || "http://127.0.0.1:8787";
let nodeProcess: ChildProcess | null = null;

interface DiskUiPluginPack {
  id: string;
  name: string;
  description?: string;
  author?: string;
  version?: string;
  styleCss?: string;
  widgetCode?: string;
}

function uiPluginsRoot(): string {
  const dir = path.join(app.getPath("userData"), "ui-plugins");
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

function sanitizePluginId(raw: string): string {
  return raw.replace(/[^a-zA-Z0-9_-]/g, "").slice(0, 64);
}

function loadDiskUiPlugins(): DiskUiPluginPack[] {
  const root = uiPluginsRoot();
  const out: DiskUiPluginPack[] = [];
  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const dir = path.join(root, entry.name);
    const manifestPath = path.join(dir, "manifest.json");
    if (!fs.existsSync(manifestPath)) continue;
    try {
      const raw = JSON.parse(fs.readFileSync(manifestPath, "utf-8")) as Record<string, unknown>;
      const id = sanitizePluginId(String(raw.id || entry.name));
      const name = String(raw.name || id).trim();
      if (!id || !name) continue;
      const cssFile = typeof raw.style === "string" ? raw.style : "style.css";
      const widgetFile = typeof raw.widget === "string" ? raw.widget : "widget.js";
      const cssPath = path.join(dir, path.basename(cssFile));
      const widgetPath = path.join(dir, path.basename(widgetFile));
      out.push({
        id,
        name,
        description: typeof raw.description === "string" ? raw.description : undefined,
        author: typeof raw.author === "string" ? raw.author : undefined,
        version: typeof raw.version === "string" ? raw.version : undefined,
        styleCss: fs.existsSync(cssPath) ? fs.readFileSync(cssPath, "utf-8") : undefined,
        widgetCode: fs.existsSync(widgetPath) ? fs.readFileSync(widgetPath, "utf-8") : undefined,
      });
    } catch {
      // Skip malformed plugin directories gracefully
    }
  }
  return out;
}

function registerUiPluginIpc(): void {
  ipcMain.handle("animus:list-ui-plugins", () => loadDiskUiPlugins());

  ipcMain.handle("animus:import-ui-plugin", async () => {
    const picked = await dialog.showOpenDialog({
      properties: ["openDirectory"],
      title: "Select Animus UI Plugin Folder (containing manifest.json)",
    });
    if (picked.canceled || picked.filePaths.length === 0) {
      return { cancelled: true, plugins: loadDiskUiPlugins() };
    }
    const srcDir = picked.filePaths[0]!;
    const manifestPath = path.join(srcDir, "manifest.json");
    if (!fs.existsSync(manifestPath)) {
      throw new Error("Selected folder does not contain manifest.json");
    }
    const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf-8")) as Record<string, unknown>;
    const id = sanitizePluginId(String(manifest.id || path.basename(srcDir)));
    if (!id) {
      throw new Error("Invalid plugin id in manifest.json");
    }
    const destDir = path.join(uiPluginsRoot(), id);
    fs.rmSync(destDir, { recursive: true, force: true });
    fs.cpSync(srcDir, destDir, { recursive: true });
    return { cancelled: false, importedId: id, plugins: loadDiskUiPlugins() };
  });

  ipcMain.handle("animus:remove-ui-plugin", (_evt, rawId: string) => {
    const id = sanitizePluginId(String(rawId || ""));
    if (id) {
      fs.rmSync(path.join(uiPluginsRoot(), id), { recursive: true, force: true });
    }
    return loadDiskUiPlugins();
  });

  ipcMain.handle("animus:pick-files", async () => {
    const props: Array<"openFile" | "openDirectory" | "multiSelections"> =
      process.platform === "darwin"
        ? ["openFile", "openDirectory", "multiSelections"]
        : ["openFile", "multiSelections"];
    const picked = await dialog.showOpenDialog({
      properties: props,
      title: "Attach files",
    });
    if (picked.canceled) {
      return [];
    }
    return picked.filePaths;
  });
}

function checkHealth(url: string): Promise<boolean> {
  return new Promise((resolve) => {
    const req = http.get(`${url}/health`, { timeout: 1200 }, (res) => {
      res.resume();
      resolve(res.statusCode === 200);
    });
    req.on("error", () => resolve(false));
    req.on("timeout", () => {
      req.destroy();
      resolve(false);
    });
  });
}

function findLocalNodeBinary(): string | null {
  const repoRoot = path.resolve(__dirname, "../..");
  const exe = process.platform === "win32" ? "animus-node.exe" : "animus-node";
  const candidates = [
    path.join(process.resourcesPath, exe),
    path.join(repoRoot, "node/target/release", exe),
    path.join(repoRoot, "node/target/debug", exe),
  ];
  for (const p of candidates) {
    if (fs.existsSync(p)) return p;
  }
  return null;
}

async function ensureLocalNode(): Promise<void> {
  if (await checkHealth(DEFAULT_API_URL)) {
    return;
  }
  const binary = findLocalNodeBinary();
  if (!binary) {
    return;
  }
  nodeProcess = spawn(binary, [], {
    env: { ...process.env },
    stdio: "ignore",
  });
  for (let i = 0; i < 20; i++) {
    await new Promise((r) => setTimeout(r, 150));
    if (await checkHealth(DEFAULT_API_URL)) {
      return;
    }
  }
}

function resolveAppIconPath(): string | null {
  const candidate = path.resolve(__dirname, "../assets/icon.png");
  return fs.existsSync(candidate) ? candidate : null;
}

function createWindow(): void {
  const iconPath = resolveAppIconPath();
  const win = new BrowserWindow({
    width: 1180,
    height: 760,
    minWidth: 880,
    minHeight: 560,
    title: "Animus",
    ...(iconPath ? { icon: iconPath } : {}),
    titleBarStyle: process.platform === "darwin" ? "hiddenInset" : "default",
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });

  const devUrl = process.env.VITE_DEV_SERVER_URL;
  if (devUrl) {
    void win.loadURL(devUrl);
  } else {
    void win.loadFile(path.join(__dirname, "../dist/index.html"));
  }
}

app.setName("Animus");

app.whenReady().then(async () => {
  const iconPath = resolveAppIconPath();
  if (process.platform === "darwin" && iconPath && app.dock) {
    const img = nativeImage.createFromPath(iconPath);
    if (!img.isEmpty()) {
      app.dock.setIcon(img);
    }
  }
  registerUiPluginIpc();
  await ensureLocalNode();
  createWindow();

  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) {
      createWindow();
    }
  });
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") {
    app.quit();
  }
});

app.on("before-quit", () => {
  if (nodeProcess && !nodeProcess.killed) {
    nodeProcess.kill("SIGINT");
    nodeProcess = null;
  }
});
