import { PresetPicker, useToolShelf, type ShelfItem } from "./ToolShelf";
import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertCircle,
  ArrowLeft,
  ArrowRight,
  Bug,
  Camera,
  ChevronDown,
  ChevronUp,
  Globe,
  Loader2,
  RefreshCw,
  Trash2,
} from "lucide-react";
import type {
  DesktopBrowserConsoleEntry,
  DesktopRect,
  PraxisDesktopBridge,
} from "../types/desktop";
import { useAppStore } from "../stores/app";

export interface NativeBrowserPanelProps {
  sessionId: string | null;
  desktopBridge: PraxisDesktopBridge;
  initialUrl?: string | null;
  initialUrlNonce?: number;
  onInitialUrlHandled?: (nonce: number) => void;
  suspended?: boolean;
}

function normalizeBrowserUrl(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  if (/^:\d+/.test(trimmed)) return `http://127.0.0.1${trimmed}`;
  if (/^\d+$/.test(trimmed)) return `http://127.0.0.1:${trimmed}`;
  if (/^https?:\/\//i.test(trimmed)) return trimmed;
  if (/^(localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(?::\d+)?(\/|$)/i.test(trimmed)) {
    return `http://${trimmed}`;
  }
  return `https://${trimmed}`;
}

function measureRect(el: HTMLElement): DesktopRect {
  const r = el.getBoundingClientRect();
  return {
    x: Math.round(r.left),
    y: Math.round(r.top),
    width: Math.max(0, Math.round(r.width)),
    height: Math.max(0, Math.round(r.height)),
  };
}

export const NativeBrowserPanel: React.FC<NativeBrowserPanelProps> = ({
  sessionId,
  desktopBridge,
  initialUrl,
  initialUrlNonce,
  onInitialUrlHandled,
  suspended = false,
}) => {
  const browserState = useAppStore((s) => s.nativeBrowserState);
  const setNativeBrowserState = useAppStore((s) => s.setNativeBrowserState);
  const pushToast = useAppStore((s) => s.pushToast);

  const bookmarks = useToolShelf<ShelfItem>("browser");
  function bookmark(raw: string) {
    if (!URL.canParse(raw)) return null;
    const url = new URL(raw);
    if (!["http:","https:"].includes(url.protocol) || url.username || url.password) return null;
    url.search = "";
    url.hash = "";
    return {id:url.href, name:url.host + url.pathname};
  }
  const [activeUrl, setActiveUrl] = useState<string>(
    () => initialUrl || browserState?.url || "",
  );
  const [urlInput, setUrlInput] = useState<string>(
    () => initialUrl || browserState?.url || "",
  );
  const [consoleOpen, setConsoleOpen] = useState(false);
  const [consoleEntries, setConsoleEntries] = useState<DesktopBrowserConsoleEntry[]>([]);
  const [loadingConsole, setLoadingConsole] = useState(false);
  const [capturingMode, setCapturingMode] = useState<"screenshot" | "fix" | null>(null);

  const viewportRef = useRef<HTMLDivElement | null>(null);
  const urlInputRef = useRef<HTMLInputElement | null>(null);
  const openedRef = useRef(false);
  const lastBoundsRef = useRef<DesktopRect | null>(null);
  const activeUrlRef = useRef(activeUrl);
  activeUrlRef.current = activeUrl;
  const suspendedRef = useRef(suspended);
  suspendedRef.current = suspended;
  const rafRef = useRef<number | null>(null);

  // Sync external browserState URL into activeUrl and address bar when user navigates inside WebContentsView
  useEffect(() => {
    const url = browserState?.url;
    if (!url) return;
    const entry = bookmark(url);
    if (entry) bookmarks.remember(entry);
    activeUrlRef.current = url;
    setActiveUrl(url);
    if (document.activeElement !== urlInputRef.current) {
      setUrlInput(url);
    }
  }, [browserState?.url]);

  // Reset local open state if native view went away unexpectedly (e.g. render-process-gone)
  useEffect(() => {
    if (browserState?.visible === false && !suspendedRef.current) {
      openedRef.current = false;
      lastBoundsRef.current = null;
    }
  }, [browserState?.visible]);

  const syncViewportBounds = useCallback(() => {
    if (rafRef.current !== null) {
      cancelAnimationFrame(rafRef.current);
    }
    rafRef.current = requestAnimationFrame(() => {
      rafRef.current = null;
      const el = viewportRef.current;
      if (!el || suspendedRef.current || !activeUrlRef.current) return;
      const rect = measureRect(el);
      if (rect.width < 10 || rect.height < 10) {
        if (openedRef.current) {
          openedRef.current = false;
          lastBoundsRef.current = null;
          void desktopBridge.browserHide().catch(() => {});
        }
        return;
      }
      if (!openedRef.current) {
        openedRef.current = true;
        lastBoundsRef.current = rect;
        void desktopBridge
          .browserOpen(activeUrlRef.current, rect)
          .then((res) => {
            if (!res.ok) {
              openedRef.current = false;
              lastBoundsRef.current = null;
              return;
            }
            if (res.state) {
              setNativeBrowserState(res.state);
            }
          })
          .catch(() => {
            openedRef.current = false;
            lastBoundsRef.current = null;
          });
      } else {
        const prev = lastBoundsRef.current;
        if (
          !prev ||
          prev.x !== rect.x ||
          prev.y !== rect.y ||
          prev.width !== rect.width ||
          prev.height !== rect.height
        ) {
          lastBoundsRef.current = rect;
          void desktopBridge.browserSetBounds(rect).catch(() => {});
        }
      }
    });
  }, [desktopBridge, setNativeBrowserState]);

  // Handle incoming initialUrl requests (e.g. from PortsPanel)
  useEffect(() => {
    if (!initialUrl) return;
    activeUrlRef.current = initialUrl;
    setActiveUrl(initialUrl);
    setUrlInput(initialUrl);
    if (!suspendedRef.current && viewportRef.current) {
      const rect = measureRect(viewportRef.current);
      if (rect.width >= 10 && rect.height >= 10) {
        openedRef.current = true;
        lastBoundsRef.current = rect;
        void desktopBridge
          .browserOpen(initialUrl, rect)
          .then((res) => {
            if (!res.ok) {
              openedRef.current = false;
              lastBoundsRef.current = null;
              return;
            }
            if (res.state) {
              setNativeBrowserState(res.state);
            }
          })
          .catch(() => {
            openedRef.current = false;
            lastBoundsRef.current = null;
          });
      }
    }
    if (initialUrlNonce !== undefined) {
      onInitialUrlHandled?.(initialUrlNonce);
    }
  }, [initialUrl, initialUrlNonce, onInitialUrlHandled, desktopBridge, setNativeBrowserState]);

  // Suspend/resume native WebContentsView when global modals open/close
  useEffect(() => {
    if (suspended) {
      if (rafRef.current !== null) {
        cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      openedRef.current = false;
      lastBoundsRef.current = null;
      void desktopBridge.browserHide().catch(() => {});
      return;
    }
    if (activeUrl) {
      syncViewportBounds();
    }
  }, [suspended, activeUrl, desktopBridge, syncViewportBounds]);

  // Observe container bounds and window resize; always hide on unmount
  useEffect(() => {
    const el = viewportRef.current;
    if (!el) return;

    const ro = new ResizeObserver(() => {
      syncViewportBounds();
    });
    ro.observe(el);

    const onWinChange = () => syncViewportBounds();
    window.addEventListener("resize", onWinChange);

    syncViewportBounds();

    return () => {
      ro.disconnect();
      window.removeEventListener("resize", onWinChange);
      if (rafRef.current !== null) {
        cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      openedRef.current = false;
      lastBoundsRef.current = null;
      void desktopBridge.browserHide().catch(() => {});
    };
  }, [desktopBridge, syncViewportBounds]);

  // Re-sync bounds whenever console drawer toggles
  useEffect(() => {
    syncViewportBounds();
  }, [consoleOpen, syncViewportBounds]);

  const loadConsoleErrors = useCallback(async () => {
    setLoadingConsole(true);
    try {
      const list = await desktopBridge.browserGetConsoleErrors();
      setConsoleEntries(list);
    } catch {
      // ignore
    } finally {
      setLoadingConsole(false);
    }
  }, [desktopBridge]);

  useEffect(() => {
    if (consoleOpen) {
      void loadConsoleErrors();
    }
  }, [consoleOpen, browserState?.errorCount, loadConsoleErrors]);

  const openOrNavigate = async (raw: string) => {
    const normalized = normalizeBrowserUrl(raw);
    if (!normalized) return;
    setActiveUrl(normalized);
    setUrlInput(normalized);

    if (suspended || !viewportRef.current) return;
    const rect = measureRect(viewportRef.current);
    if (rect.width < 10 || rect.height < 10) return;

    const wasOpened = openedRef.current;
    try {
      if (!wasOpened) {
        openedRef.current = true;
        lastBoundsRef.current = rect;
        const res = await desktopBridge.browserOpen(normalized, rect);
        if (!res.ok) {
          openedRef.current = false;
          lastBoundsRef.current = null;
          pushToast("error", res.error || "打开页面失败");
          return;
        }
        if (res.state) {
          setNativeBrowserState(res.state);
        }
      } else {
        const res = await desktopBridge.browserNavigate(normalized);
        if (!res.ok) {
          pushToast("error", res.error || "跳转页面失败");
        }
      }
    } catch (err) {
      if (!wasOpened) {
        openedRef.current = false;
        lastBoundsRef.current = null;
      }
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearConsole = async () => {
    try {
      await desktopBridge.browserClearConsoleErrors();
      setConsoleEntries([]);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const captureAndAttach = async (includeErrors: boolean) => {
    if (capturingMode) return;
    if (!sessionId) {
      pushToast("warn", "请先选择一个会话再发送截图");
      return;
    }
    setCapturingMode(includeErrors ? "fix" : "screenshot");
    try {
      const [shot, errors] = await Promise.all([
        desktopBridge.browserCaptureScreenshot(),
        includeErrors ? desktopBridge.browserGetConsoleErrors() : Promise.resolve([]),
      ]);
      if (!shot.ok || !shot.dataUrl) {
        pushToast("error", shot.error || "截取页面失败");
        return;
      }

      const pageUrl = browserState?.url || activeUrl || "当前页面";
      let text = `请查看内置浏览器页面截图（${pageUrl}）：`;
      if (includeErrors) {
        setConsoleEntries(errors);
        const formattedErrors =
          errors.length > 0
            ? errors
                .slice(-25)
                .map((e) => {
                  const loc = e.source
                    ? ` (${e.source}${e.line ? `:${e.line}` : ""})`
                    : "";
                  return `- [${e.level.toUpperCase()}] ${e.message}${loc}`;
                })
                .join("\n")
            : "（当前未捕获到控制台报错）";
        text = [
          `请结合页面截图与以下控制台报错，排查并修复页面问题（${pageUrl}）：`,
          "",
          "### 控制台日志 / 报错",
          "```",
          formattedErrors,
          "```",
        ].join("\n");
      }

      const st = useAppStore.getState();
      st.enqueueComposerAttach({
        sessionId,
        imageDataUrl: shot.dataUrl,
        text,
      });
      st.selectSession(sessionId);
      st.setViewMode("chat");
      pushToast(
        "ok",
        includeErrors ? "已打包页面截图与报错至输入框" : "已截取页面发送至输入框",
      );
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setCapturingMode(null);
    }
  };

  if (!desktopBridge.supportsNativeBrowser) {
    return (
      <div className="flex h-full items-center justify-center p-6 text-xs" style={{ color: "var(--text-muted)" }}>
        当前环境不支持原生桌面浏览器视图。
      </div>
    );
  }

  const errorCount = browserState?.errorCount ?? consoleEntries.filter((e) => e.level === "error").length;

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden text-xs">
      {/* Top address & action bar */}
      <div
        className="shrink-0 space-y-1.5 border-b p-2"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
      >
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void openOrNavigate(urlInput);
          }}
          className="flex items-center gap-1"
        >
          <button
            type="button"
            disabled={!browserState?.canGoBack}
            onClick={() => void desktopBridge.browserBack()}
            className="rounded border p-1 hover:bg-[var(--bg-hover)] disabled:opacity-35"
            style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
            title="后退"
            aria-label="后退"
          >
            <ArrowLeft size={12} />
          </button>
          <button
            type="button"
            disabled={!browserState?.canGoForward}
            onClick={() => void desktopBridge.browserForward()}
            className="rounded border p-1 hover:bg-[var(--bg-hover)] disabled:opacity-35"
            style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
            title="前进"
            aria-label="前进"
          >
            <ArrowRight size={12} />
          </button>
          <button
            type="button"
            disabled={!activeUrl}
            onClick={() => {
              if (!openedRef.current) {
                syncViewportBounds();
              } else {
                void desktopBridge.browserReload();
              }
            }}
            className="rounded border p-1 hover:bg-[var(--bg-hover)] disabled:opacity-35"
            style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
            title="刷新"
            aria-label="刷新"
          >
            <RefreshCw size={12} className={browserState?.loading ? "animate-spin" : ""} />
          </button>
          <input
            ref={urlInputRef}
            value={urlInput}
            onChange={(e) => setUrlInput(e.target.value)}
            placeholder="输入 URL（如 http://127.0.0.1:3000）按回车打开..."
            className="mono min-w-0 flex-1 rounded border px-2 py-1 text-[11px]"
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-default)",
              color: "var(--text-primary)",
            }}
          />
        </form>
        <PresetPicker label="页面书签" shelf={bookmarks} item={bookmark(activeUrl)} onPick={entry => void openOrNavigate(entry.id)} />
        <div className="flex flex-wrap items-center justify-between gap-1.5">
          <button
            type="button"
            onClick={() => setConsoleOpen((v) => !v)}
            className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: errorCount > 0 ? "var(--danger)" : "var(--border-default)",
              background: errorCount > 0 ? "var(--danger-soft)" : "transparent",
              color: errorCount > 0 ? "var(--danger)" : "var(--text-secondary)",
            }}
            title="展开/收起控制台报错"
          >
            <AlertCircle size={11} />
            <span>控制台</span>
            {errorCount > 0 && <span className="mono tabular font-semibold">{errorCount}</span>}
            {consoleOpen ? <ChevronDown size={11} /> : <ChevronUp size={11} />}
          </button>

          <div className="flex items-center gap-1">
            <button
              type="button"
              disabled={!activeUrl || capturingMode !== null}
              onClick={() => void captureAndAttach(false)}
              className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
              style={{
                borderColor: "var(--border-default)",
                color: "var(--text-primary)",
              }}
              title="截取当前页面并附入对话草稿"
            >
              {capturingMode === "screenshot" ? (
                <Loader2 size={11} className="animate-spin" />
              ) : (
                <Camera size={11} />
              )}
              <span>截图发给 Agent</span>
            </button>
            <button
              type="button"
              disabled={!activeUrl || capturingMode !== null}
              onClick={() => void captureAndAttach(true)}
              className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40"
              style={{
                borderColor: "var(--accent-border)",
                background: "var(--accent-soft)",
                color: "var(--accent)",
              }}
              title="采集截图与控制台报错并让 Agent 修复"
            >
              {capturingMode === "fix" ? (
                <Loader2 size={11} className="animate-spin" />
              ) : (
                <Bug size={11} />
              )}
              <span>截图+报错修</span>
            </button>
          </div>
        </div>
      </div>

      {/* Native WebContentsView host container */}
      <div
        ref={viewportRef}
        className="relative min-h-0 flex-1"
        style={{ background: "var(--bg-canvas)" }}
      >
        {!activeUrl ? (
          <div
            className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center"
            style={{ color: "var(--text-muted)" }}
          >
            <Globe size={22} style={{ color: "var(--accent)" }} />
            <div className="font-medium" style={{ color: "var(--text-secondary)" }}>
              桌面端原生内置浏览器
            </div>
            <div className="max-w-[260px] text-[11px]">
              在上方输入网址并回车，或在「端口」面板点击任意转发端口的「原生浏览器打开」。支持实时控制台采集与一键截图修 Bug。
            </div>
          </div>
        ) : suspended ? (
          <div
            className="flex h-full items-center justify-center p-4 text-center text-[11px]"
            style={{ color: "var(--text-muted)" }}
          >
            原生浏览器视图已暂时隐藏，关闭当前弹窗后自动恢复。
          </div>
        ) : null}
      </div>

      {/* Collapsible Console Errors Drawer */}
      {consoleOpen && (
        <div
          className="flex h-44 shrink-0 flex-col border-t"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
        >
          <div
            className="flex shrink-0 items-center justify-between border-b px-2.5 py-1 text-[11px]"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <span className="font-medium" style={{ color: "var(--text-secondary)" }}>
              控制台日志 ({consoleEntries.length})
            </span>
            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={() => void loadConsoleErrors()}
                className="rounded p-1 hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-muted)" }}
                title="刷新"
              >
                <RefreshCw size={11} className={loadingConsole ? "animate-spin" : ""} />
              </button>
              <button
                type="button"
                onClick={() => void handleClearConsole()}
                className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-secondary)" }}
                title="清空日志"
              >
                <Trash2 size={10} />
                <span>清空</span>
              </button>
            </div>
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto p-1.5 font-mono text-[10px]">
            {consoleEntries.length === 0 ? (
              <div className="py-4 text-center" style={{ color: "var(--text-muted)" }}>
                暂无控制台报错或警告
              </div>
            ) : (
              <div className="space-y-1">
                {consoleEntries.map((entry, idx) => {
                  const color =
                    entry.level === "error"
                      ? "var(--danger)"
                      : entry.level === "warn"
                        ? "var(--warn)"
                        : "var(--text-secondary)";
                  return (
                    <div
                      key={`${entry.timestamp}-${idx}`}
                      className="rounded border px-2 py-1"
                      style={{
                        borderColor: "var(--border-subtle)",
                        background: "var(--bg-canvas)",
                      }}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-semibold uppercase" style={{ color }}>
                          {entry.level}
                        </span>
                        {entry.source && (
                          <span className="truncate" style={{ color: "var(--text-muted)" }}>
                            {entry.source}
                            {entry.line ? `:${entry.line}` : ""}
                          </span>
                        )}
                      </div>
                      <div className="mt-0.5 whitespace-pre-wrap break-words" style={{ color: "var(--text-primary)" }}>
                        {entry.message}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
