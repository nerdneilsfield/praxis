import { statSync } from "node:fs";
import path from "node:path";
import { iconPath } from "./window";
import { spawn } from "node:child_process";
import type { IpcMainEvent, IpcMainInvokeEvent } from "electron";
import type {
  DesktopBusySessionSummary,
  DesktopOpenOptions,
  DesktopRect,
  DesktopSettings,
  HubConnectOptions,
  HubRelayInviteInput,
  ProfileInput,
} from "../shared/types";
import type { ProfileStore } from "./profiles";
import type { SettingsStore } from "./settings";
import { readSshConfig } from "./sshConfig";
import {
  detectEditors,
  detectTerminals,
  openInExternalTerminal,
  openPathInEditor,
  resolveExternalPath,
} from "./tools";
import type {
  DesktopWindowManager,
  ProfileWindowEntry,
  WindowContext,
} from "./window";

function getElectron(): typeof import("electron") {
  // Lazy-load so pure helper functions remain unit-testable under Bun.
  return require("electron") as typeof import("electron");
}

export const LOCAL_ONLY_ERROR = "仅本机连接支持本地文件操作";
export const EDITOR_ALLOWLIST = ["cursor", "code", "zed"] as const;

export { resolveExternalPath };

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

function parseRect(raw: unknown): DesktopRect | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  if (
    typeof obj.x !== "number" ||
    !Number.isFinite(obj.x) ||
    typeof obj.y !== "number" ||
    !Number.isFinite(obj.y) ||
    typeof obj.width !== "number" ||
    !Number.isFinite(obj.width) ||
    typeof obj.height !== "number" ||
    !Number.isFinite(obj.height)
  ) {
    return null;
  }
  return {
    x: obj.x,
    y: obj.y,
    width: obj.width,
    height: obj.height,
  };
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

export function localDragFile(raw: unknown): string {
  if (typeof raw !== "string" || !(path.isAbsolute(raw) || raw.startsWith("~/"))) {
    throw new Error("拖出文件需要完整的本地路径");
  }
  const file = raw.startsWith("~/") ? resolveExternalPath(raw) : raw;
  if (!statSync(file).isFile()) throw new Error("只能拖出文件");
  return file;
}

export function registerIpcHandlers(
  store: ProfileStore,
  settingsStore: SettingsStore,
  winMgr: DesktopWindowManager,
  onSettingsUpdated?: (
    settings: DesktopSettings,
    patch?: Partial<DesktopSettings>,
  ) => void,
): void {
  const { clipboard, dialog, ipcMain, nativeImage, Notification, shell } =
    getElectron();

  const applyUpdatedSettings = (
    patch: Partial<DesktopSettings>,
  ): DesktopSettings => {
    const prevSettings = settingsStore.getSettings();
    const updated = settingsStore.updateSettings(patch);
    try {
      onSettingsUpdated?.(updated, patch);
    } catch (err) {
      if (patch.globalShortcut !== undefined) {
        let rolledBack = updated;
        try {
          rolledBack = settingsStore.updateSettings({
            globalShortcut: prevSettings.globalShortcut,
          });
        } catch {
          // Ignore rollback persistence errors and rethrow the original error.
        }
        try {
          onSettingsUpdated?.(rolledBack, {});
        } catch {
          // Ignore effect sync failures during rollback.
        }
      }
      throw err;
    }
    return updated;
  };

  const assertHubCaller = (event: IpcMainInvokeEvent): void => {
    if (
      !winMgr.isHubWebContents(event.sender) ||
      !isHubSenderFrameUrl(event.senderFrame?.url)
    ) {
      throw new Error("未授权的 Hub IPC 调用");
    }
  };

  const resolveProfileEntry = (
    event: IpcMainInvokeEvent | IpcMainEvent,
  ): ProfileWindowEntry | null => {
    const entry = winMgr.findEntryByWebContents(event.sender);
    if (
      !entry ||
      event.senderFrame !== entry.window.webContents.mainFrame ||
      event.senderFrame?.origin !== entry.origin
    ) {
      return null;
    }
    return entry;
  };

  // --- Hub-only IPC ---
  ipcMain.handle("hub:getState", (event) => {
    assertHubCaller(event);
    const safeStatus = store.getSafeStorageStatus();
    return {
      platform: process.platform,
      profiles: store.listProfiles(),
      activeProfileIds: winMgr.getActiveProfileIds(),
      hibernatedProfileIds: winMgr.getHibernatedProfileIds(),
      profileMemoryMb: winMgr.getProfileMemoryMap(true),
      sshHosts: readSshConfig(),
      safeStorageAvailable: safeStatus.available,
      safeStorageWarning: safeStatus.warning,
      settings: settingsStore.getSettings(),
      editors: detectEditors(),
      terminals: detectTerminals(),
      lastError: winMgr.getLastError(),
    };
  });

  ipcMain.handle("hub:saveProfile", async (event, input: ProfileInput) => {
    assertHubCaller(event);
    try {
      const confirmation = winMgr.confirmProfileSave(input);
      if (!confirmation.ok) {
        return { ok: false, error: confirmation.error };
      }
      const profile = store.saveProfile(input);
      const applyError = await winMgr.handleProfileSaved(profile, true, input.clearToken);
      if (applyError) {
        return { ok: false, error: applyError, profile: store.getProfileForConnect(profile.id) };
      }
      return { ok: true, profile };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  });

  ipcMain.handle("hub:deleteProfile", async (event, id: string) => {
    assertHubCaller(event);
    try {
      const confirmation = winMgr.confirmProfileDelete(id);
      if (!confirmation.ok) {
        return { ok: false, error: confirmation.error };
      }
      const deleted = store.deleteProfile(id);
      if (deleted) {
        await winMgr.handleProfileDeleted(id);
        return { ok: true };
      }
      return { ok: false, error: "未找到要删除的连接配置" };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  });

  ipcMain.handle(
    "hub:connectProfile",
    async (event, id: string, opts?: HubConnectOptions) => {
      assertHubCaller(event);
      return winMgr.connectProfile(id, opts);
    },
  );

  ipcMain.handle(
    "hub:quickConnectLocal",
    async (event, workspace?: string, opts?: HubConnectOptions) => {
      assertHubCaller(event);
      return winMgr.quickConnectLocal(workspace, opts);
    },
  );

  ipcMain.handle("hub:focusProfileWindow", (event, id: string) => {
    assertHubCaller(event);
    return winMgr.focusProfileWindow(id);
  });

  ipcMain.handle("hub:hibernateProfileWindow", (event, id: unknown) => {
    assertHubCaller(event);
    if (typeof id !== "string" || !id.trim()) {
      return { ok: false, error: "无效的主机 ID" };
    }
    return winMgr.hibernateProfileWindow(id.trim());
  });

  ipcMain.handle("hub:openRelayInvite", async (event, input: HubRelayInviteInput) => {
    assertHubCaller(event);
    const url = typeof input?.url === "string" ? input.url : "";
    const name = typeof input?.name === "string" ? input.name : undefined;
    const profileId =
      typeof input?.profileId === "string" ? input.profileId.trim() : "";
    if (!profileId) {
      return { ok: false, error: "打开 Relay 邀请前需要先选择或保存 Relay 主机" };
    }
    return winMgr.openRelayInvite({ url, name, profileId });
  });

  ipcMain.handle(
    "hub:tileProfileWindows",
    (event, leftId?: unknown, rightId?: unknown) => {
      assertHubCaller(event);
      const left = typeof leftId === "string" && leftId.trim() ? leftId.trim() : undefined;
      const right = typeof rightId === "string" && rightId.trim() ? rightId.trim() : undefined;
      return winMgr.tileProfileWindows(left, right);
    },
  );

  ipcMain.handle("hub:refreshSshHosts", (event) => {
    assertHubCaller(event);
    return readSshConfig();
  });

  ipcMain.handle("hub:pickDirectory", async (event) => {
    assertHubCaller(event);
    const win = winMgr.getHubWindow();
    if (!win) return null;
    const result = await dialog.showOpenDialog(win, {
      properties: ["openDirectory", "createDirectory"],
    });
    return result.canceled ? null : (result.filePaths[0] ?? null);
  });

  ipcMain.handle("hub:pickBinary", async (event) => {
    assertHubCaller(event);
    const win = winMgr.getHubWindow();
    if (!win) return null;
    const result = await dialog.showOpenDialog(win, {
      properties: ["openFile"],
    });
    return result.canceled ? null : (result.filePaths[0] ?? null);
  });

  ipcMain.handle("hub:getSettings", (event) => {
    assertHubCaller(event);
    return {
      settings: settingsStore.getSettings(),
      editors: detectEditors(),
      terminals: detectTerminals(),
    };
  });

  ipcMain.handle(
    "hub:updateSettings",
    (event, patch: Partial<DesktopSettings>) => {
      assertHubCaller(event);
      return applyUpdatedSettings(patch);
    },
  );

  // --- Workbench Desktop Bridge IPC ---
  ipcMain.on("desktop:ready", (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    winMgr.markProfileRendererReady(entry.profile.id);
  });
  ipcMain.handle("desktop:openHub", async (event) => {
    if (!resolveProfileEntry(event)) return;
    await winMgr.openHub();
  });

  ipcMain.handle("desktop:closeWindow", async (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry || entry.window.isDestroyed()) return;
    entry.window.close();
  });

  ipcMain.on("desktop:setBadgeCount", (event, rawCount: unknown) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    const count =
      typeof rawCount === "number" && Number.isFinite(rawCount)
        ? Math.max(0, Math.floor(rawCount))
        : 0;
    winMgr.updateBusyState(entry.profile.id, {
      ...entry.busyState,
      decisionCount: count,
    });
  });

  ipcMain.on("desktop:setBusyState", (event, rawState: unknown) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    const obj =
      rawState && typeof rawState === "object"
        ? (rawState as Record<string, unknown>)
        : {};
    const busyCount =
      typeof obj.busyCount === "number" && Number.isFinite(obj.busyCount)
        ? Math.max(0, Math.floor(obj.busyCount))
        : 0;
    const decisionCount =
      typeof obj.decisionCount === "number" &&
      Number.isFinite(obj.decisionCount)
        ? Math.max(0, Math.floor(obj.decisionCount))
        : 0;
    const hasUnsavedEdits =
      typeof obj.hasUnsavedEdits === "boolean"
        ? obj.hasUnsavedEdits
        : undefined;
    const activeSessions = Array.isArray(obj.activeSessions)
      ? obj.activeSessions.filter(
          (item): item is DesktopBusySessionSummary =>
            Boolean(item && typeof item === "object"),
        )
      : undefined;

    winMgr.updateBusyState(entry.profile.id, {
      busyCount,
      decisionCount,
      hasUnsavedEdits,
      activeSessions,
    });
  });

  ipcMain.on(
    "desktop:notify",
    (
      event,
      payload: { title?: unknown; body?: unknown; sessionId?: unknown },
    ) => {
      const entry = resolveProfileEntry(event);
      if (!entry) return;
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

      const profileId = entry.profile.id;
      const notification = new Notification({ title, body });
      notification.on("click", () => {
        winMgr.focusProfileWindow(profileId);
        if (sessionId) {
          winMgr.sendActionToProfile(profileId, {
            type: "focus-session",
            sessionId,
          });
        }
      });
      notification.show();
    },
  );

  ipcMain.handle("desktop:pickDirectory", async (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry || entry.profile.kind !== "local" || entry.window.isDestroyed()) {
      return null;
    }
    const result = await dialog.showOpenDialog(entry.window, {
      properties: ["openDirectory", "createDirectory"],
    });
    return result.canceled ? null : (result.filePaths[0] ?? null);
  });

  ipcMain.handle("desktop:startFileDrag", (event, rawPath: unknown) => {
    const entry = resolveProfileEntry(event);
    if (entry?.profile.kind !== "local") throw new Error(LOCAL_ONLY_ERROR);
    const file = localDragFile(rawPath);
    const icon = nativeImage.createFromPath(iconPath()).resize({ width: 32, height: 32 });
    event.sender.startDrag({ file, icon });
  });

  ipcMain.handle("desktop:revealInFolder", (event, rawPath: unknown) => {
    const entry = resolveProfileEntry(event);
    if (!entry || entry.profile.kind !== "local") {
      return { ok: false, error: LOCAL_ONLY_ERROR };
    }
    if (typeof rawPath !== "string" || !rawPath.trim()) {
      return { ok: false, error: "路径不能为空" };
    }
    shell.showItemInFolder(resolveExternalPath(rawPath));
    return { ok: true };
  });

  ipcMain.handle(
    "desktop:openInEditor",
    async (event, rawPath: unknown, rawOpts?: unknown) => {
      const entry = resolveProfileEntry(event);
      if (!entry) {
        return { ok: false, error: "未授权的桌面调用" };
      }
      if (entry.profile.kind === "direct") {
        return {
          ok: false,
          error: "直连模式不支持从桌面打开远端编辑器，请改用 SSH 连接",
        };
      }
      if (typeof rawPath !== "string" || !rawPath.trim()) {
        return { ok: false, error: "路径不能为空" };
      }

      const optsObj =
        rawOpts && typeof rawOpts === "object"
          ? (rawOpts as DesktopOpenOptions)
          : undefined;
      const line =
        typeof optsObj?.line === "number" &&
        Number.isInteger(optsObj.line) &&
        optsObj.line > 0
          ? optsObj.line
          : undefined;
      const column =
        typeof optsObj?.column === "number" &&
        Number.isInteger(optsObj.column) &&
        optsObj.column > 0
          ? optsObj.column
          : undefined;

      const settings = settingsStore.getSettings();
      return openPathInEditor(rawPath, {
        line,
        column,
        sshHost:
          entry.profile.kind === "ssh" ? entry.profile.sshHost : undefined,
        preferredEditor: settings.preferredEditor,
      });
    },
  );

  ipcMain.handle("desktop:openInTerminal", async (event, rawPath: unknown) => {
    const entry = resolveProfileEntry(event);
    if (!entry) {
      return { ok: false, error: "未授权的桌面调用" };
    }
    if (entry.profile.kind === "direct") {
      return {
        ok: false,
        error: "直连模式不支持打开外部终端，请改用 SSH 连接",
      };
    }
    if (typeof rawPath !== "string" || !rawPath.trim()) {
      return { ok: false, error: "路径不能为空" };
    }

    const settings = settingsStore.getSettings();
    return openInExternalTerminal(rawPath, {
      sshHost: entry.profile.kind === "ssh" ? entry.profile.sshHost : undefined,
      preferredTerminal: settings.preferredTerminal,
    });
  });

  ipcMain.handle("desktop:readClipboard", async (event) => {
    if (!resolveProfileEntry(event)) {
      return { text: "", hasImage: false };
    }
    const [text, items] = await Promise.all([
      clipboard.readText(),
      clipboard.read(),
    ]);
    for (const item of items) {
      const imageMime = item.types.find((type) => type.startsWith("image/"));
      if (!imageMime) continue;
      const payload = await item.getType(imageMime);
      if (payload instanceof Blob) {
        const buffer = Buffer.from(await payload.arrayBuffer());
        const img = nativeImage.createFromBuffer(buffer);
        if (!img.isEmpty()) {
          return {
            text,
            hasImage: true,
            imageDataUrl: img.toDataURL(),
          };
        }
      }
    }
    return { text, hasImage: false };
  });

  ipcMain.handle(
    "desktop:writeClipboardText",
    async (event, rawText: unknown) => {
      if (!resolveProfileEntry(event)) return;
      if (typeof rawText === "string") {
        await clipboard.writeText(rawText);
      }
    },
  );

  ipcMain.handle("desktop:listProfiles", (event) => {
    if (!resolveProfileEntry(event)) return [];
    return winMgr.listProfileSummaries(true);
  });

  ipcMain.handle(
    "desktop:openProfileWindow",
    async (event, rawProfileId: unknown) => {
      if (!resolveProfileEntry(event)) {
        return { ok: false, error: "未授权的桌面调用" };
      }
      if (typeof rawProfileId !== "string" || !rawProfileId.trim()) {
        return { ok: false, error: "无效的主机 ID" };
      }
      return winMgr.connectProfile(rawProfileId.trim(), { newWindow: true });
    },
  );

  ipcMain.handle(
    "desktop:hibernateProfileWindow",
    (event, rawProfileId: unknown) => {
      const caller = resolveProfileEntry(event);
      if (!caller) {
        return { ok: false, error: "未授权的桌面调用" };
      }
      if (typeof rawProfileId !== "string" || !rawProfileId.trim()) {
        return { ok: false, error: "无效的主机 ID" };
      }
      const targetId = rawProfileId.trim();
      if (targetId === caller.profile.id) {
        return { ok: false, error: "不能休眠当前所在窗口" };
      }
      return winMgr.hibernateProfileWindow(targetId);
    },
  );

  ipcMain.handle(
    "desktop:browserOpen",
    (event, rawUrl: unknown, rawBounds: unknown) => {
      const entry = resolveProfileEntry(event);
      if (!entry) {
        return { ok: false, error: "未授权的桌面调用" };
      }
      if (typeof rawUrl !== "string") {
        return { ok: false, error: "无效的浏览器 URL" };
      }
      const bounds = parseRect(rawBounds);
      if (!bounds) {
        return { ok: false, error: "无效的浏览器区域参数" };
      }
      return winMgr.browserOpen(entry.profile.id, rawUrl, bounds);
    },
  );

  ipcMain.handle("desktop:browserSetBounds", (event, rawBounds: unknown) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    const bounds = parseRect(rawBounds);
    if (!bounds) return;
    winMgr.browserSetBounds(entry.profile.id, bounds);
  });

  ipcMain.handle("desktop:browserHide", (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    winMgr.browserHide(entry.profile.id);
  });

  ipcMain.handle("desktop:browserNavigate", (event, rawUrl: unknown) => {
    const entry = resolveProfileEntry(event);
    if (!entry) {
      return { ok: false, error: "未授权的桌面调用" };
    }
    if (typeof rawUrl !== "string") {
      return { ok: false, error: "无效的浏览器 URL" };
    }
    return winMgr.browserNavigate(entry.profile.id, rawUrl);
  });

  ipcMain.handle("desktop:browserBack", (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    winMgr.browserBack(entry.profile.id);
  });

  ipcMain.handle("desktop:browserForward", (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    winMgr.browserForward(entry.profile.id);
  });

  ipcMain.handle("desktop:browserReload", (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    winMgr.browserReload(entry.profile.id);
  });

  ipcMain.handle("desktop:browserCaptureScreenshot", async (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) {
      return { ok: false, error: "未授权的桌面调用" };
    }
    return winMgr.browserCaptureScreenshot(entry.profile.id);
  });

  ipcMain.handle("desktop:browserGetConsoleErrors", (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return [];
    return winMgr.browserGetConsoleErrors(entry.profile.id);
  });

  ipcMain.handle("desktop:browserClearConsoleErrors", (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) return;
    winMgr.browserClearConsoleErrors(entry.profile.id);
  });

  ipcMain.handle("desktop:getGatewayDiagnostics", (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) {
      return {
        status: {
          state: "stopped" as const,
          profileId: "",
          updatedAt: Date.now(),
        },
        logs: "",
      };
    }
    return winMgr.getGatewayDiagnostics(entry.profile.id);
  });

  ipcMain.handle("desktop:restartGateway", async (event) => {
    const entry = resolveProfileEntry(event);
    if (!entry) {
      return { ok: false, error: "未授权的桌面调用" };
    }
    return winMgr.restartGateway(entry.profile.id);
  });

  ipcMain.handle("desktop:getSettings", (event) => {
    if (!resolveProfileEntry(event)) {
      throw new Error("未授权的桌面调用");
    }
    return {
      settings: settingsStore.getSettings(),
      editors: detectEditors(),
      terminals: detectTerminals(),
    };
  });

  ipcMain.handle(
    "desktop:updateSettings",
    (event, patch: Partial<DesktopSettings>) => {
      if (!resolveProfileEntry(event)) {
        throw new Error("未授权的桌面调用");
      }
      return applyUpdatedSettings(patch);
    },
  );
}
