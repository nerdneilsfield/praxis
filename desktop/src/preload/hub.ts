import { contextBridge, ipcRenderer } from "electron";
import type {
  DesktopSettings,
  HubConnectOptions,
  HubRelayInviteInput,
  PraxisHubBridge,
  ProfileInput,
} from "../shared/types";

if (window.location.protocol === "file:") {
  const hubBridge: PraxisHubBridge = {
    getState: () => ipcRenderer.invoke("hub:getState"),
    saveProfile: (input: ProfileInput) =>
      ipcRenderer.invoke("hub:saveProfile", input),
    deleteProfile: (id: string) => ipcRenderer.invoke("hub:deleteProfile", id),
    connectProfile: (id: string, opts?: HubConnectOptions) =>
      ipcRenderer.invoke("hub:connectProfile", id, opts),
    quickConnectLocal: (workspace?: string, opts?: HubConnectOptions) =>
      ipcRenderer.invoke("hub:quickConnectLocal", workspace, opts),
    focusProfileWindow: (id: string) =>
      ipcRenderer.invoke("hub:focusProfileWindow", id),
    hibernateProfileWindow: (id: string) =>
      ipcRenderer.invoke("hub:hibernateProfileWindow", id),
    refreshSshHosts: () => ipcRenderer.invoke("hub:refreshSshHosts"),
    pickDirectory: () => ipcRenderer.invoke("hub:pickDirectory"),
    pickBinary: () => ipcRenderer.invoke("hub:pickBinary"),
    getSettings: () => ipcRenderer.invoke("hub:getSettings"),
    updateSettings: (patch: Partial<DesktopSettings>) =>
      ipcRenderer.invoke("hub:updateSettings", patch),
    openRelayInvite: (input: HubRelayInviteInput) =>
      ipcRenderer.invoke("hub:openRelayInvite", input),
    tileProfileWindows: (leftId?: string, rightId?: string) =>
      ipcRenderer.invoke("hub:tileProfileWindows", leftId, rightId),
  };

  contextBridge.exposeInMainWorld("praxisHub", hubBridge);
}
