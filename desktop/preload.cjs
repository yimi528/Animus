const { contextBridge, ipcRenderer } = require("electron");

contextBridge.exposeInMainWorld("animus", {
  characters: () => ipcRenderer.invoke("characters"),
  experiences: (id) => ipcRenderer.invoke("experiences", id),
  history: (id, experience) => ipcRenderer.invoke("history", id, experience),
  send: (id, text) => ipcRenderer.invoke("send", id, text),
  onDelta: (callback) => { ipcRenderer.on("message-delta", (_event, text) => callback(text)); },
});
