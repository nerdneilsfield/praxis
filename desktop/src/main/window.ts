import path from "node:path";
import {
  app,
  BrowserWindow,
  session,
  shell,
  type CookiesSetDetails,
  type HandlerDetails,
  type Rectangle,
} from "electron";
import type {
  ConnectionProfile,
  DesktopShortcutAction,
  HubConnectResult,
  HubErrorBanner,
} from "../shared/types";
import { resolveBinary } from "./binary";
import { GatewayStartError, ManagedGateway } from "./gateway";
import type { ProfileStore } from "./profiles";

export type WindowContext =
  | { mode: "hub" }
  | { mode: "profile"; profile: ConnectionProfile; origin: string };

const DEFAULT_WIDTH = 1280;
const DEFAULT_HEIGHT = 820;

export function parseSetCookie(
  raw: string,
  originUrl: string,
): CookiesSetDetails | null {
  const parts = raw.split(";").map((part) => part.trim()).filter(Boolean);
  if (parts.length === 0) return null;

  const first = parts[0];
  const eqIdx = first.indexOf("=");
  if (eqIdx <= 0) return null;

  const name = first.slice(0, eqIdx).trim();
  const value = first.slice(eqIdx + 1).trim();
  if (!name) return null;

  let cookiePath = "/";
  let httpOnly = false;
  let secure = false;
  let sameSite: CookiesSetDetails["sameSite"] = "unspecified";
  let expirationDate: number | undefined;

  for (const attr of parts.slice(1)) {
    const attrEq = attr.indexOf("=");
    const key = (attrEq === -1 ? attr : attr.slice(0, attrEq))
      .trim()
      .toLowerCase();
    const val = attrEq === -1 ? "" : attr.slice(attrEq + 1).trim();

    if (key === "httponly") {
      httpOnly = true;
    } else if (key === "secure") {
      secure = true;
    } else if (key === "path" && val) {
      cookiePath = val;
    } else if (key === "samesite") {
      const lower = val.toLowerCase();
      if (lower === "lax") sameSite = "lax";
      else if (lower === "strict") sameSite = "strict";
      else if (lower === "none") sameSite = "no_restriction";
    } else if (key === "max-age") {
      const secs = Number.parseInt(val, 10);
      if (Number.isFinite(secs)) {
        expirationDate = Math.floor(Date.now() / 1000) + secs;
      }
    } else if (key === "expires" && expirationDate === undefined) {
      const parsedMs = Date.parse(val);
      if (Number.isFinite(parsedMs)) {
        expirationDate = Math.floor(parsedMs / 1000);
      }
    }
  }

  return {
    url: originUrl,
    name,
    value,
    path: cookiePath,
    httpOnly,
    secure,
    sameSite,
    expirationDate,
  };
}

export async function injectDirectSessionCookie(
  ses: Electron.Session,
  origin: string,
  token: string,
): Promise<boolean> {
  try {
    const res = await ses.fetch(`${origin}/api/auth/login`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token }),
    });
    if (!res.ok) {
      return false;
    }

    const headersAny = res.headers as unknown as {
      getSetCookie?: () => string[];
      get: (name: string) => string | null;
    };
    const setCookies: string[] =
      typeof headersAny.getSetCookie === "function"
        ? headersAny.getSetCookie()
        : (() => {
            const single = headersAny.get("set-cookie");
            return single ? [single] : [];
          })();

    let injected = 0;
    for (const raw of setCookies) {
      const parsed = parseSetCookie(raw, origin);
      if (!parsed) continue;
      await ses.cookies.set(parsed);
      injected++;
    }
    return injected > 0;
  } catch {
    return false;
  }
}

export function isPreviewRoute(urlObj: URL, profileOrigin: string): boolean {
  if (urlObj.origin !== profileOrigin) return false;
  return (
    urlObj.pathname === "/api/files/raw" ||
    urlObj.pathname.startsWith("/api/artifacts/download") ||
    urlObj.pathname.startsWith("/api/ports/")
  );
}

export function isOpaqueOrUntrustedOpener(details: HandlerDetails): boolean {
  const refUrl = details.referrer?.url?.trim() ?? "";
  if (refUrl) {
    return false;
  }
  // `rel="noreferrer"` from main frame sets policy === "no-referrer".
  // Sandboxed `srcDoc` iframes have opaque `null` origin and emit empty referrer URL
  // without an explicit no-referrer policy.
  // Note: `HandlerDetails` has no frame reference, so we strictly require an explicit
  // `"no-referrer"` policy whenever referrer URL is empty.
  return details.referrer?.policy !== "no-referrer";
}

function isTruthyQueryFlag(raw: string | null): boolean {
  const normalized = raw?.trim().toLowerCase();
  return normalized === "1" || normalized === "true";
}

function encodeProfileMeta(profile: ConnectionProfile): string {
  return Buffer.from(
    JSON.stringify({
      id: profile.id,
      name: profile.name,
      kind: profile.kind,
    }),
    "utf8",
  ).toString("base64url");
}

function iconPath(): string {
  return path.join(app.getAppPath(), "assets", "icon.png");
}

function hubHtmlPath(): string {
  return path.join(app.getAppPath(), "dist", "hub", "index.html");
}

function hubPreloadPath(): string {
  return path.join(app.getAppPath(), "dist", "preload", "hub.js");
}

function workbenchPreloadPath(): string {
  return path.join(app.getAppPath(), "dist", "preload", "index.js");
}

function hubHtmlUrl(): string {
  const resolved = hubHtmlPath().replace(/\\/g, "/");
  return encodeURI(resolved.startsWith("/") ? `file://${resolved}` : `file:///${resolved}`);
}

export class DesktopWindowManager {
  private mainWindow: BrowserWindow | null = null;
  private previewWindows = new Set<BrowserWindow>();
  private gateway = new ManagedGateway();
  private context: WindowContext = { mode: "hub" };
  private switchingDepth = 0;
  private switchEpoch = 0;
  private lastError?: HubErrorBanner;

  constructor(private readonly store: ProfileStore) {}

  getMainWindow(): BrowserWindow | null {
    return this.mainWindow && !this.mainWindow.isDestroyed()
      ? this.mainWindow
      : null;
  }

  getContext(): WindowContext {
    return this.context;
  }

  getLastError(): HubErrorBanner | undefined {
    return this.lastError;
  }

  clearLastError(): void {
    this.lastError = undefined;
  }

  async openHub(errorBanner?: HubErrorBanner): Promise<void> {
    const epoch = ++this.switchEpoch;
    if (errorBanner) {
      this.lastError = errorBanner;
    }

    const prevWin = this.getMainWindow();
    const bounds = prevWin?.getBounds();
    const wasMaximized = prevWin?.isMaximized() ?? false;

    this.closeAllPreviews();
    await this.gateway.stop();
    if (epoch !== this.switchEpoch) return;

    this.context = { mode: "hub" };

    const win = new BrowserWindow({
      width: bounds?.width ?? DEFAULT_WIDTH,
      height: bounds?.height ?? DEFAULT_HEIGHT,
      x: bounds?.x,
      y: bounds?.y,
      minWidth: 760,
      minHeight: 560,
      show: false,
      title: "Praxis Desktop · 连接中心",
      icon: iconPath(),
      webPreferences: {
        partition: "persist:hub",
        preload: hubPreloadPath(),
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
      },
    });

    this.installHubGuards(win);
    await this.mountWindow(win, prevWin, wasMaximized, epoch, () =>
      win.loadFile(hubHtmlPath()),
    );
  }

  async connectProfile(profileId: string): Promise<HubConnectResult> {
    try {
      const profile = this.store.getProfileForConnect(profileId);
      return await this.connectResolvedProfile(profile);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.lastError = { profileId, message };
      return { ok: false, error: message };
    }
  }

  async quickConnectLocal(workspace?: string): Promise<HubConnectResult> {
    try {
      const profile = this.store.ensureQuickLocalProfile(workspace);
      return await this.connectResolvedProfile(profile);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.lastError = { message };
      return { ok: false, error: message };
    }
  }

  private async connectResolvedProfile(
    profile: ConnectionProfile,
  ): Promise<HubConnectResult> {
    const epoch = ++this.switchEpoch;
    const prevWin = this.getMainWindow();
    const bounds: Rectangle | undefined = prevWin?.getBounds();
    const wasMaximized = prevWin?.isMaximized() ?? false;

    this.closeAllPreviews();
    await this.gateway.stop();
    if (epoch !== this.switchEpoch) {
      return { ok: false, error: "连接已取消" };
    }

    const partition = `persist:profile-${profile.id}`;
    const ses = session.fromPartition(partition);

    let targetUrl: string;
    let origin: string;

    try {
      if (profile.kind === "local" || profile.kind === "ssh") {
        const binaryPath = resolveBinary({
          profileBinaryPath: profile.binaryPath,
          isPackaged: app.isPackaged,
          desktopRoot: app.getAppPath(),
        });
        const ready = await this.gateway.start(profile, binaryPath);
        if (epoch !== this.switchEpoch) {
          return { ok: false, error: "连接已取消" };
        }
        origin = new URL(ready.url).origin;
        targetUrl = ready.pair_code
          ? `${origin}/?pair=${encodeURIComponent(ready.pair_code)}`
          : ready.url;
      } else {
        targetUrl = profile.url!;
        origin = new URL(targetUrl).origin;
        const token = this.store.getDecryptedToken(profile.id);
        if (token) {
          await injectDirectSessionCookie(ses, origin, token);
          if (epoch !== this.switchEpoch) {
            return { ok: false, error: "连接已取消" };
          }
        }
      }
    } catch (err) {
      if (epoch !== this.switchEpoch) {
        return { ok: false, error: "连接已取消" };
      }
      await this.gateway.stop();
      if (epoch !== this.switchEpoch) {
        return { ok: false, error: "连接已取消" };
      }
      const message = err instanceof Error ? err.message : String(err);
      const stderr = err instanceof GatewayStartError ? err.stderr : undefined;
      this.lastError = {
        profileId: profile.id,
        message,
        stderr,
      };
      return { ok: false, error: message, stderr };
    }

    this.lastError = undefined;
    this.store.touchProfile(profile.id);
    this.context = { mode: "profile", profile, origin };

    const win = new BrowserWindow({
      width: bounds?.width ?? DEFAULT_WIDTH,
      height: bounds?.height ?? DEFAULT_HEIGHT,
      x: bounds?.x,
      y: bounds?.y,
      minWidth: 760,
      minHeight: 560,
      show: false,
      title: `[${profile.name}] Praxis Desktop`,
      icon: iconPath(),
      webPreferences: {
        partition,
        preload: workbenchPreloadPath(),
        additionalArguments: [`--praxis-profile=${encodeProfileMeta(profile)}`],
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
      },
    });

    win.on("page-title-updated", (event) => {
      event.preventDefault();
    });

    this.installProfileGuards(win, origin, partition);

    try {
      const mounted = await this.mountWindow(
        win,
        prevWin,
        wasMaximized,
        epoch,
        () => win.loadURL(targetUrl),
      );
      if (!mounted) {
        return { ok: false, error: "连接已取消" };
      }
      return { ok: true };
    } catch (err) {
      if (!win.isDestroyed()) {
        win.destroy();
      }
      if (epoch !== this.switchEpoch) {
        return { ok: false, error: "连接已取消" };
      }
      await this.gateway.stop();
      if (epoch !== this.switchEpoch) {
        return { ok: false, error: "连接已取消" };
      }
      const message =
        err instanceof Error
          ? `加载工作台页面失败: ${err.message}`
          : `加载工作台页面失败: ${String(err)}`;
      await this.openHub({ profileId: profile.id, message });
      return { ok: false, error: message };
    }
  }

  private async mountWindow(
    nextWin: BrowserWindow,
    prevWin: BrowserWindow | null,
    maximize: boolean,
    epoch: number,
    loadFn: () => Promise<void>,
  ): Promise<boolean> {
    this.switchingDepth++;
    try {
      const readyPromise = new Promise<void>((resolve) => {
        nextWin.once("ready-to-show", () => resolve());
      });

      await loadFn();
      if (epoch !== this.switchEpoch) {
        if (!nextWin.isDestroyed()) {
          nextWin.destroy();
        }
        return false;
      }

      await Promise.race([
        readyPromise,
        new Promise<void>((resolve) => setTimeout(resolve, 1500)),
      ]);
      if (epoch !== this.switchEpoch) {
        if (!nextWin.isDestroyed()) {
          nextWin.destroy();
        }
        return false;
      }

      if (!nextWin.isDestroyed()) {
        if (maximize) {
          nextWin.maximize();
        }
        nextWin.show();
        nextWin.focus();
      }

      this.mainWindow = nextWin;
      this.wireMainWindowClose(nextWin);

      if (prevWin && !prevWin.isDestroyed()) {
        prevWin.destroy();
      }
      return true;
    } finally {
      this.switchingDepth--;
    }
  }

  private wireMainWindowClose(win: BrowserWindow): void {
    win.on("closed", () => {
      if (this.mainWindow === win) {
        this.mainWindow = null;
      }
      if (this.switchingDepth > 0) {
        return;
      }
      this.closeAllPreviews();
      void this.gateway.stop();
    });
  }

  private installHubGuards(win: BrowserWindow): void {
    const allowedFileUrl = hubHtmlUrl();

    win.webContents.setWindowOpenHandler((details) => {
      try {
        const parsed = new URL(details.url);
        if (parsed.protocol === "http:" || parsed.protocol === "https:") {
          void shell.openExternal(details.url);
        }
      } catch {
        // Ignore invalid URL
      }
      return { action: "deny" };
    });

    win.webContents.on("will-navigate", (event) => {
      if (!event.isMainFrame) return;
      if (event.url !== allowedFileUrl) {
        event.preventDefault();
      }
    });

    win.webContents.on("will-redirect", (event) => {
      if (!event.isMainFrame) return;
      if (event.url !== allowedFileUrl) {
        event.preventDefault();
      }
    });
  }

  private installProfileGuards(
    win: BrowserWindow,
    profileOrigin: string,
    partition: string,
  ): void {
    win.webContents.setWindowOpenHandler((details) => {
      let targetUrl: URL;
      try {
        targetUrl = new URL(details.url);
      } catch {
        return { action: "deny" };
      }

      if (targetUrl.protocol !== "http:" && targetUrl.protocol !== "https:") {
        return { action: "deny" };
      }

      const refUrl = details.referrer?.url?.trim() ?? "";
      if (refUrl) {
        try {
          if (new URL(refUrl).origin !== profileOrigin) {
            return { action: "deny" };
          }
        } catch {
          return { action: "deny" };
        }
      } else if (isOpaqueOrUntrustedOpener(details)) {
        return { action: "deny" };
      }

      if (isPreviewRoute(targetUrl, profileOrigin)) {
        const isArtifactDownload =
          targetUrl.pathname.startsWith("/api/artifacts/download") &&
          !isTruthyQueryFlag(targetUrl.searchParams.get("inline"));
        const isRawFileDownload =
          targetUrl.pathname === "/api/files/raw" &&
          isTruthyQueryFlag(targetUrl.searchParams.get("download"));
        if (isArtifactDownload || isRawFileDownload) {
          win.webContents.downloadURL(details.url);
          return { action: "deny" };
        }

        const isPortPreview = targetUrl.pathname.startsWith("/api/ports/");
        return {
          action: "allow",
          overrideBrowserWindowOptions: {
            parent: win,
            width: isPortPreview ? 1160 : 980,
            height: isPortPreview ? 780 : 740,
            title: isPortPreview
              ? "Praxis Desktop · 端口预览"
              : "Praxis Desktop · 文件预览",
            icon: iconPath(),
            webPreferences: {
              partition,
              contextIsolation: true,
              nodeIntegration: false,
              sandbox: true,
            },
          },
        };
      }

      if (targetUrl.origin !== profileOrigin) {
        void shell.openExternal(details.url);
      }
      return { action: "deny" };
    });

    win.webContents.on("did-create-window", (childWin) => {
      this.previewWindows.add(childWin);
      childWin.on("closed", () => {
        this.previewWindows.delete(childWin);
      });

      childWin.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
      childWin.webContents.on("will-navigate", (event) => {
        if (!event.isMainFrame) return;
        try {
          const parsed = new URL(event.url);
          if (!isPreviewRoute(parsed, profileOrigin)) {
            event.preventDefault();
          }
        } catch {
          event.preventDefault();
        }
      });
      childWin.webContents.on("will-redirect", (event) => {
        if (!event.isMainFrame) return;
        try {
          const parsed = new URL(event.url);
          if (!isPreviewRoute(parsed, profileOrigin)) {
            event.preventDefault();
          }
        } catch {
          event.preventDefault();
        }
      });
    });

    const preventDisallowedMainNav = (
      event: { preventDefault(): void },
      rawUrl: string,
    ) => {
      try {
        const parsed = new URL(rawUrl);
        if (
          parsed.origin !== profileOrigin ||
          isPreviewRoute(parsed, profileOrigin)
        ) {
          event.preventDefault();
        }
      } catch {
        event.preventDefault();
      }
    };

    win.webContents.on("will-navigate", (event) => {
      if (!event.isMainFrame) return;
      preventDisallowedMainNav(event, event.url);
    });

    win.webContents.on("will-redirect", (event) => {
      if (!event.isMainFrame) return;
      preventDisallowedMainNav(event, event.url);
    });
  }

  private closeAllPreviews(): void {
    for (const child of this.previewWindows) {
      if (!child.isDestroyed()) {
        child.destroy();
      }
    }
    this.previewWindows.clear();
  }

  sendAction(action: DesktopShortcutAction): void {
    const win = this.getMainWindow();
    if (!win || this.context.mode !== "profile") return;
    win.webContents.send("desktop:action", action);
  }

  async closeMainWindow(): Promise<void> {
    const win = this.getMainWindow();
    if (win) {
      win.close();
    }
  }

  async shutdown(): Promise<void> {
    this.switchEpoch++;
    this.closeAllPreviews();
    await this.gateway.stop();
  }
}
