import type { BrowserWindow, WebContentsView } from "electron";
import type {
  DesktopBrowserConsoleEntry,
  DesktopBrowserState,
  DesktopRect,
} from "../shared/types";

const MAX_CONSOLE_ENTRIES = 100;
const EMIT_THROTTLE_MS = 80;
const HIDDEN_IDLE_DESTROY_MS = 5 * 60_000;
const SCHEME_PREFIX_RE = /^[a-zA-Z][a-zA-Z\d+\-.]*:\/\/|^[a-zA-Z][a-zA-Z\d+\-]*:/;
const LOCALHOST_PREFIX_RE = /^(localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(:\d+)?(\/|\?|#|$)/i;
const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;

function areBrowserStatesEqual(
  a: DesktopBrowserState | null,
  b: DesktopBrowserState,
): boolean {
  if (!a) return false;
  return (
    a.visible === b.visible &&
    a.url === b.url &&
    a.title === b.title &&
    a.loading === b.loading &&
    a.canGoBack === b.canGoBack &&
    a.canGoForward === b.canGoForward &&
    a.errorCount === b.errorCount
  );
}

function getElectron(): typeof import("electron") {
  // Lazy-load so pure helpers remain unit-testable under Bun without Electron.
  return require("electron") as typeof import("electron");
}

export function validateBrowserUrl(rawUrl: string): string {
  if (typeof rawUrl !== "string") {
    throw new Error("URL 必须为字符串");
  }
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    throw new Error("URL 不能为空");
  }
  if (CONTROL_CHAR_RE.test(trimmed)) {
    throw new Error("URL 不能包含控制字符");
  }

  let candidate: string;
  if (LOCALHOST_PREFIX_RE.test(trimmed)) {
    candidate = `http://${trimmed}`;
  } else if (!SCHEME_PREFIX_RE.test(trimmed)) {
    if (
      !trimmed.startsWith("/") &&
      trimmed.includes(".") &&
      !/\s/.test(trimmed)
    ) {
      candidate = `https://${trimmed}`;
    } else {
      throw new Error("无效的 URL，仅支持 http:// 或 https://");
    }
  } else {
    candidate = trimmed;
  }

  let parsed: URL;
  try {
    parsed = new URL(candidate);
  } catch {
    throw new Error("无效的 URL 格式");
  }

  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error(`不允许的协议 ${parsed.protocol}，仅支持 http:// 或 https://`);
  }
  if (!parsed.hostname) {
    throw new Error("URL 缺少主机名");
  }

  return parsed.toString();
}

export function clampBounds(
  bounds: DesktopRect,
  contentSize: { width: number; height: number },
): DesktopRect {
  const maxW = Number.isFinite(contentSize.width)
    ? Math.max(0, Math.floor(contentSize.width))
    : 0;
  const maxH = Number.isFinite(contentSize.height)
    ? Math.max(0, Math.floor(contentSize.height))
    : 0;

  const rawX = Number.isFinite(bounds.x) ? Math.round(bounds.x) : 0;
  const rawY = Number.isFinite(bounds.y) ? Math.round(bounds.y) : 0;
  const rawW = Number.isFinite(bounds.width) ? Math.round(bounds.width) : 0;
  const rawH = Number.isFinite(bounds.height) ? Math.round(bounds.height) : 0;

  const x = Math.min(maxW, Math.max(0, rawX));
  const y = Math.min(maxH, Math.max(0, rawY));
  const width = Math.min(maxW - x, Math.max(0, rawW));
  const height = Math.min(maxH - y, Math.max(0, rawH));

  return { x, y, width, height };
}

export interface PortProxyAuth {
  origin: string;
  authorization?: string;
  cookie?: string;
}

export interface EmbeddedBrowserControllerOptions {
  getPortProxyAuth?: () => Promise<PortProxyAuth | null>;
}

export function applyPortProxyAuthHeaders(
  requestUrl: string,
  requestHeaders: Record<string, string | string[]>,
  auth: PortProxyAuth | null,
): Record<string, string | string[]> | null {
  if (!auth) return null;
  let parsed: URL;
  try {
    parsed = new URL(requestUrl);
  } catch {
    return null;
  }
  const normalizedProtocol =
    parsed.protocol === "ws:"
      ? "http:"
      : parsed.protocol === "wss:"
        ? "https:"
        : parsed.protocol;
  if (normalizedProtocol !== "http:" && normalizedProtocol !== "https:") {
    return null;
  }
  const requestOrigin = `${normalizedProtocol}//${parsed.host}`;
  if (
    requestOrigin !== auth.origin ||
    !parsed.pathname.startsWith("/api/ports/")
  ) {
    return null;
  }

  const headers: Record<string, string | string[]> = { ...requestHeaders };
  const hasAuthorization = Object.keys(headers).some(
    (key) => key.toLowerCase() === "authorization",
  );
  if (auth.authorization) {
    if (!hasAuthorization) {
      headers.Authorization = auth.authorization;
      return headers;
    }
    if (!auth.cookie) {
      return null;
    }
  }
  if (auth.cookie) {
    const cookieKey = Object.keys(headers).find(
      (key) => key.toLowerCase() === "cookie",
    );
    const existingCookie = cookieKey ? headers[cookieKey] : undefined;
    const existingStr = Array.isArray(existingCookie)
      ? existingCookie.join("; ")
      : existingCookie;
    const trimmedExisting = existingStr?.trim();
    if (cookieKey && cookieKey !== "Cookie") {
      delete headers[cookieKey];
    }
    headers.Cookie = trimmedExisting
      ? `${trimmedExisting}; ${auth.cookie}`
      : auth.cookie;
    return headers;
  }
  return null;
}

export class EmbeddedBrowserController {
  private view: WebContentsView | null = null;
  private webRequestSession: Electron.Session | null = null;
  private attached = false;
  private disposed = false;
  private consoleEntries: DesktopBrowserConsoleEntry[] = [];
  private currentUrl = "";
  private currentTitle = "";
  private loading = false;
  private lastBounds: DesktopRect | null = null;
  private lastAppliedBounds: DesktopRect | null = null;
  private lastEmittedState: DesktopBrowserState | null = null;
  private emitTimer: ReturnType<typeof setTimeout> | null = null;
  private idleDestroyTimer: ReturnType<typeof setTimeout> | null = null;

  private readonly onHostResize = () => {
    if (!this.attached || !this.view || this.view.webContents.isDestroyed()) {
      return;
    }
    this.applyBounds(this.view.getBounds());
  };

  constructor(
    private readonly hostWindow: BrowserWindow,
    private readonly profileId: string,
    private readonly onStateChange: (state: DesktopBrowserState) => void,
    private readonly options?: EmbeddedBrowserControllerOptions,
  ) {
    this.hostWindow.on("resize", this.onHostResize);
  }

  getState(): DesktopBrowserState {
    const wc =
      this.view && !this.view.webContents.isDestroyed()
        ? this.view.webContents
        : null;
    return {
      visible: this.attached && !this.disposed,
      url: wc ? wc.getURL() || this.currentUrl : this.currentUrl,
      title: wc ? wc.getTitle() || this.currentTitle : this.currentTitle,
      loading: this.loading,
      canGoBack: wc ? wc.navigationHistory.canGoBack() : false,
      canGoForward: wc ? wc.navigationHistory.canGoForward() : false,
      errorCount: this.consoleEntries.length,
    };
  }

  open(
    rawUrl: string,
    bounds: DesktopRect,
  ): { ok: boolean; state?: DesktopBrowserState; error?: string } {
    if (this.disposed || this.hostWindow.isDestroyed()) {
      return { ok: false, error: "宿主窗口已关闭" };
    }

    const targetRawUrl =
      typeof rawUrl === "string" && rawUrl.trim() === "" && this.currentUrl
        ? this.currentUrl
        : rawUrl;

    let validatedUrl: string;
    try {
      validatedUrl = validateBrowserUrl(targetRawUrl);
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }

    this.clearIdleDestroyTimer();

    const view = this.ensureView();
    if (!this.attached) {
      this.hostWindow.contentView.addChildView(view);
      this.attached = true;
    }
    this.lastBounds = bounds;
    this.applyBounds(bounds);

    const activeUrl = view.webContents.getURL();
    const shouldSkipLoad =
      activeUrl === validatedUrl ||
      (this.loading && this.currentUrl === validatedUrl);
    if (!shouldSkipLoad) {
      this.currentUrl = validatedUrl;
      void view.webContents.loadURL(validatedUrl).catch(() => {
        // Navigation failures are reported via did-fail-load.
      });
    }

    const state = this.emitStateNow();
    return { ok: true, state };
  }

  setBounds(bounds: DesktopRect): void {
    if (this.disposed || this.hostWindow.isDestroyed()) {
      return;
    }
    this.lastBounds = bounds;
    if (!this.attached || !this.view || this.view.webContents.isDestroyed()) {
      return;
    }
    this.applyBounds(bounds);
  }

  private hiddenForTray = false;

  restoreFromTray(): void {
    if (!this.hiddenForTray || this.disposed) return;
    this.hiddenForTray = false;
    if (!this.attached && this.lastBounds) this.open(this.getState().url, this.lastBounds);
  }

  hide(restoreOnShow = false): void {
    if (this.disposed) return;
    this.hiddenForTray = restoreOnShow && this.attached;
    if (this.view && this.attached && !this.hostWindow.isDestroyed()) {
      try {
        this.hostWindow.contentView.removeChildView(this.view);
      } catch {
        // Ignore if hostWindow contentView already detached the child.
      }
    }
    this.attached = false;
    this.scheduleIdleDestroy();
    this.emitState();
  }

  navigate(rawUrl: string): { ok: boolean; error?: string } {
    if (this.disposed || this.hostWindow.isDestroyed()) {
      return { ok: false, error: "宿主窗口已关闭" };
    }

    let validatedUrl: string;
    try {
      validatedUrl = validateBrowserUrl(rawUrl);
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }

    this.clearIdleDestroyTimer();

    const view = this.ensureView();
    let reattached = false;
    if (!this.attached && this.lastBounds) {
      this.hostWindow.contentView.addChildView(view);
      this.attached = true;
      this.applyBounds(this.lastBounds);
      reattached = true;
    }

    this.currentUrl = validatedUrl;
    void view.webContents.loadURL(validatedUrl).catch(() => {
      // Navigation failures are reported via did-fail-load.
    });
    if (reattached) {
      this.emitStateNow();
    } else {
      this.emitState();
    }
    return { ok: true };
  }

  back(): void {
    if (
      this.disposed ||
      !this.view ||
      this.view.webContents.isDestroyed() ||
      !this.view.webContents.navigationHistory.canGoBack()
    ) {
      return;
    }
    this.view.webContents.navigationHistory.goBack();
  }

  forward(): void {
    if (
      this.disposed ||
      !this.view ||
      this.view.webContents.isDestroyed() ||
      !this.view.webContents.navigationHistory.canGoForward()
    ) {
      return;
    }
    this.view.webContents.navigationHistory.goForward();
  }

  reload(): void {
    if (this.disposed || this.hostWindow.isDestroyed()) {
      return;
    }
    if (!this.view || this.view.webContents.isDestroyed()) {
      if (this.currentUrl && this.lastBounds) {
        this.open(this.currentUrl, this.lastBounds);
      }
      return;
    }
    this.view.webContents.reload();
  }

  async captureScreenshot(): Promise<{
    ok: boolean;
    dataUrl?: string;
    width?: number;
    height?: number;
    error?: string;
  }> {
    if (
      this.disposed ||
      !this.view ||
      !this.attached ||
      this.view.webContents.isDestroyed() ||
      this.hostWindow.isDestroyed()
    ) {
      return { ok: false, error: "内置浏览器未打开" };
    }

    try {
      const img = await this.view.webContents.capturePage();
      const size = img.getSize();
      return {
        ok: true,
        dataUrl: img.toDataURL(),
        width: size.width,
        height: size.height,
      };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  getConsoleErrors(): DesktopBrowserConsoleEntry[] {
    return this.consoleEntries.map((entry) => ({ ...entry }));
  }

  clearConsoleErrors(): void {
    if (this.consoleEntries.length === 0) return;
    this.consoleEntries = [];
    this.emitState();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.clearEmitTimer();
    this.clearIdleDestroyTimer();
    if (!this.hostWindow.isDestroyed()) {
      this.hostWindow.removeListener("resize", this.onHostResize);
    }

    this.destroyView();
    this.lastEmittedState = null;
    this.consoleEntries = [];
    this.loading = false;
  }

  private ensureView(): WebContentsView {
    if (this.view && !this.view.webContents.isDestroyed()) {
      return this.view;
    }

    const { WebContentsView: ElectronWebContentsView } = getElectron();
    const view = new ElectronWebContentsView({
      webPreferences: {
        // Isolated ephemeral partition: never shares cookies or storage with persist:profile-*.
        partition: `browser-preview-${this.profileId}`,
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
        spellcheck: false,
      },
    });
    this.view = view;

    const wc = view.webContents;

    const getPortProxyAuth = this.options?.getPortProxyAuth;
    if (getPortProxyAuth) {
      const ses = wc.session;
      this.webRequestSession = ses;
      ses.webRequest.onBeforeSendHeaders(
        { urls: ["http://*/*", "https://*/*", "ws://*/*", "wss://*/*"] },
        (details, callback) => {
          if (this.disposed || this.view !== view) {
            callback({});
            return;
          }
          let parsed: URL;
          try {
            parsed = new URL(details.url);
          } catch {
            callback({});
            return;
          }
          if (!parsed.pathname.startsWith("/api/ports/")) {
            callback({});
            return;
          }
          void getPortProxyAuth()
            .then((auth) => {
              if (this.disposed || this.view !== view) {
                callback({});
                return;
              }
              const updated = applyPortProxyAuthHeaders(
                details.url,
                details.requestHeaders,
                auth,
              );
              callback(updated ? { requestHeaders: updated } : {});
            })
            .catch(() => {
              callback({});
            });
        },
      );
    }

    wc.setWindowOpenHandler((details) => {
      try {
        const nextUrl = validateBrowserUrl(details.url);
        void wc.loadURL(nextUrl).catch(() => {});
      } catch {
        // Ignore disallowed protocols such as javascript: or file:.
      }
      return { action: "deny" };
    });

    const preventNonHttpNavigation = (
      event: { preventDefault(): void },
      rawUrl: string,
    ) => {
      try {
        const parsed = new URL(rawUrl);
        if (
          parsed.protocol !== "http:" &&
          parsed.protocol !== "https:" &&
          parsed.protocol !== "about:"
        ) {
          event.preventDefault();
        }
      } catch {
        event.preventDefault();
      }
    };

    wc.on("will-navigate", (event) => {
      if (!event.isMainFrame) return;
      preventNonHttpNavigation(event, event.url);
    });

    wc.on("will-redirect", (event) => {
      if (!event.isMainFrame) return;
      preventNonHttpNavigation(event, event.url);
    });

    wc.on("did-start-navigation", (_event, url, isInPlace, isMainFrame) => {
      if (!isMainFrame || isInPlace) return;
      this.consoleEntries = [];
      if (url.startsWith("http://") || url.startsWith("https://")) {
        this.currentUrl = url;
      }
      this.emitState();
    });

    wc.on("did-start-loading", () => {
      this.loading = true;
      this.emitState();
    });

    wc.on("did-stop-loading", () => {
      this.loading = false;
      this.currentUrl = wc.getURL() || this.currentUrl;
      this.currentTitle = wc.getTitle() || this.currentTitle;
      this.emitState();
    });

    wc.on("did-finish-load", () => {
      this.loading = false;
      this.currentUrl = wc.getURL() || this.currentUrl;
      this.currentTitle = wc.getTitle() || this.currentTitle;
      this.emitState();
    });

    wc.on("page-title-updated", (_event, title) => {
      this.currentTitle = title;
      this.emitState();
    });

    wc.on("did-navigate", (_event, url) => {
      this.currentUrl = url;
      this.emitState();
    });

    wc.on("did-navigate-in-page", (_event, url) => {
      this.currentUrl = url;
      this.emitState();
    });

    wc.on(
      "console-message",
      (details, legacyLevel, legacyMessage, legacyLine, legacySourceId) => {
        const numericLevel =
          typeof legacyLevel === "number"
            ? legacyLevel
            : details.level === "error"
              ? 3
              : details.level === "warning"
                ? 2
                : details.level === "info"
                  ? 1
                  : 0;
        if (numericLevel < 2) return;

        const message =
          typeof details?.message === "string"
            ? details.message
            : legacyMessage ?? "";
        const source =
          typeof details?.sourceId === "string" && details.sourceId
            ? details.sourceId
            : legacySourceId || undefined;
        const line =
          typeof details?.lineNumber === "number" && details.lineNumber > 0
            ? details.lineNumber
            : typeof legacyLine === "number" && legacyLine > 0
              ? legacyLine
              : undefined;

        this.pushConsoleEntry({
          level: numericLevel >= 3 || details?.level === "error" ? "error" : "warn",
          message,
          source,
          line,
          timestamp: Date.now(),
        });
      },
    );

    wc.on(
      "did-fail-load",
      (_event, errorCode, errorDescription, validatedURL, isMainFrame) => {
        // -3 is ERR_ABORTED (triggered by normal navigation cancellation / redirects).
        if (errorCode === -3) return;
        if (isMainFrame) {
          this.loading = false;
        }
        this.pushConsoleEntry({
          level: "error",
          message: `页面加载失败 (${errorCode}): ${errorDescription}${isMainFrame ? "" : " [子资源]"}`,
          source: validatedURL || undefined,
          timestamp: Date.now(),
        });
      },
    );

    wc.on("render-process-gone", () => {
      if (this.disposed || this.view !== view) return;
      this.clearIdleDestroyTimer();
      this.destroyView();
      this.emitState();
    });

    return view;
  }

  private applyBounds(bounds: DesktopRect): void {
    if (!this.view || this.hostWindow.isDestroyed()) return;
    const [width, height] = this.hostWindow.getContentSize();
    const clamped = clampBounds(bounds, {
      width: width ?? 0,
      height: height ?? 0,
    });
    if (
      this.lastAppliedBounds &&
      this.lastAppliedBounds.x === clamped.x &&
      this.lastAppliedBounds.y === clamped.y &&
      this.lastAppliedBounds.width === clamped.width &&
      this.lastAppliedBounds.height === clamped.height
    ) {
      return;
    }
    this.lastAppliedBounds = clamped;
    this.view.setBounds(clamped);
  }

  private pushConsoleEntry(entry: DesktopBrowserConsoleEntry): void {
    if (this.consoleEntries.length >= MAX_CONSOLE_ENTRIES) {
      this.consoleEntries.shift();
    }
    this.consoleEntries.push(entry);
    this.emitState();
  }

  private clearEmitTimer(): void {
    if (this.emitTimer) {
      clearTimeout(this.emitTimer);
      this.emitTimer = null;
    }
  }

  private clearIdleDestroyTimer(): void {
    if (this.idleDestroyTimer) {
      clearTimeout(this.idleDestroyTimer);
      this.idleDestroyTimer = null;
    }
  }

  private scheduleIdleDestroy(): void {
    this.clearIdleDestroyTimer();
    if (this.disposed || this.attached || !this.view) return;
    this.idleDestroyTimer = setTimeout(() => {
      this.idleDestroyTimer = null;
      if (this.disposed || this.attached || !this.view) return;
      this.destroyView();
      this.emitState();
    }, HIDDEN_IDLE_DESTROY_MS);
    this.idleDestroyTimer.unref?.();
  }

  private destroyView(): void {
    this.loading = false;
    this.lastAppliedBounds = null;
    if (this.webRequestSession) {
      try {
        this.webRequestSession.webRequest.onBeforeSendHeaders(null);
      } catch {
        // Ignore cleanup failures if session is already torn down.
      }
      this.webRequestSession = null;
    }
    const view = this.view;
    if (!view) {
      this.attached = false;
      return;
    }
    if (!view.webContents.isDestroyed()) {
      try {
        this.currentUrl = view.webContents.getURL() || this.currentUrl;
        this.currentTitle = view.webContents.getTitle() || this.currentTitle;
      } catch {
        // Ignore read failures on crashed/closing webContents.
      }
    }
    if (this.attached && !this.hostWindow.isDestroyed()) {
      try {
        this.hostWindow.contentView.removeChildView(view);
      } catch {
        // Ignore detach failures during teardown.
      }
    }
    this.attached = false;
    if (!view.webContents.isDestroyed()) {
      try {
        view.webContents.close();
      } catch {
        // Ignore close failures during teardown.
      }
    }
    this.view = null;
  }

  private emitStateNow(): DesktopBrowserState {
    this.clearEmitTimer();
    const state = this.getState();
    if (!this.disposed && !areBrowserStatesEqual(this.lastEmittedState, state)) {
      this.lastEmittedState = state;
      this.onStateChange(state);
    }
    return state;
  }

  private emitState(): void {
    if (this.disposed || this.emitTimer) return;
    this.emitTimer = setTimeout(() => {
      this.emitTimer = null;
      if (this.disposed) return;
      const state = this.getState();
      if (!areBrowserStatesEqual(this.lastEmittedState, state)) {
        this.lastEmittedState = state;
        this.onStateChange(state);
      }
    }, EMIT_THROTTLE_MS);
    this.emitTimer.unref?.();
  }
}
