import { contextBridge, ipcRenderer } from "electron";
import type {
  DesktopProfileKind,
  DesktopShortcutAction,
  PraxisDesktopBridge,
} from "../shared/types";

interface EncodedProfileMeta {
  id: string;
  name: string;
  kind: DesktopProfileKind;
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
      parsed.kind === "local" || parsed.kind === "ssh" || parsed.kind === "direct"
        ? parsed.kind
        : "direct";
    return {
      id: typeof parsed.id === "string" ? parsed.id : "",
      name: typeof parsed.name === "string" ? parsed.name : "Praxis",
      kind,
    };
  } catch {
    return { id: "", name: "Praxis", kind: "direct" };
  }
}

const meta = readProfileMetaFromArgv();

const bridge: PraxisDesktopBridge = {
  isDesktop: true,
  platform: process.platform,
  profileId: meta.id,
  profileName: meta.name,
  profileKind: meta.kind,
  openHub: () => ipcRenderer.invoke("desktop:openHub"),
  closeWindow: () => ipcRenderer.invoke("desktop:closeWindow"),
  setBadgeCount: (count: number) => {
    ipcRenderer.send("desktop:setBadgeCount", count);
  },
  notify: (payload: { title: string; body: string; sessionId?: string }) => {
    ipcRenderer.send("desktop:notify", payload);
  },
  pickDirectory: () => ipcRenderer.invoke("desktop:pickDirectory"),
  revealInFolder: (targetPath: string) =>
    ipcRenderer.invoke("desktop:revealInFolder", targetPath),
  openInEditor: (targetPath: string) =>
    ipcRenderer.invoke("desktop:openInEditor", targetPath),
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
};

if (window.origin !== "null") {
  contextBridge.exposeInMainWorld("praxisDesktop", bridge);
}
