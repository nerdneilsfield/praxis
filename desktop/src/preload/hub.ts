import { contextBridge, ipcRenderer } from "electron";
import type { PraxisHubBridge, ProfileInput } from "../shared/types";

if (window.location.protocol === "file:") {
  const hubBridge: PraxisHubBridge = {
    getState: () => ipcRenderer.invoke("hub:getState"),
    saveProfile: (input: ProfileInput) =>
      ipcRenderer.invoke("hub:saveProfile", input),
    deleteProfile: (id: string) => ipcRenderer.invoke("hub:deleteProfile", id),
    connectProfile: (id: string) => ipcRenderer.invoke("hub:connectProfile", id),
    quickConnectLocal: (workspace?: string) =>
      ipcRenderer.invoke("hub:quickConnectLocal", workspace),
    refreshSshHosts: () => ipcRenderer.invoke("hub:refreshSshHosts"),
    pickDirectory: () => ipcRenderer.invoke("hub:pickDirectory"),
    pickBinary: () => ipcRenderer.invoke("hub:pickBinary"),
  };

  contextBridge.exposeInMainWorld("praxisHub", hubBridge);
}
