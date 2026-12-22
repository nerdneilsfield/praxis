import { spawn } from "node:child_process";
import os from "node:os";
import path from "node:path";
import type {
  IpcMainEvent,
  IpcMainInvokeEvent,
} from "electron";
import type { ProfileInput } from "../shared/types";
import type { ProfileStore } from "./profiles";
import { readSshConfig } from "./sshConfig";
import type { DesktopWindowManager, WindowContext } from "./window";

function getElectron(): typeof import("electron") {
  // Lazy-load so pure helper functions remain unit-testable under Bun.
  return require("electron") as typeof import("electron");
}

export const LOCAL_ONLY_ERROR = "仅本机连接支持本地文件操作";
export const EDITOR_ALLOWLIST = ["cursor", "code", "zed"] as const;

export function assertLocalFileAccess(context: WindowContext): {
  ok: boolean;
  error?: string;
} {
  if (context.mode !== "profile" || context.profile.kind !== "local") {
    return { ok: false, error: LOCAL_ONLY_ERROR };
  }
  return { ok: true };
}

export function isHubSenderFrameUrl(url: string | undefined): boolean {
  return typeof url === "string" && url.startsWith("file://");
}

function trySpawnEditor(
  editorCmd: string,
  targetPath: string,
): Promise<boolean> {
  return new Promise((resolve) => {
    try {
      const child = spawn(editorCmd, [targetPath], {
        detached: true,
        stdio: "ignore",
        windowsHide: true,
      });
      let settled = false;
      const done = (ok: boolean) => {
        if (settled) return;
        settled = true;
        resolve(ok);
      };
      child.once("error", () => done(false));
      child.once("spawn", () => {
        child.unref();
        done(true);
      });
    } catch {
      resolve(false);
    }
  });
}

export function resolveExternalPath(
  rawPath: string,
  homeDir: string = os.homedir(),
): string {
  const trimmed = rawPath.trim();
  if (trimmed === "~") {
    return path.resolve(homeDir);
  }
  if (trimmed.startsWith("~/") || trimmed.startsWith("~\\")) {
    return path.resolve(homeDir, trimmed.slice(2));
  }
  return path.resolve(trimmed);
}

export async function openPathInAllowlistedEditor(
  targetPath: string,
  spawner: (cmd: string, filePath: string) => Promise<boolean> = trySpawnEditor,
  revealFallback: (filePath: string) => void = (p) =>
    getElectron().shell.showItemInFolder(p),
): Promise<{ ok: boolean; error?: string }> {
  const trimmed = targetPath.trim();
  if (!trimmed) {
    return { ok: false, error: "路径不能为空" };
  }
  const resolved = resolveExternalPath(trimmed);

  for (const editor of EDITOR_ALLOWLIST) {
    if (await spawner(editor, resolved)) {
      return { ok: true };
    }
  }

  // Fallback strictly to revealing in folder — never call shell.openPath.
  revealFallback(resolved);
  return { ok: true };
}

export function registerIpcHandlers(
  store: ProfileStore,
  winMgr: DesktopWindowManager,
): void {
  const { app, dialog, ipcMain, Notification, shell } = getElectron();
  const assertHubCaller = (event: IpcMainInvokeEvent): void => {
    const mainWin = winMgr.getMainWindow();
    if (
      !mainWin ||
      event.sender !== mainWin.webContents ||
      winMgr.getContext().mode !== "hub" ||
      !isHubSenderFrameUrl(event.senderFrame?.url)
    ) {
      throw new Error("未授权的 Hub IPC 调用");
    }
  };

  const isMainProfileSender = (
    event: IpcMainInvokeEvent | IpcMainEvent,
  ): boolean => {
    const mainWin = winMgr.getMainWindow();
    const context = winMgr.getContext();
    return Boolean(
      mainWin &&
        context.mode === "profile" &&
        event.sender === mainWin.webContents &&
        event.senderFrame === mainWin.webContents.mainFrame &&
        event.senderFrame?.origin === context.origin,
    );
  };

  // --- Hub-only IPC ---
  ipcMain.handle("hub:getState", (event) => {
    assertHubCaller(event);
    const safeStatus = store.getSafeStorageStatus();
    return {
      platform: process.platform,
      profiles: store.listProfiles(),
      sshHosts: readSshConfig(),
      safeStorageAvailable: safeStatus.available,
      safeStorageWarning: safeStatus.warning,
      lastError: winMgr.getLastError(),
    };
  });

  ipcMain.handle("hub:saveProfile", (event, input: ProfileInput) => {
    assertHubCaller(event);
    try {
      const profile = store.saveProfile(input);
      return { ok: true, profile };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  });

  ipcMain.handle("hub:deleteProfile", (event, id: string) => {
    assertHubCaller(event);
    try {
      const deleted = store.deleteProfile(id);
      return deleted
        ? { ok: true }
        : { ok: false, error: "未找到要删除的连接配置" };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  });

  ipcMain.handle("hub:connectProfile", async (event, id: string) => {
    assertHubCaller(event);
    return winMgr.connectProfile(id);
  });

  ipcMain.handle(
    "hub:quickConnectLocal",
    async (event, workspace?: string) => {
      assertHubCaller(event);
      return winMgr.quickConnectLocal(workspace);
    },
  );

  ipcMain.handle("hub:refreshSshHosts", (event) => {
    assertHubCaller(event);
    return readSshConfig();
  });

  ipcMain.handle("hub:pickDirectory", async (event) => {
    assertHubCaller(event);
    const win = winMgr.getMainWindow();
    if (!win) return null;
    const result = await dialog.showOpenDialog(win, {
      properties: ["openDirectory", "createDirectory"],
    });
    return result.canceled ? null : (result.filePaths[0] ?? null);
  });

  ipcMain.handle("hub:pickBinary", async (event) => {
    assertHubCaller(event);
    const win = winMgr.getMainWindow();
    if (!win) return null;
    const result = await dialog.showOpenDialog(win, {
      properties: ["openFile"],
    });
    return result.canceled ? null : (result.filePaths[0] ?? null);
  });

  // --- Workbench Desktop Bridge IPC ---
  ipcMain.handle("desktop:openHub", async (event) => {
    if (!isMainProfileSender(event)) return;
    await winMgr.openHub();
  });

  ipcMain.handle("desktop:closeWindow", async (event) => {
    if (!isMainProfileSender(event)) return;
    await winMgr.closeMainWindow();
  });

  ipcMain.on("desktop:setBadgeCount", (event, rawCount: unknown) => {
    if (!isMainProfileSender(event)) return;
    const count =
      typeof rawCount === "number" && Number.isFinite(rawCount)
        ? Math.max(0, Math.floor(rawCount))
        : 0;
    app.setBadgeCount(count);
  });

  ipcMain.on(
    "desktop:notify",
    (
      event,
      payload: { title?: unknown; body?: unknown; sessionId?: unknown },
    ) => {
      if (!isMainProfileSender(event)) return;
      if (!Notification.isSupported()) return;

      const title =
        typeof payload?.title === "string" && payload.title.trim()
          ? payload.title
          : "Praxis";
      const body = typeof payload?.body === "string" ? payload.body : "";
      const sessionId =
        typeof payload?.sessionId === "string" && payload.sessionId.trim()
          ? payload.sessionId.trim()
          : undefined;

      const notification = new Notification({ title, body });
      notification.on("click", () => {
        const win = winMgr.getMainWindow();
        if (win) {
          if (win.isMinimized()) win.restore();
          win.show();
          win.focus();
        }
        if (sessionId) {
          winMgr.sendAction({ type: "focus-session", sessionId });
        }
      });
      notification.show();
    },
  );

  ipcMain.handle("desktop:pickDirectory", async (event) => {
    if (!isMainProfileSender(event)) return null;
    if (!assertLocalFileAccess(winMgr.getContext()).ok) {
      return null;
    }
    const win = winMgr.getMainWindow();
    if (!win) return null;
    const result = await dialog.showOpenDialog(win, {
      properties: ["openDirectory", "createDirectory"],
    });
    return result.canceled ? null : (result.filePaths[0] ?? null);
  });

  ipcMain.handle("desktop:revealInFolder", (event, rawPath: unknown) => {
    if (!isMainProfileSender(event)) {
      return { ok: false, error: LOCAL_ONLY_ERROR };
    }
    const check = assertLocalFileAccess(winMgr.getContext());
    if (!check.ok) return check;
    if (typeof rawPath !== "string" || !rawPath.trim()) {
      return { ok: false, error: "路径不能为空" };
    }
    shell.showItemInFolder(resolveExternalPath(rawPath));
    return { ok: true };
  });

  ipcMain.handle("desktop:openInEditor", async (event, rawPath: unknown) => {
    if (!isMainProfileSender(event)) {
      return { ok: false, error: LOCAL_ONLY_ERROR };
    }
    const check = assertLocalFileAccess(winMgr.getContext());
    if (!check.ok) return check;
    if (typeof rawPath !== "string" || !rawPath.trim()) {
      return { ok: false, error: "路径不能为空" };
    }
    return openPathInAllowlistedEditor(rawPath);
  });
}
