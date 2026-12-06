import { contextBridge, ipcRenderer, webUtils } from "electron";

contextBridge.exposeInMainWorld("animusDesktop", {
  apiUrl: process.env.ANIMUS_URL || "http://127.0.0.1:8787",
  platform: process.platform,
  listUserUiPlugins: () => ipcRenderer.invoke("animus:list-ui-plugins"),
  importUiPlugin: () => ipcRenderer.invoke("animus:import-ui-plugin"),
  removeUserUiPlugin: (id: string) => ipcRenderer.invoke("animus:remove-ui-plugin", id),
  pickFiles: () => ipcRenderer.invoke("animus:pick-files"),
  getPathForFile: (file: File) => webUtils.getPathForFile(file),
});
