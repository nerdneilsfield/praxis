import path from "node:path";
import type {
  BrowserWindow,
  CookiesSetDetails,
  HandlerDetails,
  MenuItemConstructorOptions,
} from "electron";
import type {
  ConnectionProfile,
  DesktopBrowserConsoleEntry,
  DesktopBrowserState,
  DesktopBusySessionSummary,
  DesktopBusyState,
  DesktopGatewayDiagnostics,
  DesktopGatewayStatus,
  DesktopProfileSummary,
  DesktopRect,
  DesktopShortcutAction,
  HubConnectOptions,
  HubConnectResult,
  HubErrorBanner,
} from "../shared/types";
import { resolveBinary } from "./binary";
import { EmbeddedBrowserController } from "./browserView";
import type { ParsedDeepLink } from "./deeplink";
import { browserGatewayUrl, GatewayStartError, ManagedGateway } from "./gateway";
import type { ProfileStore } from "./profiles";
import type { SettingsStore } from "./settings";
import type { TrayHostSummary } from "./tray";

export type WindowContext =
  | { mode: "hub" }
  | { mode: "profile"; profile: ConnectionProfile; origin: string };

export interface ProfileWindowEntry {
  profile: ConnectionProfile;
  window: BrowserWindow;
  origin: string;
  partition: string;
  gateway: ManagedGateway | null;
  browser: EmbeddedBrowserController | null;
  previewWindows: Set<BrowserWindow>;
  busyState: DesktopBusyState;
  hasUnsavedEdits: boolean;
  gatewayStatus: DesktopGatewayStatus;
  pendingActions: DesktopShortcutAction[];
  restarting: boolean;
  lastFocusedAt: number;
  mounted: boolean;
  loaded: boolean;
  rendererReady: boolean;
  forceDestroy: boolean;
}

function getElectron(): typeof import("electron") {
  // Lazy-load so pure helpers remain unit-testable under Bun without Electron.
  return require("electron") as typeof import("electron");
}

export interface HibernatedProfileEntry {
  profile: ConnectionProfile;
  origin: string;
  targetUrl: string;
  partition: string;
  gateway: ManagedGateway | null;
  gatewayStatus: DesktopGatewayStatus;
  hibernatedAt: number;
}

const DEFAULT_WIDTH = 1280;
const DEFAULT_HEIGHT = 820;
const TITLE_BAR_OVERLAY_HEIGHT = 36;
const BOUNDS_SAVE_DEBOUNCE_MS = 300;
const ACTION_FLUSH_DELAY_MS = 150;
const IDLE_HIBERNATE_CHECK_INTERVAL_MS = 60_000;
const MEMORY_CACHE_TTL_MS = 10_000;

function areActiveSessionsEqual(
  a?: DesktopBusySessionSummary[],
  b?: DesktopBusySessionSummary[],
): boolean {
  if (a === b) return true;
  if (!a || !b) return (a?.length ?? 0) === 0 && (b?.length ?? 0) === 0;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const itemA = a[i]!;
    const itemB = b[i]!;
    if (
      itemA.id !== itemB.id ||
      itemA.title !== itemB.title ||
      itemA.busy !== itemB.busy ||
      itemA.waitingDecision !== itemB.waitingDecision
    ) {
      return false;
    }
  }
  return true;
}

export function resolveNextBusyState(
  prev: { busyState: DesktopBusyState; hasUnsavedEdits: boolean },
  next: DesktopBusyState,
): {
  busyState: DesktopBusyState;
  hasUnsavedEdits: boolean;
  changed: boolean;
} {
  const nextBusyCount = Math.max(0, Math.floor(next.busyCount || 0));
  const nextDecisionCount = Math.max(0, Math.floor(next.decisionCount || 0));
  const nextHasUnsavedEdits =
    typeof next.hasUnsavedEdits === "boolean"
      ? next.hasUnsavedEdits
      : prev.hasUnsavedEdits;
  const unchanged =
    prev.busyState.busyCount === nextBusyCount &&
    prev.busyState.decisionCount === nextDecisionCount &&
    prev.hasUnsavedEdits === nextHasUnsavedEdits &&
    areActiveSessionsEqual(prev.busyState.activeSessions, next.activeSessions);
  return {
    busyState: {
      busyCount: nextBusyCount,
      decisionCount: nextDecisionCount,
      hasUnsavedEdits: nextHasUnsavedEdits,
      activeSessions: next.activeSessions,
    },
    hasUnsavedEdits: nextHasUnsavedEdits,
    changed: !unchanged,
  };
}

export function isIdleHibernationCandidate(
  entry: {
    window: { isDestroyed(): boolean; isFocused(): boolean };
    previewWindows: Iterable<{ isDestroyed(): boolean; isFocused(): boolean }>;
    busyState: DesktopBusyState;
    hasUnsavedEdits: boolean;
    lastFocusedAt: number;
  },
  now: number,
  thresholdMs: number,
): boolean {
  if (entry.window.isDestroyed()) return false;
  if (entry.window.isFocused()) return false;
  for (const pw of entry.previewWindows) {
    if (!pw.isDestroyed() && pw.isFocused()) return false;
  }
  if (entry.busyState.busyCount > 0 || entry.busyState.decisionCount > 0) {
    return false;
  }
  if (entry.hasUnsavedEdits) {
    return false;
  }
  return now - entry.lastFocusedAt >= thresholdMs;
}

export function confirmUnsavedHibernate(
  entry: {
    profile: Pick<ConnectionProfile, "id" | "name">;
    window: BrowserWindow;
    hasUnsavedEdits: boolean;
  },
  deps: {
    showMessageBoxSync: (
      win: BrowserWindow,
      options: Electron.MessageBoxSyncOptions,
    ) => number;
    focusWindow: (profileId: string) => boolean;
  },
): { ok: boolean; error?: string } {
  if (!entry.hasUnsavedEdits) {
    return { ok: true };
  }
  const choice = deps.showMessageBoxSync(entry.window, {
    type: "warning",
    title: "确认休眠主机窗口",
    message: `主机「${entry.profile.name}」存在未保存的文件编辑或消息草稿`,
    detail:
      "休眠会释放渲染进程内存，未保存的文件编辑和未发送的消息草稿将会丢失。建议先返回保存后再休眠。",
    buttons: ["取消并返回保存", "仍要休眠"],
    defaultId: 0,
    cancelId: 0,
    noLink: true,
  });
  if (choice !== 1) {
    deps.focusWindow(entry.profile.id);
    return {
      ok: false,
      error: "该主机存在未保存的文件编辑或消息草稿，已取消休眠",
    };
  }
  return { ok: true };
}

export function parseSetCookie(
  raw: string,
  originUrl: string,
): CookiesSetDetails | null {
  const parts = raw
    .split(";")
    .map((part) => part.trim())
    .filter(Boolean);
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
  return details.referrer?.policy !== "no-referrer";
}

function isTruthyQueryFlag(raw: string | null): boolean {
  const normalized = raw?.trim().toLowerCase();
  return normalized === "1" || normalized === "true";
}

function isOverlayPlatform(): boolean {
  return process.platform === "win32" || process.platform === "linux";
}

function resolveWindowThemeColors(): {
  backgroundColor: string;
  symbolColor: string;
} {
  const isDark = getElectron().nativeTheme.shouldUseDarkColors;
  return {
    backgroundColor: isDark ? "#131519" : "#fbfaf5",
    symbolColor: isDark ? "#f2f0ea" : "#262626",
  };
}

function buildChromeWindowOptions(): Partial<Electron.BrowserWindowConstructorOptions> {
  const { backgroundColor, symbolColor } = resolveWindowThemeColors();
  if (process.platform === "darwin") {
    return {
      backgroundColor,
      titleBarStyle: "hiddenInset",
      trafficLightPosition: { x: 12, y: 10 },
    };
  }
  if (isOverlayPlatform()) {
    return {
      backgroundColor,
      autoHideMenuBar: true,
      titleBarStyle: "hidden",
      titleBarOverlay: {
        color: "#00000000",
        symbolColor,
        height: TITLE_BAR_OVERLAY_HEIGHT,
      },
    };
  }
  return { backgroundColor };
}

function applyThemeChromeToWindow(win: BrowserWindow): void {
  if (win.isDestroyed()) return;
  const { backgroundColor, symbolColor } = resolveWindowThemeColors();
  try {
    win.setBackgroundColor(backgroundColor);
  } catch {
    // Ignore on platforms where backgroundColor update is unsupported.
  }
  if (isOverlayPlatform()) {
    try {
      win.setTitleBarOverlay({
        color: "#00000000",
        symbolColor,
        height: TITLE_BAR_OVERLAY_HEIGHT,
      });
    } catch {
      // Ignore if current Linux WM does not support dynamic overlay updates.
    }
  }
}

function encodeProfileMeta(profile: ConnectionProfile): string {
  return Buffer.from(
    JSON.stringify({
      id: profile.id,
      name: profile.name,
      kind: profile.kind,
      sshHost: profile.sshHost,
      titleBarInset: process.platform === "darwin",
      titleBarOverlay: isOverlayPlatform(),
    }),
    "utf8",
  ).toString("base64url");
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function buildConnectingPageDataUrl(profile: ConnectionProfile): string {
  const isDark = getElectron().nativeTheme.shouldUseDarkColors;
  const bg = isDark ? "#131519" : "#fbfaf5";
  const fg = isDark ? "#f2f0ea" : "#262626";
  const muted = isDark ? "#9aa1ad" : "#6b7280";
  const border = isDark ? "rgba(255,255,255,0.12)" : "rgba(0,0,0,0.12)";
  const accent = isDark ? "#e5e7eb" : "#1f2937";

  const title = escapeHtml(profile.name);
  const modeLabel = profile.kind === "ssh" ? "SSH 远程连接" : "本地工作区";
  const targetParts: string[] = [];
  if (profile.kind === "ssh" && profile.sshHost) {
    targetParts.push(profile.sshHost);
  }
  if (profile.workspace) {
    targetParts.push(profile.workspace);
  }
  const targetText =
    targetParts.length > 0
      ? escapeHtml(targetParts.join(" · "))
      : profile.kind === "ssh"
        ? "正在建立 SSH 隧道…"
        : "正在启动本地网关…";
  const statusText =
    profile.kind === "ssh"
      ? "正在建立 SSH 隧道并等待网关就绪…"
      : "正在启动本地网关并等待就绪…";

  const html = `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<title>[${title}] Praxis Desktop</title>
<style>
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html, body {
    height: 100%;
    background: ${bg};
    color: ${fg};
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Microsoft YaHei", sans-serif;
    user-select: none;
    -webkit-app-region: drag;
  }
  .wrap {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 14px;
    padding: 32px;
    text-align: center;
  }
  .spinner {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    border: 2.5px solid ${border};
    border-top-color: ${accent};
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to { transform: rotate(360deg); }
  }
  .name {
    font-size: 16px;
    font-weight: 600;
    letter-spacing: -0.01em;
  }
  .target {
    font-size: 13px;
    color: ${muted};
    max-width: 520px;
    word-break: break-all;
  }
  .status {
    font-size: 12px;
    color: ${muted};
  }
</style>
</head>
<body>
  <div class="wrap">
    <div class="spinner"></div>
    <div class="name">${title}</div>
    <div class="target">${escapeHtml(modeLabel)} · ${targetText}</div>
    <div class="status">${statusText}</div>
  </div>
</body>
</html>`;

  return `data:text/html;charset=utf-8,${encodeURIComponent(html)}`;
}

function iconPath(): string {
  return path.join(getElectron().app.getAppPath(), "assets", "icon.png");
}

function hubHtmlPath(): string {
  return path.join(getElectron().app.getAppPath(), "dist", "hub", "index.html");
}

function hubPreloadPath(): string {
  return path.join(getElectron().app.getAppPath(), "dist", "preload", "hub.js");
}

function workbenchPreloadPath(): string {
  return path.join(getElectron().app.getAppPath(), "dist", "preload", "index.js");
}

function hubHtmlUrl(): string {
  const resolved = hubHtmlPath().replace(/\\/g, "/");
  return encodeURI(
    resolved.startsWith("/") ? `file://${resolved}` : `file:///${resolved}`,
  );
}

export class DesktopWindowManager {
  private hubWindow: BrowserWindow | null = null;
  private profileWindows = new Map<string, ProfileWindowEntry>();
  private hibernatedProfiles = new Map<string, HibernatedProfileEntry>();
  private connectingPromises = new Map<string, Promise<HubConnectResult>>();
  private connectingWindows = new Map<string, BrowserWindow>();
  private deletedProfileIds = new Set<string>();
  private hubOpeningPromise: Promise<void> | null = null;
  private idleCheckTimer: ReturnType<typeof setInterval> | null = null;
  private memoryCache: Record<string, number> = {};
  private memoryCacheAt = 0;
  private quitting = false;
  private lastError?: HubErrorBanner;

  private readonly onThemeUpdated = () => {
    const hub = this.getHubWindow();
    if (hub) {
      applyThemeChromeToWindow(hub);
    }
    for (const win of this.connectingWindows.values()) {
      applyThemeChromeToWindow(win);
    }
    for (const entry of this.profileWindows.values()) {
      applyThemeChromeToWindow(entry.window);
    }
  };

  constructor(
    private readonly store: ProfileStore,
    private readonly settingsStore: SettingsStore,
    private readonly callbacks?: { onStateChanged?: () => void },
  ) {
    getElectron().nativeTheme.on("updated", this.onThemeUpdated);
    this.idleCheckTimer = setInterval(() => {
      this.checkIdleHibernation();
    }, IDLE_HIBERNATE_CHECK_INTERVAL_MS);
    this.idleCheckTimer.unref?.();
  }

  setQuitting(flag: boolean): void {
    this.quitting = flag;
  }

  getHubWindow(): BrowserWindow | null {
    return this.hubWindow && !this.hubWindow.isDestroyed()
      ? this.hubWindow
      : null;
  }

  getMainWindow(): BrowserWindow | null {
    const focused = getElectron().BrowserWindow.getFocusedWindow();
    if (focused && !focused.isDestroyed()) {
      if (this.hubWindow === focused) return focused;
      for (const entry of this.profileWindows.values()) {
        if (entry.window === focused) return focused;
      }
    }
    const recent = this.getMostRecentProfileEntry();
    if (recent) return recent.window;
    return this.getHubWindow();
  }

  getFocusedProfileWindow(): BrowserWindow | null {
    const entry = this.getFocusedProfileEntry();
    return entry ? entry.window : null;
  }

  getFocusedProfileEntry(): ProfileWindowEntry | undefined {
    const focused = getElectron().BrowserWindow.getFocusedWindow();
    if (focused && !focused.isDestroyed()) {
      if (this.hubWindow === focused) {
        return undefined;
      }
      for (const entry of this.profileWindows.values()) {
        if (entry.window === focused) {
          return entry;
        }
      }
    }
    return this.getMostRecentProfileEntry();
  }

  isFocusedProfileWindow(): boolean {
    const focused = getElectron().BrowserWindow.getFocusedWindow();
    if (!focused || focused.isDestroyed()) {
      return Boolean(this.getMostRecentProfileEntry());
    }
    for (const entry of this.profileWindows.values()) {
      if (entry.window === focused) return true;
    }
    return false;
  }

  getActiveProfileIds(): string[] {
    const ids: string[] = [];
    for (const [id, entry] of this.profileWindows.entries()) {
      if (!entry.window.isDestroyed()) {
        ids.push(id);
      }
    }
    return ids;
  }

  getHibernatedProfileIds(): string[] {
    return Array.from(this.hibernatedProfiles.keys());
  }

  getProfileMemoryMap(forceRefresh = false): Record<string, number> {
    const now = Date.now();
    if (
      !forceRefresh &&
      this.memoryCacheAt > 0 &&
      now - this.memoryCacheAt < MEMORY_CACHE_TTL_MS
    ) {
      return { ...this.memoryCache };
    }

    const result: Record<string, number> = {};
    const activePids = new Map<string, number>();
    for (const [id, entry] of this.profileWindows.entries()) {
      if (!entry.window.isDestroyed()) {
        activePids.set(id, entry.window.webContents.getOSProcessId());
      }
    }
    if (activePids.size === 0) {
      this.memoryCache = result;
      this.memoryCacheAt = now;
      return result;
    }

    const metrics = getElectron().app.getAppMetrics();
    const memoryByPid = new Map<number, number>();
    for (const metric of metrics) {
      memoryByPid.set(
        metric.pid,
        Math.round(metric.memory.workingSetSize / 1024),
      );
    }

    for (const [profileId, pid] of activePids.entries()) {
      const mb = memoryByPid.get(pid);
      if (typeof mb === "number" && Number.isFinite(mb)) {
        result[profileId] = mb;
      }
    }
    this.memoryCache = result;
    this.memoryCacheAt = now;
    return { ...result };
  }

  listProfileSummaries(forceMemoryRefresh = false): DesktopProfileSummary[] {
    const memoryMap = this.getProfileMemoryMap(forceMemoryRefresh);
    return this.store.listProfiles().map((p) => {
      const entry = this.profileWindows.get(p.id);
      const active = Boolean(entry && !entry.window.isDestroyed());
      const hibernated = !active && this.hibernatedProfiles.has(p.id);
      return {
        id: p.id,
        name: p.name,
        kind: p.kind,
        sshHost: p.sshHost,
        url: p.url,
        workspace: p.workspace,
        active,
        hibernated,
        memoryMb: active ? memoryMap[p.id] : undefined,
        busyCount: active && entry ? entry.busyState.busyCount : 0,
      };
    });
  }

  findEntryByWebContents(
    wc: Electron.WebContents,
  ): ProfileWindowEntry | undefined {
    for (const entry of this.profileWindows.values()) {
      if (!entry.window.isDestroyed() && entry.window.webContents === wc) {
        return entry;
      }
    }
    return undefined;
  }

  isHubWebContents(wc: Electron.WebContents): boolean {
    const hub = this.getHubWindow();
    return Boolean(hub && hub.webContents === wc);
  }

  getLastError(): HubErrorBanner | undefined {
    return this.lastError;
  }

  clearLastError(): void {
    this.lastError = undefined;
  }

  async openHub(errorBanner?: HubErrorBanner): Promise<void> {
    if (errorBanner) {
      this.lastError = errorBanner;
    }

    const existing = this.getHubWindow();
    if (existing) {
      if (existing.isMinimized()) existing.restore();
      existing.show();
      existing.focus();
      if (errorBanner) {
        existing.webContents.reload();
      }
      return;
    }

    if (this.hubOpeningPromise) {
      await this.hubOpeningPromise;
      return;
    }

    this.hubOpeningPromise = this.createHubWindow().finally(() => {
      this.hubOpeningPromise = null;
    });
    await this.hubOpeningPromise;
  }

  private async createHubWindow(): Promise<void> {
    const saved = this.settingsStore.getWindowBounds("hub");
    const { BrowserWindow: ElectronBrowserWindow } = getElectron();
    const win = new ElectronBrowserWindow({
      width: saved?.width ?? DEFAULT_WIDTH,
      height: saved?.height ?? DEFAULT_HEIGHT,
      x: saved?.x,
      y: saved?.y,
      minWidth: 760,
      minHeight: 560,
      show: false,
      title: "Praxis Desktop · 连接中心",
      icon: iconPath(),
      ...buildChromeWindowOptions(),
      webPreferences: {
        partition: "persist:hub",
        preload: hubPreloadPath(),
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
        spellcheck: false,
      },
    });

    this.hubWindow = win;
    this.installHubGuards(win);
    this.wireBoundsPersistence(win, "hub");

    win.on("closed", () => {
      if (this.hubWindow === win) {
        this.hubWindow = null;
      }
      this.callbacks?.onStateChanged?.();
    });

    const readyPromise = new Promise<void>((resolve) => {
      win.once("ready-to-show", () => resolve());
    });

    try {
      await win.loadFile(hubHtmlPath());
    } catch (err) {
      if (!win.isDestroyed()) {
        win.destroy();
      }
      if (this.hubWindow === win) {
        this.hubWindow = null;
      }
      throw err;
    }

    await Promise.race([
      readyPromise,
      new Promise<void>((resolve) => setTimeout(resolve, 1500)),
    ]);

    if (!win.isDestroyed()) {
      if (saved?.maximized) {
        win.maximize();
      }
      win.show();
      win.focus();
    }
    this.callbacks?.onStateChanged?.();
  }

  focusProfileWindow(profileId: string): boolean {
    const entry = this.profileWindows.get(profileId);
    if (entry && !entry.window.isDestroyed()) {
      if (entry.window.isMinimized()) {
        entry.window.restore();
      }
      entry.window.show();
      entry.browser?.restoreFromTray();
      entry.window.focus();
      entry.lastFocusedAt = Date.now();
      return true;
    }
    const connectingWin = this.connectingWindows.get(profileId);
    if (connectingWin && !connectingWin.isDestroyed()) {
      if (connectingWin.isMinimized()) {
        connectingWin.restore();
      }
      connectingWin.show();
      connectingWin.focus();
      return true;
    }
    return false;
  }

  focusBestWindow(): void {
    const entries = Array.from(this.profileWindows.values())
      .filter((entry) => !entry.window.isDestroyed())
      .sort((a, b) => b.lastFocusedAt - a.lastFocusedAt);

    const waitingDecision = entries.find(
      (entry) => entry.busyState.decisionCount > 0,
    );
    if (waitingDecision) {
      this.focusProfileWindow(waitingDecision.profile.id);
      return;
    }

    const busyEntry = entries.find((entry) => entry.busyState.busyCount > 0);
    if (busyEntry) {
      this.focusProfileWindow(busyEntry.profile.id);
      return;
    }

    if (entries[0]) {
      this.focusProfileWindow(entries[0].profile.id);
      return;
    }

    void this.openHub();
  }

  async connectProfile(
    profileId: string,
    opts?: HubConnectOptions,
  ): Promise<HubConnectResult> {
    if (this.deletedProfileIds.has(profileId)) {
      return { ok: false, error: "配置已删除" };
    }
    const inflight = this.connectingPromises.get(profileId);
    if (inflight) {
      this.focusProfileWindow(profileId);
      return inflight;
    }
    if (this.focusProfileWindow(profileId)) {
      if (!opts?.newWindow) {
        this.closeHubWindow();
      }
      return { ok: true };
    }

    const promise = (async (): Promise<HubConnectResult> => {
      try {
        const profile = this.store.getProfileForConnect(profileId);
        const hibernated = this.hibernatedProfiles.get(profileId);
        if (hibernated) {
          this.hibernatedProfiles.delete(profileId);
          const canReuseTunnel =
            profile.kind === "direct"
              ? hibernated.profile.kind === "direct" &&
                hibernated.profile.url === profile.url
              : hibernated.profile.kind === profile.kind &&
                hibernated.profile.workspace === profile.workspace &&
                hibernated.profile.sshHost === profile.sshHost &&
                hibernated.profile.binaryPath === profile.binaryPath &&
                hibernated.profile.preferredPort === profile.preferredPort &&
                Boolean(hibernated.gateway?.isRunning());
          if (canReuseTunnel) {
            let wakeUrl = hibernated.targetUrl;
            const ses = getElectron().session.fromPartition(hibernated.partition);
            if (profile.kind === "direct") {
              const token = this.store.getDecryptedToken(profile.id);
              if (token) {
                await injectDirectSessionCookie(ses, hibernated.origin, token);
              }
            } else {
              const webToken = hibernated.gateway?.getWebToken();
              if (webToken) {
                await injectDirectSessionCookie(
                  ses,
                  hibernated.origin,
                  webToken,
                );
                wakeUrl = hibernated.origin;
              }
            }
            return await this.openProfileWindowWithConnection({
              profile,
              origin: hibernated.origin,
              targetUrl: wakeUrl,
              partition: hibernated.partition,
              gateway: hibernated.gateway,
              gatewayStatus: hibernated.gateway
                ? hibernated.gateway.getStatus(profile.id)
                : hibernated.gatewayStatus,
              opts,
            });
          }
          if (hibernated.gateway) {
            await hibernated.gateway.stop();
          }
        }
        return await this.connectResolvedProfile(profile, opts);
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        this.lastError = { profileId, message };
        return { ok: false, error: message };
      }
    })().finally(() => {
      this.connectingPromises.delete(profileId);
    });

    this.connectingPromises.set(profileId, promise);
    return promise;
  }

  async quickConnectLocal(
    workspace?: string,
    opts?: HubConnectOptions,
  ): Promise<HubConnectResult> {
    try {
      const profile = this.store.ensureQuickLocalProfile(workspace);
      return await this.connectProfile(profile.id, opts);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.lastError = { message };
      return { ok: false, error: message };
    }
  }

  private createProfileBrowserWindow(
    profile: ConnectionProfile,
    partition: string,
  ): {
    win: BrowserWindow;
    savedBounds: ReturnType<SettingsStore["getWindowBounds"]>;
  } {
    const savedBounds = this.settingsStore.getWindowBounds(profile.id);
    const { BrowserWindow: ElectronBrowserWindow } = getElectron();
    const win = new ElectronBrowserWindow({
      width: savedBounds?.width ?? DEFAULT_WIDTH,
      height: savedBounds?.height ?? DEFAULT_HEIGHT,
      x: savedBounds?.x,
      y: savedBounds?.y,
      minWidth: 760,
      minHeight: 560,
      show: false,
      title: `[${profile.name}] Praxis Desktop`,
      icon: iconPath(),
      ...buildChromeWindowOptions(),
      webPreferences: {
        partition,
        preload: workbenchPreloadPath(),
        additionalArguments: [`--praxis-profile=${encodeProfileMeta(profile)}`],
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
        backgroundThrottling: true,
        spellcheck: false,
      },
    });
    return { win, savedBounds };
  }

  private async connectResolvedProfile(
    profile: ConnectionProfile,
    opts?: HubConnectOptions,
  ): Promise<HubConnectResult> {
    if (this.deletedProfileIds.has(profile.id)) {
      return { ok: false, error: "配置已删除" };
    }
    const partition = `persist:profile-${profile.id}`;
    const ses = getElectron().session.fromPartition(partition);

    if (profile.kind === "direct") {
      try {
        const targetUrl = profile.url!;
        const origin = new URL(targetUrl).origin;
        const token = this.store.getDecryptedToken(profile.id);
        if (token) {
          await injectDirectSessionCookie(ses, origin, token);
        }
        return await this.openProfileWindowWithConnection({
          profile,
          origin,
          targetUrl,
          partition,
          gateway: null,
          gatewayStatus: {
            state: "running",
            profileId: profile.id,
            updatedAt: Date.now(),
          },
          opts,
        });
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        this.lastError = {
          profileId: profile.id,
          message,
        };
        return { ok: false, error: message };
      }
    }

    let binaryPath: string;
    try {
      binaryPath = resolveBinary({
        profileBinaryPath: profile.binaryPath,
        isPackaged: getElectron().app.isPackaged,
        desktopRoot: getElectron().app.getAppPath(),
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.lastError = {
        profileId: profile.id,
        message,
      };
      return { ok: false, error: message };
    }

    const { win, savedBounds } = this.createProfileBrowserWindow(profile, partition);
    this.connectingWindows.set(profile.id, win);

    const gateway = new ManagedGateway();
    let cancelled = false;
    const loadingUrl = buildConnectingPageDataUrl(profile);

    const onConnectingWillNavigate = (
      event: Electron.Event<Electron.WebContentsWillNavigateEventParams>,
    ) => {
      if (!event.isMainFrame) return;
      if (event.url !== loadingUrl) {
        event.preventDefault();
      }
    };
    const onConnectingWillRedirect = (
      event: Electron.Event<Electron.WebContentsWillRedirectEventParams>,
    ) => {
      if (!event.isMainFrame) return;
      if (event.url !== loadingUrl) {
        event.preventDefault();
      }
    };
    const onConnectingClose = () => {
      this.saveWindowBoundsNow(win, profile.id);
    };
    const onConnectingClosed = () => {
      cancelled = true;
      if (this.connectingWindows.get(profile.id) === win) {
        this.connectingWindows.delete(profile.id);
      }
      void gateway.stop();
    };
    const cleanupConnecting = () => {
      if (this.connectingWindows.get(profile.id) === win) {
        this.connectingWindows.delete(profile.id);
      }
      if (!win.isDestroyed()) {
        win.removeListener("close", onConnectingClose);
        win.removeListener("closed", onConnectingClosed);
        win.webContents.removeListener("will-navigate", onConnectingWillNavigate);
        win.webContents.removeListener("will-redirect", onConnectingWillRedirect);
      }
    };

    win.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
    win.webContents.on("will-navigate", onConnectingWillNavigate);
    win.webContents.on("will-redirect", onConnectingWillRedirect);
    win.on("close", onConnectingClose);
    win.on("closed", onConnectingClosed);

    void win.loadURL(loadingUrl).catch(() => {});
    if (savedBounds?.maximized) {
      win.maximize();
    }
    win.show();
    win.focus();

    let targetUrl: string;
    let origin: string;
    try {
      const ready = await gateway.start(profile, binaryPath, {
        onUnexpectedExit: ({ code, signal, stderr }) => {
          this.handleGatewayUnexpectedExit(profile.id, gateway, code, signal, stderr);
        },
      });
      if (this.deletedProfileIds.has(profile.id)) {
        cleanupConnecting();
        if (!win.isDestroyed()) {
          win.destroy();
        }
        await gateway.stop();
        return { ok: false, error: "配置已删除" };
      }
      if (cancelled || win.isDestroyed()) {
        cleanupConnecting();
        await gateway.stop();
        this.lastError = undefined;
        return { ok: false, error: "已取消连接" };
      }
      origin = new URL(ready.url).origin;
      targetUrl = ready.pair_code
        ? `${origin}/?pair=${encodeURIComponent(ready.pair_code)}`
        : ready.url;
    } catch (err) {
      cleanupConnecting();
      if (!win.isDestroyed()) {
        win.destroy();
      }
      await gateway.stop();
      if (this.deletedProfileIds.has(profile.id)) {
        return { ok: false, error: "配置已删除" };
      }
      if (cancelled) {
        this.lastError = undefined;
        return { ok: false, error: "已取消连接" };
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

    cleanupConnecting();

    return this.openProfileWindowWithConnection({
      profile,
      origin,
      targetUrl,
      partition,
      gateway,
      gatewayStatus: gateway.getStatus(profile.id),
      opts,
      existingWindow: win,
    });
  }

  private async openProfileWindowWithConnection(params: {
    profile: ConnectionProfile;
    origin: string;
    targetUrl: string;
    partition: string;
    gateway: ManagedGateway | null;
    gatewayStatus: DesktopGatewayStatus;
    opts?: HubConnectOptions;
    existingWindow?: BrowserWindow;
  }): Promise<HubConnectResult> {
    const {
      profile,
      origin,
      targetUrl,
      partition,
      gateway,
      gatewayStatus,
      opts,
      existingWindow,
    } = params;
    if (this.deletedProfileIds.has(profile.id)) {
      if (existingWindow && !existingWindow.isDestroyed()) {
        existingWindow.destroy();
      }
      if (gateway) {
        await gateway.stop();
      }
      return { ok: false, error: "配置已删除" };
    }
    const reusingWindow = Boolean(
      existingWindow && !existingWindow.isDestroyed(),
    );
    const { win, savedBounds } = reusingWindow
      ? {
          win: existingWindow!,
          savedBounds: this.settingsStore.getWindowBounds(profile.id),
        }
      : this.createProfileBrowserWindow(profile, partition);

    const entry: ProfileWindowEntry = {
      profile,
      window: win,
      origin,
      partition,
      gateway,
      browser: null,
      previewWindows: new Set<BrowserWindow>(),
      busyState: { busyCount: 0, decisionCount: 0, hasUnsavedEdits: false },
      hasUnsavedEdits: false,
      gatewayStatus,
      pendingActions: [],
      restarting: false,
      lastFocusedAt: Date.now(),
      mounted: false,
      loaded: false,
      rendererReady: false,
      forceDestroy: false,
    };

    entry.browser = this.createEmbeddedBrowser(entry);

    this.profileWindows.set(profile.id, entry);
    this.wireProfileWindowLifecycle(entry);
    this.installProfileGuards(entry);
    this.installProfileContextMenu(entry);

    const readyPromise = reusingWindow
      ? Promise.resolve()
      : new Promise<void>((resolve) => {
          win.once("ready-to-show", () => resolve());
        });

    try {
      await win.loadURL(targetUrl);
    } catch (err) {
      this.profileWindows.delete(profile.id);
      entry.browser?.dispose();
      entry.browser = null;
      this.closeEntryPreviews(entry);
      if (gateway) {
        await gateway.stop();
      }
      if (!win.isDestroyed()) {
        win.destroy();
      }
      const message =
        err instanceof Error
          ? `加载工作台页面失败: ${err.message}`
          : `加载工作台页面失败: ${String(err)}`;
      this.lastError = { profileId: profile.id, message };
      this.syncBadgeAndNotify();
      return { ok: false, error: message };
    }

    if (!reusingWindow) {
      await Promise.race([
        readyPromise,
        new Promise<void>((resolve) => setTimeout(resolve, 1500)),
      ]);
    }

    if (this.deletedProfileIds.has(profile.id)) {
      if (this.profileWindows.get(profile.id) === entry) {
        this.profileWindows.delete(profile.id);
      }
      entry.forceDestroy = true;
      entry.browser?.dispose();
      entry.browser = null;
      this.closeEntryPreviews(entry);
      if (!win.isDestroyed()) {
        win.destroy();
      }
      if (gateway) {
        await gateway.stop();
      }
      this.syncBadgeAndNotify();
      return { ok: false, error: "配置已删除" };
    }

    if (!reusingWindow && !win.isDestroyed()) {
      if (savedBounds?.maximized) {
        win.maximize();
      }
      win.show();
      win.focus();
    }

    entry.mounted = true;
    this.lastError = undefined;
    this.store.touchProfile(profile.id);
    if (!opts?.newWindow) {
      this.closeHubWindow();
    }
    this.syncBadgeAndNotify();
    return { ok: true };
  }

  private wireProfileWindowLifecycle(entry: ProfileWindowEntry): void {
    const { window: win, profile } = entry;
    this.wireBoundsPersistence(win, profile.id);

    win.on("page-title-updated", (event) => {
      event.preventDefault();
    });

    win.on("focus", () => {
      entry.lastFocusedAt = Date.now();
    });

    win.on("blur", () => {
      entry.lastFocusedAt = Date.now();
    });

    win.webContents.on("did-start-loading", () => {
      entry.loaded = false;
      entry.rendererReady = false;
      entry.hasUnsavedEdits = false;
      entry.busyState = { ...entry.busyState, hasUnsavedEdits: false };
    });

    win.webContents.on("did-navigate", () => {
      entry.rendererReady = false;
    });

    win.webContents.on("did-finish-load", () => {
      entry.loaded = true;
      if (entry.pendingActions.length === 0) return;
      const readyToSend: DesktopShortcutAction[] = [];
      const stillPending: DesktopShortcutAction[] = [];
      for (const action of entry.pendingActions) {
        if (!this.requiresRendererReady(action) || entry.rendererReady) {
          readyToSend.push(action);
        } else {
          stillPending.push(action);
        }
      }
      entry.pendingActions = stillPending;
      if (readyToSend.length === 0) return;
      setTimeout(() => {
        if (win.isDestroyed()) return;
        for (const action of readyToSend) {
          win.webContents.send("desktop:action", action);
        }
      }, ACTION_FLUSH_DELAY_MS);
    });

    win.on("close", (event) => {
      this.saveWindowBoundsNow(win, profile.id);
      if (
        !this.quitting &&
        !entry.forceDestroy &&
        this.settingsStore.getSettings().minimizeToTrayOnClose &&
        this.profileWindows.size === 1
      ) {
        event.preventDefault();
        entry.browser?.hide(true);
        win.hide();
      }
    });

    win.on("closed", () => {
      if (this.profileWindows.get(profile.id) === entry) {
        this.profileWindows.delete(profile.id);
      }
      entry.browser?.dispose();
      entry.browser = null;
      this.closeEntryPreviews(entry);
      const hibernated = this.hibernatedProfiles.get(profile.id);
      if (entry.gateway && (!hibernated || hibernated.gateway !== entry.gateway)) {
        void entry.gateway.stop();
      }
      this.syncBadgeAndNotify();
    });
  }

  async handleProfileDeleted(profileId: string): Promise<void> {
    this.deletedProfileIds.add(profileId);
    try {
      const connectingWin = this.connectingWindows.get(profileId);
      if (connectingWin && !connectingWin.isDestroyed()) {
        connectingWin.destroy();
      }

      const inflight = this.connectingPromises.get(profileId);
      if (inflight) {
        await inflight.catch(() => {});
      }

      const entry = this.profileWindows.get(profileId);
      if (entry) {
        this.profileWindows.delete(profileId);
        entry.forceDestroy = true;
        entry.browser?.dispose();
        entry.browser = null;
        this.closeEntryPreviews(entry);
        if (!entry.window.isDestroyed()) {
          entry.window.destroy();
        }
        if (entry.gateway) {
          await entry.gateway.stop();
        }
      }

      const hibernated = this.hibernatedProfiles.get(profileId);
      if (hibernated) {
        this.hibernatedProfiles.delete(profileId);
        if (hibernated.gateway) {
          await hibernated.gateway.stop();
        }
      }
    } finally {
      this.deletedProfileIds.delete(profileId);
      this.syncBadgeAndNotify();
    }
  }

  hibernateProfileWindow(profileId: string): { ok: boolean; error?: string } {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed()) {
      return { ok: false, error: "未找到对应的活跃主机窗口" };
    }
    if (entry.restarting) {
      return { ok: false, error: "该主机网关正在重启中，暂不休眠" };
    }
    if (!entry.mounted) {
      return { ok: false, error: "该主机窗口尚未完成初始化，暂不休眠" };
    }
    if (
      process.platform !== "darwin" &&
      !this.settingsStore.getSettings().minimizeToTrayOnClose &&
      !this.getHubWindow() &&
      this.profileWindows.size <= 1
    ) {
      return {
        ok: false,
        error: "当前未开启最小化到托盘且连接中心未打开，不能休眠最后一个窗口",
      };
    }
    if (entry.busyState.busyCount > 0 || entry.busyState.decisionCount > 0) {
      return {
        ok: false,
        error: "该主机存在运行中任务或待审批事项，暂不休眠",
      };
    }

    const confirmRes = confirmUnsavedHibernate(entry, {
      showMessageBoxSync: (win, options) =>
        getElectron().dialog.showMessageBoxSync(win, options),
      focusWindow: (id) => this.focusProfileWindow(id),
    });
    if (!confirmRes.ok) {
      return confirmRes;
    }

    this.saveWindowBoundsNow(entry.window, profileId);

    let currentUrl = "";
    try {
      currentUrl = entry.window.webContents.getURL();
    } catch {
      currentUrl = "";
    }
    const wakeUrl =
      currentUrl && currentUrl.startsWith(entry.origin)
        ? currentUrl
        : (entry.gateway?.lastUrl ?? entry.origin);

    entry.browser?.dispose();
    entry.browser = null;
    this.closeEntryPreviews(entry);

    this.hibernatedProfiles.set(profileId, {
      profile: entry.profile,
      origin: entry.origin,
      targetUrl: wakeUrl,
      partition: entry.partition,
      gateway: entry.gateway,
      gatewayStatus: entry.gatewayStatus,
      hibernatedAt: Date.now(),
    });

    this.profileWindows.delete(profileId);
    entry.forceDestroy = true;
    entry.window.destroy();
    this.syncBadgeAndNotify();
    return { ok: true };
  }

  hibernateAllIdleWindows(): number {
    const settings = this.settingsStore.getSettings();
    const allowHibernateAll =
      settings.minimizeToTrayOnClose ||
      process.platform === "darwin" ||
      Boolean(this.getHubWindow());

    const candidates = Array.from(this.profileWindows.values())
      .filter(
        (entry) =>
          !entry.window.isDestroyed() &&
          entry.busyState.busyCount === 0 &&
          entry.busyState.decisionCount === 0,
      )
      .sort((a, b) => a.lastFocusedAt - b.lastFocusedAt);

    let count = 0;
    for (const entry of candidates) {
      if (!allowHibernateAll && this.profileWindows.size <= 1) {
        break;
      }
      if (this.hibernateProfileWindow(entry.profile.id).ok) {
        count += 1;
      }
    }
    return count;
  }

  private checkIdleHibernation(): void {
    if (this.quitting) return;
    const settings = this.settingsStore.getSettings();
    const minutes = settings.idleHibernateMinutes;
    if (!minutes || minutes <= 0) return;

    const thresholdMs = minutes * 60_000;
    const now = Date.now();
    const allowHibernateAll = settings.minimizeToTrayOnClose;

    const candidates = Array.from(this.profileWindows.values())
      .filter((entry) => isIdleHibernationCandidate(entry, now, thresholdMs))
      .sort((a, b) => a.lastFocusedAt - b.lastFocusedAt);

    for (const entry of candidates) {
      if (!allowHibernateAll && this.profileWindows.size <= 1) {
        break;
      }
      if (this.profileWindows.size <= 1 && entry.window.isVisible()) {
        continue;
      }
      this.hibernateProfileWindow(entry.profile.id);
    }
  }

  browserOpen(
    profileId: string,
    url: string,
    bounds: DesktopRect,
  ): { ok: boolean; state?: DesktopBrowserState; error?: string } {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) {
      return { ok: false, error: "未找到对应的主机窗口" };
    }
    return entry.browser.open(url, bounds);
  }

  browserSetBounds(profileId: string, bounds: DesktopRect): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) return;
    entry.browser.setBounds(bounds);
  }

  browserHide(profileId: string): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) return;
    entry.browser.hide();
  }

  browserNavigate(
    profileId: string,
    url: string,
  ): { ok: boolean; error?: string } {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) {
      return { ok: false, error: "未找到对应的主机窗口" };
    }
    return entry.browser.navigate(url);
  }

  browserBack(profileId: string): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) return;
    entry.browser.back();
  }

  browserForward(profileId: string): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) return;
    entry.browser.forward();
  }

  browserReload(profileId: string): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) return;
    entry.browser.reload();
  }

  async browserCaptureScreenshot(profileId: string): Promise<{
    ok: boolean;
    dataUrl?: string;
    width?: number;
    height?: number;
    error?: string;
  }> {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) {
      return { ok: false, error: "未找到对应的主机窗口" };
    }
    return entry.browser.captureScreenshot();
  }

  browserGetConsoleErrors(profileId: string): DesktopBrowserConsoleEntry[] {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) {
      return [];
    }
    return entry.browser.getConsoleErrors();
  }

  browserClearConsoleErrors(profileId: string): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed() || !entry.browser) return;
    entry.browser.clearConsoleErrors();
  }

  private wireBoundsPersistence(win: BrowserWindow, key: string): void {
    let timer: ReturnType<typeof setTimeout> | null = null;

    const scheduleSave = () => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        this.saveWindowBoundsNow(win, key);
      }, BOUNDS_SAVE_DEBOUNCE_MS);
    };

    win.on("resized", scheduleSave);
    win.on("moved", scheduleSave);
    win.on("close", () => {
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
      this.saveWindowBoundsNow(win, key);
    });
    win.on("closed", () => {
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
    });
  }

  private saveWindowBoundsNow(win: BrowserWindow, key: string): void {
    if (win.isDestroyed()) return;
    try {
      const maximized = win.isMaximized();
      const rect =
        maximized || win.isMinimized() ? win.getNormalBounds() : win.getBounds();
      this.settingsStore.saveWindowBounds(key, {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
        maximized,
      });
    } catch {
      // Ignore bounds persistence failures.
    }
  }

  async openInSystemBrowser(entry = this.getFocusedProfileEntry(), target?: string): Promise<void> {
    if (!entry) return;
    try {
      const url = target ?? entry.origin + "/";
      if (entry.restarting && new URL(url).origin === entry.origin) {
        throw new Error("网关正在重启，请在重启完成后重试");
      }
      const token = entry.gateway?.getWebToken() ?? (entry.profile.kind === "direct" ? this.store.getDecryptedToken(entry.profile.id) : null);
      const link = token ? await browserGatewayUrl(entry.origin, url, token) : url;
      await getElectron().shell.openExternal(link);
    } catch (error) {
      getElectron().dialog.showErrorBox("无法在系统浏览器中打开", error instanceof Error ? error.message : String(error));
    }
  }

  private installProfileContextMenu(entry: ProfileWindowEntry): void {
    const win = entry.window;
    win.webContents.on("context-menu", (_event, params) => {
      if (win.isDestroyed()) return;
      const template: MenuItemConstructorOptions[] = [];
      const selected = params.selectionText.trim();

      if (params.isEditable) {
        template.push(
          { role: "undo", label: "撤销", enabled: params.editFlags.canUndo },
          { role: "redo", label: "重做", enabled: params.editFlags.canRedo },
          { type: "separator" },
          { role: "cut", label: "剪切", enabled: params.editFlags.canCut },
          { role: "copy", label: "复制", enabled: params.editFlags.canCopy },
          { role: "paste", label: "粘贴", enabled: params.editFlags.canPaste },
          {
            role: "selectAll",
            label: "全选",
            enabled: params.editFlags.canSelectAll,
          },
        );
      } else if (selected) {
        template.push({ role: "copy", label: "复制" });
        template.push({
          label: "在浏览器中搜索",
          click: () => {
            void getElectron().shell.openExternal(
              `https://www.google.com/search?q=${encodeURIComponent(selected)}`,
            );
          },
        });
      }

      if (params.linkURL) {
        try {
          const parsedLink = new URL(params.linkURL);
          if (
            parsedLink.protocol === "http:" ||
            parsedLink.protocol === "https:"
          ) {
            if (template.length > 0) {
              template.push({ type: "separator" });
            }
            template.push(
              {
                label: "复制链接地址",
                click: () => {
                  void getElectron().clipboard.writeText(params.linkURL);
                },
              },
              {
                label: "在系统浏览器中打开",
                click: () => {
                  void this.openInSystemBrowser(entry, params.linkURL);
                },
              },
            );
          }
        } catch {
          // Ignore malformed linkURL
        }
      }

      if (!getElectron().app.isPackaged) {
        if (template.length > 0) {
          template.push({ type: "separator" });
        }
        template.push({
          label: "检查元素",
          click: () => {
            if (!win.isDestroyed()) {
              win.webContents.inspectElement(params.x, params.y);
            }
          },
        });
      }

      if (template.length > 0) {
        getElectron().Menu.buildFromTemplate(template).popup({ window: win });
      }
    });
  }

  private handleGatewayUnexpectedExit(
    profileId: string,
    gateway: ManagedGateway,
    code: number | null,
    signal: NodeJS.Signals | null,
    stderr: string,
  ): void {
    const detail = stderr ? `: ${stderr.slice(0, 240)}` : "";
    const status: DesktopGatewayStatus = {
      state: "crashed",
      profileId,
      exitCode: code,
      signal,
      message: `praxis 网关意外退出 (code=${code ?? "null"}, signal=${signal ?? "null"})${detail}`,
      updatedAt: Date.now(),
    };

    const entry = this.profileWindows.get(profileId);
    if (entry && entry.gateway === gateway && !entry.restarting) {
      entry.gatewayStatus = status;
      this.sendActionToEntry(entry, { type: "gateway-status", status });
      this.callbacks?.onStateChanged?.();
      return;
    }

    const hibernated = this.hibernatedProfiles.get(profileId);
    if (hibernated && hibernated.gateway === gateway) {
      hibernated.gatewayStatus = status;
      this.callbacks?.onStateChanged?.();
    }
  }

  getGatewayDiagnostics(profileId: string): DesktopGatewayDiagnostics {
    const entry = this.profileWindows.get(profileId);
    if (!entry) {
      return {
        status: {
          state: "stopped",
          profileId,
          updatedAt: Date.now(),
        },
        logs: "",
      };
    }
    return {
      status: entry.gatewayStatus,
      logs: entry.gateway?.getLogs() ?? "",
    };
  }

  async restartGateway(
    profileId: string,
  ): Promise<{ ok: boolean; error?: string }> {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed()) {
      return { ok: false, error: "未找到对应的主机窗口" };
    }
    if (entry.profile.kind === "direct") {
      return { ok: false, error: "直连模式不使用本地网关进程" };
    }
    if (entry.restarting) {
      return { ok: false, error: "网关正在重启中，请稍候" };
    }

    const prevOrigin = entry.origin;
    const prevLoaded = entry.loaded;
    const prevRendererReady = entry.rendererReady;

    entry.restarting = true;
    const reconnectingStatus: DesktopGatewayStatus = {
      state: "reconnecting",
      profileId,
      message: "正在重启网关并重新连接…",
      updatedAt: Date.now(),
    };
    entry.gatewayStatus = reconnectingStatus;
    this.sendActionToEntry(entry, {
      type: "gateway-status",
      status: reconnectingStatus,
    });
    this.callbacks?.onStateChanged?.();

    try {
      this.closeEntryPreviews(entry);
      if (entry.gateway) {
        await entry.gateway.stop();
      }

      let profile = entry.profile;
      try {
        profile = this.store.getProfileForConnect(profileId);
      } catch {
        // Keep existing in-memory profile if it was deleted while window remained open.
      }

      const nextGateway = new ManagedGateway();
      entry.gateway = nextGateway;

      const binaryPath = resolveBinary({
        profileBinaryPath: profile.binaryPath,
        isPackaged: getElectron().app.isPackaged,
        desktopRoot: getElectron().app.getAppPath(),
      });

      const ready = await nextGateway.start(profile, binaryPath, {
        onUnexpectedExit: ({ code, signal, stderr }) => {
          this.handleGatewayUnexpectedExit(
            profileId,
            nextGateway,
            code,
            signal,
            stderr,
          );
        },
      });

      if (entry.window.isDestroyed() || this.profileWindows.get(profileId) !== entry) {
        await nextGateway.stop();
        return { ok: false, error: "窗口已关闭" };
      }

      entry.profile = profile;
      const nextOrigin = new URL(ready.url).origin;
      if (nextOrigin !== prevOrigin) {
        entry.browser?.dispose();
        entry.browser = this.createEmbeddedBrowser(entry);
      }
      entry.origin = nextOrigin;
      const runningStatus = nextGateway.getStatus(profileId);
      entry.gatewayStatus = runningStatus;

      const targetUrl = ready.pair_code
        ? `${entry.origin}/?pair=${encodeURIComponent(ready.pair_code)}`
        : ready.url;

      entry.loaded = false;
      entry.rendererReady = false;
      this.sendActionToEntry(entry, {
        type: "gateway-status",
        status: runningStatus,
      });
      await entry.window.loadURL(targetUrl);
      return { ok: true };
    } catch (err) {
      if (!entry.window.isDestroyed()) {
        let currentOrigin = "";
        try {
          currentOrigin = new URL(entry.window.webContents.getURL()).origin;
        } catch {
          currentOrigin = "";
        }
        if (currentOrigin === prevOrigin) {
          entry.origin = prevOrigin;
          entry.loaded = prevLoaded;
          entry.rendererReady = prevRendererReady;
        }
      }
      entry.pendingActions = entry.pendingActions.filter(
        (action) => action.type !== "gateway-status",
      );
      const message = err instanceof Error ? err.message : String(err);
      const crashedStatus: DesktopGatewayStatus = {
        state: "crashed",
        profileId,
        message,
        updatedAt: Date.now(),
      };
      entry.gatewayStatus = crashedStatus;
      this.sendActionToEntry(entry, {
        type: "gateway-status",
        status: crashedStatus,
      });
      return { ok: false, error: message };
    } finally {
      entry.restarting = false;
      this.callbacks?.onStateChanged?.();
    }
  }

  async restartFocusedGateway(): Promise<{ ok: boolean; error?: string }> {
    const entry = this.getFocusedProfileEntry();
    if (!entry) {
      return { ok: false, error: "当前没有活跃的主机窗口" };
    }
    return this.restartGateway(entry.profile.id);
  }

  async handleSystemResume(): Promise<void> {
    const targets = Array.from(this.profileWindows.entries());
    const hibernatedTargets = Array.from(this.hibernatedProfiles.entries());
    await Promise.allSettled([
      ...targets.map(async ([profileId, entry]) => {
        if (entry.window.isDestroyed() || entry.restarting) {
          return;
        }
        const gateway = entry.gateway;
        if (gateway) {
          const healthy = await gateway.checkHealth();
          if (this.profileWindows.get(profileId) !== entry || entry.gateway !== gateway || entry.restarting) {
            return;
          }
          if (!healthy) {
            await this.restartGateway(profileId);
            return;
          }
        }
        if (!entry.window.isDestroyed() && entry.loaded) {
          void entry.window.webContents
            .executeJavaScript('window.dispatchEvent(new Event("online"))')
            .catch(() => {});
        }
      }),
      ...hibernatedTargets.map(async ([profileId, entry]) => {
        const gateway = entry.gateway;
        if (!gateway) return;
        const healthy = await gateway.checkHealth();
        if (!healthy && this.hibernatedProfiles.get(profileId) === entry && entry.gateway === gateway) {
          entry.gateway = null;
          entry.gatewayStatus = {
            state: "crashed",
            profileId,
            message: "系统休眠恢复后网关连接已断开，唤醒时将自动重连",
            updatedAt: Date.now(),
          };
          await gateway.stop();
          this.callbacks?.onStateChanged?.();
        }
      }),
    ]);
  }

  updateBusyState(profileId: string, state: DesktopBusyState): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry) return;
    const resolved = resolveNextBusyState(entry, state);
    entry.busyState = resolved.busyState;
    entry.hasUnsavedEdits = resolved.hasUnsavedEdits;
    if (!resolved.changed) return;
    this.syncBadgeAndNotify();
  }

  getTotalBusyCount(): number {
    let total = 0;
    for (const entry of this.profileWindows.values()) {
      if (!entry.window.isDestroyed()) {
        total += entry.busyState.busyCount;
      }
    }
    return total;
  }

  getTrayHostSummaries(): TrayHostSummary[] {
    const memoryMap = this.getProfileMemoryMap(false);
    const summaries: TrayHostSummary[] = [];
    for (const entry of this.profileWindows.values()) {
      if (entry.window.isDestroyed()) continue;
      summaries.push({
        profileId: entry.profile.id,
        name: entry.profile.name,
        kind: entry.profile.kind,
        busyCount: entry.busyState.busyCount,
        decisionCount: entry.busyState.decisionCount,
        gatewayCrashed: entry.gatewayStatus.state === "crashed",
        hibernated: false,
        memoryMb: memoryMap[entry.profile.id],
      });
    }
    for (const hibernated of this.hibernatedProfiles.values()) {
      summaries.push({
        profileId: hibernated.profile.id,
        name: hibernated.profile.name,
        kind: hibernated.profile.kind,
        busyCount: 0,
        decisionCount: 0,
        gatewayCrashed: hibernated.gatewayStatus.state === "crashed",
        hibernated: true,
      });
    }
    return summaries;
  }

  sendActionToWindow(
    win: BrowserWindow,
    action: DesktopShortcutAction,
  ): void {
    if (win.isDestroyed()) return;
    const entry = this.findEntryByWebContents(win.webContents);
    if (entry) {
      this.sendActionToEntry(entry, action);
      return;
    }
    win.webContents.send("desktop:action", action);
  }

  sendActionToFocused(action: DesktopShortcutAction): void {
    const entry = this.getFocusedProfileEntry();
    if (!entry) return;
    this.sendActionToEntry(entry, action);
  }

  sendActionToProfile(
    profileId: string,
    action: DesktopShortcutAction,
  ): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry) return;
    this.sendActionToEntry(entry, action);
  }

  sendAction(action: DesktopShortcutAction): void {
    this.sendActionToFocused(action);
  }

  markProfileRendererReady(profileId: string): void {
    const entry = this.profileWindows.get(profileId);
    if (!entry || entry.window.isDestroyed()) return;
    entry.rendererReady = true;
    if (entry.pendingActions.length === 0) return;
    const queued = entry.pendingActions.splice(0);
    for (const action of queued) {
      entry.window.webContents.send("desktop:action", action);
    }
  }

  private requiresRendererReady(action: DesktopShortcutAction): boolean {
    return (
      action.type === "focus-session" ||
      action.type === "open-workspace" ||
      action.type === "open-bots"
    );
  }

  private sendActionToEntry(
    entry: ProfileWindowEntry,
    action: DesktopShortcutAction,
  ): void {
    if (entry.window.isDestroyed()) return;
    if (this.requiresRendererReady(action)) {
      if (!entry.rendererReady) {
        entry.pendingActions.push(action);
        return;
      }
      entry.window.webContents.send("desktop:action", action);
      return;
    }
    if (!entry.loaded || entry.window.webContents.isLoadingMainFrame()) {
      entry.pendingActions.push(action);
      return;
    }
    entry.window.webContents.send("desktop:action", action);
  }

  async handleDeepLink(link: ParsedDeepLink): Promise<void> {
    const profiles = this.store.listProfiles();
    let targetProfile: ConnectionProfile | undefined;

    if (link.profile) {
      targetProfile =
        profiles.find((p) => p.id === link.profile) ??
        profiles.find((p) => p.name === link.profile) ??
        profiles.find(
          (p) => p.name.toLowerCase() === link.profile!.toLowerCase(),
        );
      if (!targetProfile) {
        await this.openHub({
          message: `未找到匹配的主机配置: ${link.profile}`,
        });
        return;
      }
    } else {
      const activeEntry = this.getFocusedProfileEntry();
      if (activeEntry) {
        targetProfile = activeEntry.profile;
      } else {
        targetProfile =
          profiles.find((p) => p.kind === "local" && p.lastUsedAt !== undefined) ??
          profiles[0];
      }
    }

    let resolvedProfileId: string;
    if (targetProfile) {
      const res = await this.connectProfile(targetProfile.id, {
        newWindow: true,
      });
      if (!res.ok) {
        await this.openHub(this.lastError);
        return;
      }
      resolvedProfileId = targetProfile.id;
    } else if (process.platform !== "win32") {
      const workspace = link.kind === "open" ? link.workspace : undefined;
      const quickProfile = this.store.ensureQuickLocalProfile(workspace);
      const res = await this.connectProfile(quickProfile.id, {
        newWindow: true,
      });
      if (!res.ok) {
        await this.openHub(this.lastError);
        return;
      }
      resolvedProfileId = quickProfile.id;
    } else {
      await this.openHub({
        message: "未找到可用主机配置，请先新建 SSH 或直连配置",
      });
      return;
    }

    if (link.kind === "session") {
      this.sendActionToProfile(resolvedProfileId, {
        type: "focus-session",
        sessionId: link.sessionId,
      });
    } else if (link.kind === "open") {
      this.sendActionToProfile(resolvedProfileId, {
        type: "open-workspace",
        workspace: link.workspace,
      });
    } else if (link.kind === "bots") {
      this.sendActionToProfile(resolvedProfileId, { type: "open-bots" });
    } else if (link.kind === "profile") {
      this.focusProfileWindow(resolvedProfileId);
    }
  }

  async openLocalDirectory(dirPath: string): Promise<void> {
    if (process.platform === "win32") {
      await this.openHub({
        message: "Windows 不支持本机目录直连，请使用 SSH 或直连配置",
      });
      return;
    }

    const resolvedDir = path.resolve(dirPath);
    for (const entry of this.profileWindows.values()) {
      if (
        !entry.window.isDestroyed() &&
        entry.profile.kind === "local" &&
        entry.profile.workspace &&
        path.resolve(entry.profile.workspace) === resolvedDir
      ) {
        this.focusProfileWindow(entry.profile.id);
        this.sendActionToEntry(entry, {
          type: "open-workspace",
          workspace: resolvedDir,
        });
        return;
      }
    }

    const profile = this.store.ensureQuickLocalProfile(resolvedDir);
    const res = await this.connectProfile(profile.id, { newWindow: true });
    if (!res.ok) {
      await this.openHub(this.lastError);
      return;
    }
    this.sendActionToProfile(profile.id, {
      type: "open-workspace",
      workspace: resolvedDir,
    });
  }

  async closeFocusedWindow(opts?: { destroy?: boolean }): Promise<void> {
    const focused = getElectron().BrowserWindow.getFocusedWindow();
    const target =
      focused && !focused.isDestroyed() ? focused : this.getMainWindow();
    if (!target || target.isDestroyed()) return;

    if (opts?.destroy) {
      const entry = this.findEntryByWebContents(target.webContents);
      if (entry) {
        entry.forceDestroy = true;
      }
    }
    target.close();
  }

  async closeMainWindow(): Promise<void> {
    await this.closeFocusedWindow();
  }

  async shutdown(): Promise<void> {
    this.quitting = true;
    if (this.idleCheckTimer) {
      clearInterval(this.idleCheckTimer);
      this.idleCheckTimer = null;
    }
    getElectron().nativeTheme.removeListener("updated", this.onThemeUpdated);
    for (const win of this.connectingWindows.values()) {
      if (!win.isDestroyed()) {
        win.destroy();
      }
    }
    this.connectingWindows.clear();
    const entries = Array.from(this.profileWindows.values());
    this.profileWindows.clear();
    const hibernatedEntries = Array.from(this.hibernatedProfiles.values());
    this.hibernatedProfiles.clear();

    await Promise.allSettled([
      ...entries.map(async (entry) => {
        this.saveWindowBoundsNow(entry.window, entry.profile.id);
        entry.browser?.dispose();
        entry.browser = null;
        this.closeEntryPreviews(entry);
        if (entry.gateway) {
          await entry.gateway.stop();
        }
        if (!entry.window.isDestroyed()) {
          entry.window.destroy();
        }
      }),
      ...hibernatedEntries.map(async (entry) => {
        if (entry.gateway) {
          await entry.gateway.stop();
        }
      }),
    ]);

    if (this.hubWindow && !this.hubWindow.isDestroyed()) {
      this.saveWindowBoundsNow(this.hubWindow, "hub");
      this.hubWindow.destroy();
    }
    this.hubWindow = null;
  }

  private getMostRecentProfileEntry(): ProfileWindowEntry | undefined {
    let best: ProfileWindowEntry | undefined;
    for (const entry of this.profileWindows.values()) {
      if (entry.window.isDestroyed()) continue;
      if (!best || entry.lastFocusedAt > best.lastFocusedAt) {
        best = entry;
      }
    }
    return best;
  }

  private closeHubWindow(): void {
    const hub = this.getHubWindow();
    if (hub) {
      hub.close();
    }
  }

  private syncBadgeAndNotify(): void {
    let totalDecisions = 0;
    for (const entry of this.profileWindows.values()) {
      if (!entry.window.isDestroyed()) {
        totalDecisions += entry.busyState.decisionCount;
      }
    }
    try {
      getElectron().app.setBadgeCount(totalDecisions);
    } catch {
      // Ignore badge failures on unsupported desktops.
    }
    this.callbacks?.onStateChanged?.();
  }

  private createEmbeddedBrowser(
    entry: ProfileWindowEntry,
  ): EmbeddedBrowserController {
    return new EmbeddedBrowserController(
      entry.window,
      entry.profile.id,
      (browserState: DesktopBrowserState) => {
        this.sendActionToEntry(entry, {
          type: "browser-state",
          state: browserState,
        });
      },
      {
        getPortProxyAuth: async () => {
          if (entry.profile.kind === "direct") {
            const token = this.store.getDecryptedToken(entry.profile.id);
            if (token) {
              return {
                origin: entry.origin,
                authorization: `Bearer ${token}`,
              };
            }
            const cookies = await getElectron()
              .session.fromPartition(entry.partition)
              .cookies.get({ url: entry.origin });
            const praxisCookies = cookies
              .filter((c) => c.name.startsWith("praxis_web_"))
              .map((c) => `${c.name}=${c.value}`);
            return {
              origin: entry.origin,
              cookie:
                praxisCookies.length > 0 ? praxisCookies.join("; ") : undefined,
            };
          }
          const webToken = entry.gateway?.getWebToken();
          return {
            origin: entry.origin,
            authorization: webToken ? `Bearer ${webToken}` : undefined,
          };
        },
      },
    );
  }

  private closeEntryPreviews(entry: ProfileWindowEntry): void {
    for (const child of entry.previewWindows) {
      if (!child.isDestroyed()) {
        child.destroy();
      }
    }
    entry.previewWindows.clear();
  }

  private installHubGuards(win: BrowserWindow): void {
    const allowedFileUrl = hubHtmlUrl();

    win.webContents.setWindowOpenHandler((details) => {
      try {
        const parsed = new URL(details.url);
        if (parsed.protocol === "http:" || parsed.protocol === "https:") {
          void getElectron().shell.openExternal(details.url);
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

  private installProfileGuards(entry: ProfileWindowEntry): void {
    const win = entry.window;
    const partition = entry.partition;

    win.webContents.setWindowOpenHandler((details) => {
      const profileOrigin = entry.origin;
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
              spellcheck: false,
            },
          },
        };
      }

      if (targetUrl.origin !== profileOrigin) {
        void getElectron().shell.openExternal(details.url);
      }
      return { action: "deny" };
    });

    win.webContents.on("did-create-window", (childWin, details) => {
      entry.previewWindows.add(childWin);
      childWin.on("closed", () => {
        entry.previewWindows.delete(childWin);
      });

      let isPortPreview = false;
      let portBasePath = "/api/ports/";
      try {
        const childUrl = new URL(details.url);
        if (
          childUrl.origin === entry.origin &&
          childUrl.pathname.startsWith("/api/ports/")
        ) {
          isPortPreview = true;
          const portSeg = childUrl.pathname.slice("/api/ports/".length).split("/")[0];
          if (portSeg) {
            portBasePath = `/api/ports/${portSeg}`;
          }
        }
      } catch {
        // Non-port preview keeps strict file preview handling.
      }

      childWin.webContents.setWindowOpenHandler((openDetails) => {
        if (isPortPreview) {
          try {
            const parsed = new URL(openDetails.url);
            if (
              (parsed.protocol === "http:" || parsed.protocol === "https:") &&
              parsed.origin !== entry.origin
            ) {
              void getElectron().shell.openExternal(openDetails.url);
            }
          } catch {
            // Ignore invalid URL.
          }
        }
        return { action: "deny" };
      });

      const isAllowedChildUrl = (parsed: URL): boolean => {
        if (!isPortPreview) {
          return isPreviewRoute(parsed, entry.origin);
        }
        if (parsed.origin !== entry.origin) return false;
        return (
          parsed.pathname === portBasePath ||
          parsed.pathname.startsWith(`${portBasePath}/`) ||
          (portBasePath === "/api/ports/" && parsed.pathname.startsWith("/api/ports/"))
        );
      };

      const handleChildNavigation = (
        event: { preventDefault(): void },
        rawUrl: string,
      ) => {
        try {
          const parsed = new URL(rawUrl);
          if (isAllowedChildUrl(parsed)) return;
          event.preventDefault();
          if (
            isPortPreview &&
            parsed.origin !== entry.origin &&
            (parsed.protocol === "http:" || parsed.protocol === "https:")
          ) {
            void getElectron().shell.openExternal(rawUrl);
          }
        } catch {
          event.preventDefault();
        }
      };

      childWin.webContents.on("will-navigate", (event) => {
        if (!event.isMainFrame) return;
        handleChildNavigation(event, event.url);
      });
      childWin.webContents.on("will-redirect", (event) => {
        if (!event.isMainFrame) return;
        handleChildNavigation(event, event.url);
      });
    });

    const preventDisallowedMainNav = (
      event: { preventDefault(): void },
      rawUrl: string,
    ) => {
      try {
        const parsed = new URL(rawUrl);
        if (
          parsed.origin !== entry.origin ||
          isPreviewRoute(parsed, entry.origin)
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
}
