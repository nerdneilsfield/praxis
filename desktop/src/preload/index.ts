import { contextBridge, ipcRenderer, webUtils } from "electron";
import { desktopBridgeCapabilities } from "../shared/capabilities";
import type {
  DesktopBusyState,
  DesktopOpenOptions,
  DesktopProfileKind,
  DesktopRect,
  DesktopSettings,
  DesktopShortcutAction,
  PraxisDesktopBridge,
} from "../shared/types";

interface EncodedProfileMeta {
  id: string;
  name: string;
  kind: DesktopProfileKind;
  sshHost?: string;
}

function decodeBase64UrlUtf8(input: string): string {
  const base64 = input.replace(/-/g, "+").replace(/_/g, "/");
  const padLen = (4 - (base64.length % 4)) % 4;
  const bin = atob(base64 + "=".repeat(padLen));
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) {
    bytes[i] = bin.charCodeAt(i);
  }
  return new TextDecoder("utf-8").decode(bytes);
}

function readProfileMetaFromArgv(): EncodedProfileMeta {
  const prefix = "--praxis-profile=";
  const arg = process.argv.find((item) => item.startsWith(prefix));
  if (!arg) {
    return { id: "", name: "Praxis", kind: "direct" };
  }
  try {
    const raw = decodeBase64UrlUtf8(arg.slice(prefix.length));
    const parsed = JSON.parse(raw) as Partial<EncodedProfileMeta>;
    const kind: DesktopProfileKind =
      parsed.kind === "local" ||
      parsed.kind === "ssh" ||
      parsed.kind === "direct" ||
      parsed.kind === "relay"
        ? parsed.kind
        : "direct";
    return {
      id: typeof parsed.id === "string" ? parsed.id : "",
      name: typeof parsed.name === "string" ? parsed.name : "Praxis",
      kind,
      sshHost:
        typeof parsed.sshHost === "string" && parsed.sshHost.length > 0
          ? parsed.sshHost
          : undefined,
    };
  } catch {
    return { id: "", name: "Praxis", kind: "direct" };
  }
}

let latestProfileName: string | null = null;
const profileNameListeners = new Set<(name: string) => void>();
ipcRenderer.on("desktop:profile-name", (_event, name: unknown) => {
  if (typeof name !== "string" || !name) return;
  latestProfileName = name;
  for (const listener of profileNameListeners) {
    listener(name);
  }
});

const meta = readProfileMetaFromArgv();
const capabilities = desktopBridgeCapabilities(meta.kind, process.platform);

const bridge: PraxisDesktopBridge = {
  isDesktop: true,
  platform: process.platform,
  profileId: meta.id,
  profileName: meta.name,
  profileKind: meta.kind,
  sshHost: meta.sshHost,
  ...capabilities,
  openHub: () => ipcRenderer.invoke("desktop:openHub"),
  closeWindow: () => ipcRenderer.invoke("desktop:closeWindow"),
  setBadgeCount: (count: number) => {
    ipcRenderer.send("desktop:setBadgeCount", count);
  },
  setBusyState: (state: DesktopBusyState) => {
    ipcRenderer.send("desktop:setBusyState", state);
  },
  notify: (payload: { title: string; body: string; sessionId?: string }) => {
    ipcRenderer.send("desktop:notify", payload);
  },
  pickDirectory: () => ipcRenderer.invoke("desktop:pickDirectory"),
  revealInFolder: (targetPath: string) =>
    ipcRenderer.invoke("desktop:revealInFolder", targetPath),
  openInEditor: (targetPath: string, opts?: DesktopOpenOptions) =>
    ipcRenderer.invoke("desktop:openInEditor", targetPath, opts),
  openInTerminal: (targetPath: string) =>
    ipcRenderer.invoke("desktop:openInTerminal", targetPath),
  getPathForFile: (file: File): string | null => {
    try {
      return webUtils.getPathForFile(file) || null;
    } catch {
      return null;
    }
  },
  readClipboard: () => ipcRenderer.invoke("desktop:readClipboard"),
  writeClipboardText: (text: string) =>
    ipcRenderer.invoke("desktop:writeClipboardText", text),
  listProfiles: () => ipcRenderer.invoke("desktop:listProfiles"),
  openProfileWindow: (profileId: string) =>
    ipcRenderer.invoke("desktop:openProfileWindow", profileId),
  hibernateProfileWindow: (profileId: string) =>
    ipcRenderer.invoke("desktop:hibernateProfileWindow", profileId),
  browserOpen: (url: string, bounds: DesktopRect) =>
    ipcRenderer.invoke("desktop:browserOpen", url, bounds),
  browserSetBounds: (bounds: DesktopRect) =>
    ipcRenderer.invoke("desktop:browserSetBounds", bounds),
  browserHide: () => ipcRenderer.invoke("desktop:browserHide"),
  browserNavigate: (url: string) =>
    ipcRenderer.invoke("desktop:browserNavigate", url),
  browserBack: () => ipcRenderer.invoke("desktop:browserBack"),
  browserForward: () => ipcRenderer.invoke("desktop:browserForward"),
  browserReload: () => ipcRenderer.invoke("desktop:browserReload"),
  browserCaptureScreenshot: () =>
    ipcRenderer.invoke("desktop:browserCaptureScreenshot"),
  browserGetConsoleErrors: () =>
    ipcRenderer.invoke("desktop:browserGetConsoleErrors"),
  browserClearConsoleErrors: () =>
    ipcRenderer.invoke("desktop:browserClearConsoleErrors"),
  getGatewayDiagnostics: () =>
    ipcRenderer.invoke("desktop:getGatewayDiagnostics"),
  restartGateway: () => ipcRenderer.invoke("desktop:restartGateway"),
  getSettings: () => ipcRenderer.invoke("desktop:getSettings"),
  updateSettings: (patch: Partial<DesktopSettings>) =>
    ipcRenderer.invoke("desktop:updateSettings", patch),
  markReady: () => {
    ipcRenderer.send("desktop:ready");
  },
  onAction: (listener: (action: DesktopShortcutAction) => void) => {
    const handler = (
      _event: Electron.IpcRendererEvent,
      action: DesktopShortcutAction,
    ) => {
      listener(action);
    };
    ipcRenderer.on("desktop:action", handler);
    return () => {
      ipcRenderer.removeListener("desktop:action", handler);
    };
  },
  onProfileNameChanged: (listener: (name: string) => void) => {
    profileNameListeners.add(listener);
    if (latestProfileName) {
      listener(latestProfileName);
    }
    return () => {
      profileNameListeners.delete(listener);
    };
  },
};

if (window.origin !== "null") {
  contextBridge.exposeInMainWorld("praxisDesktop", bridge);
}
