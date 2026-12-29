import crypto from "node:crypto";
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
  ProfileInput,
} from "../shared/types";
import { desktopPlatformChrome } from "../shared/capabilities";
import { resolveBinary } from "./binary";
import { EmbeddedBrowserController } from "./browserView";
import type { ParsedDeepLink } from "./deeplink";
import { browserGatewayUrl, GatewayStartError, ManagedGateway } from "./gateway";
import { relayInviteUrl, validateDirectUrl, validateRelayUrl } from "./profiles";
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
  /// Fingerprint of the direct-host token that was injected at connect time.
  tokenFingerprint?: string;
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
  tokenFingerprint?: string;
}

export interface RelayWindowEntry {
  profileId: string;
  name: string;
  /// Sanitized Relay address (never contains a Hosted invite fragment).
  url: string;
  origin: string;
  window: BrowserWindow;
  lastFocusedAt: number;
  /// Origin currently being loaded; committed only after loadURL succeeds so
  /// navigation guards allow the new origin meanwhile.
  pendingOrigin?: string;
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

export function confirmUnsavedProfileReload(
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
  options?: { relay?: boolean },
): { ok: boolean; error?: string } {
  if (!entry.hasUnsavedEdits) {
    return { ok: true };
  }
  const choice = deps.showMessageBoxSync(entry.window, {
    type: "warning",
    title: options?.relay ? "确认重新加载 Relay 窗口" : "确认重连主机窗口",
    message: options?.relay
      ? `Relay「${entry.profile.name}」即将重新加载窗口`
      : `主机「${entry.profile.name}」存在未保存的文件编辑或消息草稿`,
    detail: options?.relay
      ? "重新加载会丢弃页面内尚未提交的内容。建议先确认页面内没有需要保留的草稿。"
      : "应用连接配置变更会重新加载该主机窗口，未保存的文件编辑和未发送的消息草稿将会丢失。建议先返回保存后再重连。",
    buttons: ["取消并返回保存", options?.relay ? "仍要重新加载" : "仍要应用并重连"],
    defaultId: 0,
    cancelId: 0,
    noLink: true,
  });
  if (choice !== 1) {
    deps.focusWindow(entry.profile.id);
    return {
      ok: false,
      error: options?.relay
        ? "已取消重新加载 Relay 窗口"
        : "该主机存在未保存的文件编辑或消息草稿，已取消应用配置变更",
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
  return desktopPlatformChrome(process.platform).titleBarOverlay;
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

export function iconPath(): string {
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
  private relayWindows = new Map<string, RelayWindowEntry>();
  private sideBySideAnchors = new Map<string, string>();
  private connectingPromises = new Map<string, Promise<HubConnectResult>>();
  private connectingWindows = new Map<string, BrowserWindow>();
  private connectingProfiles = new Map<
    string,
    { profile: ConnectionProfile; tokenFingerprint?: string }
  >();
  private connectGenerations = new Map<string, number>();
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
    for (const [id, entry] of this.relayWindows.entries()) {
      if (!entry.window.isDestroyed() && !ids.includes(id)) ids.push(id);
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
      const relay = this.relayWindows.get(p.id);
      const active = Boolean(
        (entry && !entry.window.isDestroyed()) ||
          (relay && !relay.window.isDestroyed()),
      );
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


  private getMostRecentHostKey(exclude?: string): string | undefined {
    let bestKey: string | undefined;
    let bestTime = -1;
    for (const entry of this.profileWindows.values()) {
      if (entry.window.isDestroyed() || entry.profile.id === exclude) continue;
      if (entry.lastFocusedAt > bestTime) {
        bestTime = entry.lastFocusedAt;
        bestKey = entry.profile.id;
      }
    }
    for (const [id, entry] of this.relayWindows.entries()) {
      if (entry.window.isDestroyed() || id === exclude) continue;
      if (entry.lastFocusedAt > bestTime) {
        bestTime = entry.lastFocusedAt;
        bestKey = id;
      }
    }
    return bestKey;
  }

  private findHostWindow(key: string | undefined): BrowserWindow | undefined {
    if (!key) return undefined;
    const entry = this.profileWindows.get(key);
    if (entry && !entry.window.isDestroyed()) return entry.window;
    const relay = this.relayWindows.get(key);
    if (relay && !relay.window.isDestroyed()) return relay.window;
    return undefined;
  }

  /// Lay two host windows side by side across one display's work area. Each
  /// window keeps its own partition and renderer state, so drafts survive.
  tileProfileWindows(leftId?: string, rightId?: string): boolean {
    const keys: string[] = [];
    for (const entry of this.profileWindows.values()) {
      if (!entry.window.isDestroyed()) keys.push(entry.profile.id);
    }
    for (const [id, entry] of this.relayWindows.entries()) {
      if (!entry.window.isDestroyed()) keys.push(id);
    }
    let leftKey = leftId;
    let rightKey = rightId;
    if (!leftKey || !rightKey || leftKey === rightKey) {
      const ordered = keys
        .map((key) => {
          const profile = this.profileWindows.get(key);
          if (profile) return { key, at: profile.lastFocusedAt };
          const relay = this.relayWindows.get(key);
          return { key, at: relay?.lastFocusedAt ?? 0 };
        })
        .sort((a, b) => b.at - a.at)
        .map((item) => item.key);
      if (leftKey && leftKey !== rightKey) {
        rightKey = ordered.find((key) => key !== leftKey);
      } else if (leftId && rightId === undefined && ordered.includes(leftId)) {
        rightKey = ordered.find((key) => key !== leftId);
      } else {
        leftKey = ordered[0];
        rightKey = ordered[1];
      }
    }
    const left = this.findHostWindow(leftKey);
    const right = this.findHostWindow(rightKey);
    if (!left || !right || left === right) return false;
    const { screen } = getElectron();
    const display = screen.getDisplayMatching(left.getBounds());
    const area = display.workArea;
    const gap = 4;
    const leftWidth = Math.floor((area.width - gap) / 2);
    const rightWidth = area.width - gap - leftWidth;
    const apply = (win: BrowserWindow, x: number, width: number) => {
      if (win.isMinimized()) win.restore();
      if (win.isMaximized()) win.unmaximize();
      win.setBounds({ x, y: area.y, width, height: area.height });
      win.show();
    };
    apply(left, area.x, leftWidth);
    apply(right, area.x + leftWidth + gap, rightWidth);
    for (const key of [leftKey!, rightKey!]) {
      const entry = this.profileWindows.get(key);
      if (entry) {
        this.saveWindowBoundsNow(entry.window, key);
        continue;
      }
      const relay = this.relayWindows.get(key);
      if (relay) {
        this.saveWindowBoundsNow(relay.window, `relay:${key}`);
      }
    }
    this.callbacks?.onStateChanged?.();
    return true;
  }

  private directTokenFingerprint(profileId: string): string | undefined {
    const token = this.store.getDecryptedToken(profileId);
    if (!token) return undefined;
    return crypto.createHash("sha256").update(token).digest("hex");
  }

  private connectGeneration(profileId: string): number {
    return this.connectGenerations.get(profileId) ?? 0;
  }

  private bumpConnectGeneration(profileId: string): number {
    const next = this.connectGeneration(profileId) + 1;
    this.connectGenerations.set(profileId, next);
    return next;
  }

  private connectionFieldsChanged(
    previous: ConnectionProfile,
    next: ConnectionProfile,
    previousTokenFingerprint: string | undefined,
    nextTokenFingerprint: string | undefined,
  ): boolean {
    return (
      next.kind !== previous.kind ||
      next.kind === "relay" ||
      previous.kind === "relay" ||
      next.url !== previous.url ||
      next.sshHost !== previous.sshHost ||
      next.workspace !== previous.workspace ||
      next.binaryPath !== previous.binaryPath ||
      next.preferredPort !== previous.preferredPort ||
      (previous.kind === "direct" || next.kind === "direct") &&
        previousTokenFingerprint !== nextTokenFingerprint
    );
  }

  private confirmReload(
    profile: ConnectionProfile,
    window: BrowserWindow,
    hasUnsavedEdits: boolean,
    relay = false,
  ): { ok: boolean; error?: string } {
    return confirmUnsavedProfileReload(
      { profile, window, hasUnsavedEdits },
      {
        showMessageBoxSync: (win, options) =>
          getElectron().dialog.showMessageBoxSync(win, options),
        focusWindow: (id) => this.focusProfileWindow(id),
      },
      { relay },
    );
  }

  private async clearDirectSessionCookies(profileId: string): Promise<void> {
    // The persistent partition outlives the window and belongs to this profile alone.
    const session = getElectron().session.fromPartition(`persist:profile-${profileId}`);
    await session.clearStorageData({ storages: ["cookies"] });
  }

  /// Ask before persisting edits that would reload a live window with unsaved
  /// content. Called by the Hub save IPC before the profile is written.
  confirmProfileSave(input: ProfileInput): { ok: boolean; error?: string } {
    const id = input.id?.trim();
    if (!id) return { ok: true };
    const old = this.store.listProfiles().find((profile) => profile.id === id);
    if (!old) return { ok: true };
    const normalizeText = (value: string | undefined) => (value ?? "").trim();
    const url = input.kind === "direct" ? validateDirectUrl(input.url)
      : input.kind === "relay" ? validateRelayUrl(input.url) : undefined;
    const oldTokenFingerprint =
      old.kind === "direct" ? this.directTokenFingerprint(id) : undefined;
    let newTokenFingerprint: string | undefined;
    if (input.kind === "direct") {
      const token = input.token?.trim();
      if (token) {
        newTokenFingerprint = crypto.createHash("sha256").update(token).digest("hex");
      } else if (input.clearToken) {
        newTokenFingerprint = undefined;
      } else {
        newTokenFingerprint = oldTokenFingerprint;
      }
    }
    const fieldsChanged =
      input.kind !== old.kind ||
      url !== old.url ||
      normalizeText(input.sshHost) !== normalizeText(old.sshHost) ||
      normalizeText(input.workspace) !== normalizeText(old.workspace) ||
      normalizeText(input.binaryPath) !== normalizeText(old.binaryPath) ||
      ((old.kind === "direct" || input.kind === "direct") &&
        oldTokenFingerprint !== newTokenFingerprint);
    const name = normalizeText(input.name) || old.name;
    const entry = this.profileWindows.get(id);
    if (entry && !entry.window.isDestroyed()) {
      const reloads =
        fieldsChanged || input.kind === "relay" || old.kind === "relay";
      if (!reloads) return { ok: true };
      return this.confirmReload(
        { ...entry.profile, name },
        entry.window,
        entry.hasUnsavedEdits,
      );
    }
    const relay = this.relayWindows.get(id);
    if (relay && !relay.window.isDestroyed()) {
      const reloads =
        input.kind !== old.kind ||
        (input.kind === "relay" &&
          url !== old.url);
      if (!reloads) return { ok: true };
      return this.confirmReload({ ...old, name }, relay.window, true, true);
    }
    return { ok: true };
  }

  /// Update live windows after the Hub edits a saved profile. Connection
  /// fields that changed reopen the host so the new target takes effect;
  /// a rename only updates the title. Returns an error message when live
  /// application was blocked or failed; the profile is already stored.
  async handleProfileSaved(
    profile: ConnectionProfile,
    confirmed = false,
    clearToken = false,
  ): Promise<string | undefined> {
    const currentTokenFingerprint =
      profile.kind === "direct" ? this.directTokenFingerprint(profile.id) : undefined;

    // A save during an in-flight connect must not let the old target mount.
    const inflight = this.connectingPromises.get(profile.id);
    const connecting = this.connectingProfiles.get(profile.id);
    if (
      inflight &&
      connecting &&
      this.connectionFieldsChanged(
        connecting.profile,
        profile,
        connecting.tokenFingerprint,
        currentTokenFingerprint,
      )
    ) {
      this.bumpConnectGeneration(profile.id);
      const connectingWin =
        this.connectingWindows.get(profile.id) ??
        this.profileWindows.get(profile.id)?.window;
      if (connectingWin && !connectingWin.isDestroyed()) {
        connectingWin.destroy();
      }
      try {
        await inflight;
      } catch {
        // The stale connection reports its own cancellation.
      }
      if (connecting.profile.kind === "direct" && connecting.tokenFingerprint !== currentTokenFingerprint) {
        await this.clearDirectSessionCookies(profile.id);
      }
      const res = await this.connectProfile(profile.id, { newWindow: true });
      return res.ok ? undefined : (res.error ?? "连接配置已更新，重新连接失败");
    }

    const entry = this.profileWindows.get(profile.id);
    if (entry && !entry.window.isDestroyed()) {
      const previous = entry.profile;
      const connectionChanged = this.connectionFieldsChanged(
        previous,
        profile,
        entry.tokenFingerprint,
        currentTokenFingerprint,
      );
      if (connectionChanged) {
        if (!confirmed) {
          const confirmRes = this.confirmReload(
            previous,
            entry.window,
            entry.hasUnsavedEdits,
          );
          if (!confirmRes.ok) {
            return confirmRes.error;
          }
        }
        this.profileWindows.delete(profile.id);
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
        if (
          previous.kind === "direct" &&
          entry.tokenFingerprint !== currentTokenFingerprint
        ) {
          await this.clearDirectSessionCookies(profile.id);
        }
        const res = await this.connectProfile(profile.id, { newWindow: true });
        if (!res.ok) return res.error ?? "重新连接失败";
      } else {
        entry.profile = profile;
        entry.window.setTitle(`[${profile.name}] Praxis Desktop`);
        entry.window.webContents.send("desktop:profile-name", profile.name);
      }
    }

    const relay = this.relayWindows.get(profile.id);
    if (relay && !relay.window.isDestroyed()) {
      if (profile.kind !== "relay") {
        if (!confirmed) {
          const confirmRes = this.confirmReload(
            profile,
            relay.window,
            true,
            true,
          );
          if (!confirmRes.ok) return confirmRes.error;
        }
        this.relayWindows.delete(profile.id);
        relay.window.destroy();
        const res = await this.connectProfile(profile.id, { newWindow: true });
        if (!res.ok) return res.error ?? "重新连接失败";
      } else {
        const nextUrl = profile.url ?? "";
        const urlChanged = Boolean(nextUrl) && nextUrl !== relay.url;
        if (urlChanged) {
          let parsed: URL;
          try {
            parsed = new URL(nextUrl);
          } catch {
            return "Relay 地址无效";
          }
          if (!confirmed) {
            const confirmRes = this.confirmReload(
              profile,
              relay.window,
              true,
              true,
            );
            if (!confirmRes.ok) return confirmRes.error;
          }
          const nav = await this.navigateRelayWindow(
            relay,
            parsed.toString(),
            parsed.toString(),
            true,
          );
          if (!nav.ok) {
            // Keep the saved profile on the working address the live window
            // still shows instead of leaving store and window targets apart.
            if (relay.url) {
              try {
                this.store.saveProfile({
                  id: profile.id,
                  name: profile.name,
                  kind: "relay",
                  url: relay.url,
                });
              } catch {
                // The error below still reports the failed navigation.
              }
            }
            relay.name = profile.name;
            relay.window.setTitle(`[${profile.name}] Praxis Relay`);
            return nav.error;
          }
        }
        relay.name = profile.name;
        relay.window.setTitle(`[${profile.name}] Praxis Relay`);
      }
    }

    const hibernated = this.hibernatedProfiles.get(profile.id);
    if (hibernated) {
      const tokenChanged =
        (hibernated.profile.kind === "direct" || profile.kind === "direct") &&
        hibernated.tokenFingerprint !== currentTokenFingerprint;
      const same =
        profile.kind === hibernated.profile.kind &&
        profile.url === hibernated.profile.url &&
        profile.sshHost === hibernated.profile.sshHost &&
        profile.workspace === hibernated.profile.workspace &&
        profile.binaryPath === hibernated.profile.binaryPath &&
        profile.preferredPort === hibernated.profile.preferredPort &&
        !tokenChanged;
      if (same && profile.kind !== "relay") {
        hibernated.profile = profile;
      } else {
        this.hibernatedProfiles.delete(profile.id);
        if (hibernated.gateway) {
          await hibernated.gateway.stop();
        }
        if (tokenChanged && hibernated.profile.kind === "direct") {
          await this.clearDirectSessionCookies(profile.id);
        }
      }
    } else if (clearToken && !entry && !connecting) {
      await this.clearDirectSessionCookies(profile.id);
    }
    return undefined;
  }

  async focusSession(profileId: string, sessionId: string): Promise<void> {
    if (!this.focusProfileWindow(profileId)) {
      const res = await this.connectProfile(profileId, { newWindow: true });
      if (!res.ok) return;
    }
    this.sendActionToProfile(profileId, {
      type: "focus-session",
      sessionId,
    });
  }

  private createRelayWindow(
    profile: ConnectionProfile,
    loadUrl: string,
    storedUrl: string,
  ): Promise<HubConnectResult> {
    const parsed = new URL(loadUrl);
    const boundsKey = `relay:${profile.id}`;
    const saved = this.settingsStore.getWindowBounds(boundsKey);
    const { BrowserWindow: ElectronBrowserWindow, shell } = getElectron();
    const win = new ElectronBrowserWindow({
      width: saved?.width ?? DEFAULT_WIDTH,
      height: saved?.height ?? DEFAULT_HEIGHT,
      x: saved?.x,
      y: saved?.y,
      minWidth: 860,
      minHeight: 600,
      show: false,
      title: `[${profile.name}] Praxis Relay`,
      icon: iconPath(),
      ...buildChromeWindowOptions(),
      webPreferences: {
        // The saved profile's persistent isolated partition keeps paired device
        // credentials across restarts. Remote pages never get a preload, IPC
        // bridge or profile metadata in argv.
        partition: `persist:relay-${profile.id}`,
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
        spellcheck: false,
      },
    });
    const entry: RelayWindowEntry = {
      profileId: profile.id,
      name: profile.name,
      url: storedUrl,
      origin: parsed.origin,
      window: win,
      lastFocusedAt: Date.now(),
      pendingOrigin: parsed.origin,
    };
    this.relayWindows.set(profile.id, entry);
    this.wireBoundsPersistence(win, boundsKey);
    win.on("focus", () => {
      entry.lastFocusedAt = Date.now();
    });
    win.on("page-title-updated", (event) => {
      event.preventDefault();
    });
    win.webContents.setWindowOpenHandler((details) => {
      try {
        const target = new URL(details.url);
        if (target.protocol === "http:" || target.protocol === "https:") {
          void shell.openExternal(details.url);
        }
      } catch {
        // Ignore invalid URLs.
      }
      return { action: "deny" };
    });
    const blockForeignOrigin = (
      event: { preventDefault(): void },
      rawUrl: string,
    ) => {
      try {
        const origin = new URL(rawUrl).origin;
        if (origin !== entry.origin && origin !== entry.pendingOrigin) {
          event.preventDefault();
        }
      } catch {
        event.preventDefault();
      }
    };
    win.webContents.on("will-navigate", (event) => {
      if (!event.isMainFrame) return;
      blockForeignOrigin(event, event.url);
    });
    win.webContents.on("will-redirect", (event) => {
      if (!event.isMainFrame) return;
      blockForeignOrigin(event, event.url);
    });
    win.on("closed", () => {
      if (this.relayWindows.get(profile.id) === entry) {
        this.relayWindows.delete(profile.id);
      }
      this.callbacks?.onStateChanged?.();
    });
    return win
      .loadURL(loadUrl)
      .then(() => {
        entry.origin = parsed.origin;
        entry.pendingOrigin = undefined;
        if (!win.isDestroyed()) {
          if (saved?.maximized) win.maximize();
          win.show();
          win.focus();
        }
        this.syncBadgeAndNotify();
        return { ok: true };
      })
      .catch((err: unknown) => {
        this.relayWindows.delete(profile.id);
        if (!win.isDestroyed()) win.destroy();
        const message =
          err instanceof Error ? `加载 Relay 页面失败: ${err.message}` : "加载 Relay 页面失败";
        this.lastError = { profileId: profile.id, message };
        return { ok: false, error: message };
      });
  }

  private async navigateRelayWindow(
    entry: RelayWindowEntry,
    loadUrl: string,
    storedUrl: string,
    allowOriginChange = false,
  ): Promise<HubConnectResult> {
    const parsed = new URL(loadUrl);
    if (!allowOriginChange && parsed.origin !== entry.origin) {
      return { ok: false, error: "Relay 地址与已打开主机的站点不一致" };
    }
    entry.pendingOrigin = parsed.origin;
    try {
      await entry.window.loadURL(loadUrl);
    } catch (err) {
      entry.pendingOrigin = undefined;
      if (!entry.window.isDestroyed() && entry.url) {
        await entry.window.loadURL(entry.url).catch(() => {});
      }
      const message =
        err instanceof Error ? `加载 Relay 页面失败: ${err.message}` : "加载 Relay 页面失败";
      this.lastError = { profileId: entry.profileId, message };
      return { ok: false, error: message };
    }
    entry.origin = parsed.origin;
    entry.url = storedUrl;
    entry.pendingOrigin = undefined;
    return { ok: true };
  }

  private async openRelayProfile(
    profile: ConnectionProfile,
    opts?: HubConnectOptions,
  ): Promise<HubConnectResult> {
    if (this.deletedProfileIds.has(profile.id)) {
      return { ok: false, error: "配置已删除" };
    }
    if (this.focusProfileWindow(profile.id)) {
      if (opts?.sideBySide) {
        const anchor = this.getMostRecentHostKey(profile.id);
        if (anchor) this.tileProfileWindows(anchor, profile.id);
      }
      if (!opts?.newWindow) this.closeHubWindow();
      return { ok: true };
    }
    const anchor = opts?.sideBySide ? this.getMostRecentHostKey(profile.id) : undefined;
    const url = profile.url ?? "";
    let parsed: URL;
    try {
      parsed = new URL(url);
    } catch {
      return { ok: false, error: "Relay 地址无效" };
    }
    const res = await this.createRelayWindow(
      profile,
      parsed.toString(),
      parsed.toString(),
    );
    if (!res.ok) return res;
    this.store.touchProfile(profile.id);
    if (opts?.sideBySide) {
      this.tileProfileWindows(anchor, profile.id);
    }
    if (!opts?.newWindow) this.closeHubWindow();
    return { ok: true };
  }

  /// Open a Hosted invite once in the saved profile's persistent isolated
  /// partition so pairing credentials survive closing the window. The invite
  /// fragment is only passed to loadURL; the stored profile and entry URL keep
  /// the sanitized paired address.
  async openRelayInvite(input: {
    url: string;
    name?: string;
    profileId: string;
  }): Promise<HubConnectResult> {
    let url: string;
    try {
      url = relayInviteUrl(input.url);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.lastError = { message };
      return { ok: false, error: message };
    }
    let profile: ConnectionProfile;
    try {
      profile = this.store.getProfileForConnect(input.profileId);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.lastError = { profileId: input.profileId, message };
      return { ok: false, error: message };
    }
    if (profile.kind !== "relay" || !profile.url) {
      return { ok: false, error: "所选配置不是 Relay 主机" };
    }
    if (new URL(url).origin !== new URL(profile.url).origin) {
      return { ok: false, error: "邀请链接与所选 Relay 配置的站点不一致" };
    }
    const name = input.name?.trim() || profile.name;
    const existing = this.relayWindows.get(profile.id);
    if (existing && !existing.window.isDestroyed()) {
      const confirmRes = this.confirmReload(profile, existing.window, true, true);
      if (!confirmRes.ok) return { ok: false, error: confirmRes.error };
      const res = await this.navigateRelayWindow(existing, url, profile.url);
      if (!res.ok) return res;
      existing.name = name;
      existing.window.setTitle(`[${name}] Praxis Relay`);
      if (existing.window.isMinimized()) existing.window.restore();
      existing.window.show();
      existing.window.focus();
      existing.lastFocusedAt = Date.now();
      this.closeHubWindow();
      return { ok: true };
    }
    const res = await this.createRelayWindow({ ...profile, name }, url, profile.url);
    if (!res.ok) return res;
    this.store.touchProfile(profile.id);
    this.closeHubWindow();
    return { ok: true };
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
    const relay = this.relayWindows.get(profileId);
    if (relay && !relay.window.isDestroyed()) {
      if (relay.window.isMinimized()) {
        relay.window.restore();
      }
      relay.window.show();
      relay.window.focus();
      relay.lastFocusedAt = Date.now();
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
      const session = waitingDecision.busyState.activeSessions?.find(
        (item) => item.waitingDecision,
      );
      if (session) {
        this.sendActionToProfile(waitingDecision.profile.id, {
          type: "focus-session",
          sessionId: session.id,
        });
      }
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
      if (opts?.sideBySide) {
        return inflight.then((res) => {
          if (res.ok) {
            const anchor = this.getMostRecentHostKey(profileId);
            if (anchor) this.tileProfileWindows(anchor, profileId);
          }
          return res;
        });
      }
      return inflight;
    }
    let requested: ConnectionProfile;
    try {
      requested = this.store.getProfileForConnect(profileId);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.lastError = { profileId, message };
      return { ok: false, error: message };
    }
    if (requested.kind === "relay") {
      return this.openRelayProfile(requested, opts);
    }
    if (this.focusProfileWindow(profileId)) {
      if (opts?.sideBySide) {
        const anchor = this.getMostRecentHostKey(profileId);
        if (anchor) this.tileProfileWindows(anchor, profileId);
      }
      if (!opts?.newWindow) {
        this.closeHubWindow();
      }
      return { ok: true };
    }
    if (opts?.sideBySide) {
      const anchor = this.getMostRecentHostKey(profileId);
      if (anchor) this.sideBySideAnchors.set(profileId, anchor);
    }

    const generation = this.connectGeneration(profileId);
    this.connectingProfiles.set(profileId, {
      profile: requested,
      tokenFingerprint:
        requested.kind === "direct"
          ? this.directTokenFingerprint(profileId)
          : undefined,
    });
    const promise = (async (): Promise<HubConnectResult> => {
      try {
        const profile = this.store.getProfileForConnect(profileId);
        const hibernated = this.hibernatedProfiles.get(profileId);
        if (hibernated) {
          this.hibernatedProfiles.delete(profileId);
          const canReuseTunnel =
            profile.kind === "direct"
              ? hibernated.profile.kind === "direct" &&
                hibernated.profile.url === profile.url &&
                hibernated.tokenFingerprint ===
                  this.directTokenFingerprint(profileId)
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
            if (this.connectGeneration(profileId) !== generation) {
              return { ok: false, error: "连接配置已更新，正在重新连接" };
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
              generation,
            });
          }
          if (hibernated.gateway) {
            await hibernated.gateway.stop();
          }
        }
        if (this.connectGeneration(profileId) !== generation) {
          return { ok: false, error: "连接配置已更新，正在重新连接" };
        }
        return await this.connectResolvedProfile(profile, opts, generation);
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        this.lastError = { profileId, message };
        return { ok: false, error: message };
      }
    })().finally(() => {
      this.connectingPromises.delete(profileId);
      this.connectingProfiles.delete(profileId);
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
    generation = this.connectGeneration(profile.id),
  ): Promise<HubConnectResult> {
    if (profile.kind === "relay") {
      return this.openRelayProfile(profile, opts);
    }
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
        if (this.connectGeneration(profile.id) !== generation) {
          return { ok: false, error: "连接配置已更新，正在重新连接" };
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
          generation,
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
      if (this.connectGeneration(profile.id) !== generation) {
        cleanupConnecting();
        if (!win.isDestroyed()) {
          win.destroy();
        }
        await gateway.stop();
        return { ok: false, error: "连接配置已更新，正在重新连接" };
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
      generation,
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
    generation?: number;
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
      generation,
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
    if (
      generation !== undefined &&
      this.connectGeneration(profile.id) !== generation
    ) {
      if (existingWindow && !existingWindow.isDestroyed()) {
        existingWindow.destroy();
      }
      if (gateway) {
        await gateway.stop();
      }
      return { ok: false, error: "连接配置已更新，正在重新连接" };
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
      tokenFingerprint:
        profile.kind === "direct"
          ? this.directTokenFingerprint(profile.id)
          : undefined,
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

    if (
      generation !== undefined &&
      this.connectGeneration(profile.id) !== generation
    ) {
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
      return { ok: false, error: "连接配置已更新，正在重新连接" };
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
    if (opts?.sideBySide) {
      const anchor = this.sideBySideAnchors.get(profile.id);
      this.sideBySideAnchors.delete(profile.id);
      this.tileProfileWindows(anchor, profile.id);
    }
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

  /// Ask before deleting a running host configuration would destroy a window
  /// with unsaved edits (or any live Relay page whose state cannot be read).
  confirmProfileDelete(profileId: string): { ok: boolean; error?: string } {
    const entry = this.profileWindows.get(profileId);
    if (entry && !entry.window.isDestroyed() && entry.hasUnsavedEdits) {
      const choice = getElectron().dialog.showMessageBoxSync(entry.window, {
        type: "warning",
        title: "确认删除主机配置",
        message: `主机「${entry.profile.name}」存在未保存的文件编辑或消息草稿`,
        detail:
          "删除配置会关闭该主机窗口，未保存的文件编辑和未发送的消息草稿将会丢失。建议先返回保存后再删除。",
        buttons: ["取消并返回保存", "仍要删除"],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
      });
      if (choice !== 1) {
        this.focusProfileWindow(profileId);
        return { ok: false, error: "该主机存在未保存的文件编辑或消息草稿，已取消删除" };
      }
    }
    const relay = this.relayWindows.get(profileId);
    if (relay && !relay.window.isDestroyed()) {
      const choice = getElectron().dialog.showMessageBoxSync(relay.window, {
        type: "warning",
        title: "确认删除 Relay 主机配置",
        message: `Relay「${relay.name}」窗口仍在运行`,
        detail: "删除配置会关闭该 Relay 窗口，页面内尚未提交的内容可能丢失。",
        buttons: ["取消", "仍要删除"],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
      });
      if (choice !== 1) {
        this.focusProfileWindow(profileId);
        return { ok: false, error: "已取消删除 Relay 主机配置" };
      }
    }
    return { ok: true };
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

      const relay = this.relayWindows.get(profileId);
      if (relay) {
        this.relayWindows.delete(profileId);
        if (!relay.window.isDestroyed()) {
          relay.window.destroy();
        }
      }
    } finally {
      this.deletedProfileIds.delete(profileId);
      this.syncBadgeAndNotify();
    }
  }

  hibernateProfileWindow(profileId: string): { ok: boolean; error?: string } {
    if (this.relayWindows.has(profileId)) {
      return { ok: false, error: "Relay 窗口不支持休眠" };
    }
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
      tokenFingerprint: entry.tokenFingerprint,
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
        waitingSessions: (entry.busyState.activeSessions ?? [])
          .filter((item) => item.waitingDecision)
          .map((item) => ({ sessionId: item.id, title: item.title })),
      });
    }
    for (const [profileId, relay] of this.relayWindows.entries()) {
      if (relay.window.isDestroyed()) continue;
      summaries.push({
        profileId,
        name: relay.name,
        kind: "relay",
        busyCount: 0,
        decisionCount: 0,
        gatewayCrashed: false,
        hibernated: false,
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
    entry.window.webContents.send("desktop:profile-name", entry.profile.name);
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
    this.connectingProfiles.clear();
    const entries = Array.from(this.profileWindows.values());
    this.profileWindows.clear();
    const hibernatedEntries = Array.from(this.hibernatedProfiles.values());
    this.hibernatedProfiles.clear();
    const relayEntries = Array.from(this.relayWindows.values());
    this.relayWindows.clear();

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
      ...relayEntries.map(async (entry) => {
        if (entry.window.isDestroyed()) return;
        this.saveWindowBoundsNow(entry.window, `relay:${entry.profileId}`);
        entry.window.destroy();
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
