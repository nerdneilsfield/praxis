import { useQuery } from "@tanstack/react-query";
import { rpc } from "../rpc/connection";
import { forwardPort, pinTarget, proxyPath } from "../features/ports/presets";
import { workspaceUrl } from "@/rpc/workspaceUrl";
import React, { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import {
  AppWindow,
  ExternalLink,
  Globe,
  Monitor,
  RefreshCw,
  Smartphone,
  Tablet,
  X,
} from "lucide-react";
import { useAppStore } from "../stores/app";

export type ViewportPresetId = "desktop" | "tablet" | "mobile";

export const VIEWPORT_PRESETS: ReadonlyArray<{
  id: ViewportPresetId;
  label: string;
  widthLabel: string;
  widthPx: number | null;
}> = [
  { id: "desktop", label: "桌面", widthLabel: "100%", widthPx: null },
  { id: "tablet", label: "平板", widthLabel: "768px", widthPx: 768 },
  { id: "mobile", label: "手机", widthLabel: "390px", widthPx: 390 },
];

export const ResponsiveViewportBar: React.FC<{
  value: ViewportPresetId;
  onChange: (next: ViewportPresetId) => void;
  compact?: boolean;
}> = ({ value, onChange, compact }) => (
  <div
    className="inline-flex items-center rounded border p-0.5 text-[11px]"
    style={{ borderColor: "var(--border-default)", background: "var(--bg-canvas)" }}
    role="group"
    aria-label="响应式视口宽度"
  >
    {VIEWPORT_PRESETS.map((preset) => {
      const active = value === preset.id;
      return (
        <button
          key={preset.id}
          type="button"
          onClick={() => onChange(preset.id)}
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition-colors"
          style={
            active
              ? { background: "var(--accent-soft)", color: "var(--accent)" }
              : { color: "var(--text-secondary)" }
          }
          title={`${preset.label} (${preset.widthLabel})`}
          aria-pressed={active}
        >
          {preset.id === "desktop" ? (
            <Monitor size={11} />
          ) : preset.id === "tablet" ? (
            <Tablet size={11} />
          ) : (
            <Smartphone size={11} />
          )}
          {!compact && (
            <span className="hidden sm:inline">
              {preset.widthLabel}
            </span>
          )}
        </button>
      );
    })}
  </div>
);

export function viewportContainerStyle(viewport: ViewportPresetId): React.CSSProperties {
  const preset = VIEWPORT_PRESETS.find((p) => p.id === viewport);
  if (!preset || preset.widthPx === null) {
    return { width: "100%" };
  }
  return {
    width: `${preset.widthPx}px`,
    maxWidth: "100%",
    marginInline: "auto",
  };
}

function isSafePortUrl(url?: string): url is string {
  if (!url) return false;
  const trimmed = url.trim();
  return /^\/api\/ports\//i.test(trimmed) || /^https?:\/\//i.test(trimmed);
}

export interface PinnedAppsModalProps {
  open: boolean;
  onClose: () => void;
}

export const PinnedAppsModal: React.FC<PinnedAppsModalProps> = ({ open, onClose }) => {
  const pinnedApps = useAppStore((s) => s.pinnedApps);
  const unpinApp = useAppStore((s) => s.unpinApp);

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [viewport, setViewport] = useState<ViewportPresetId>("desktop");
  const [reloadNonce, setReloadNonce] = useState(1);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  const activeApp = useMemo(() => {
    if (pinnedApps.length === 0) return null;
    return pinnedApps.find((a) => a.id === selectedId) ?? pinnedApps[0];
  }, [pinnedApps, selectedId]);

  const target = activeApp?.portTarget;
  const legacy = activeApp?.url?.match(/^\/api\/ports\/([^/]+)(\/.*)?$/);
  const ports = useQuery({
    queryKey: ["ports-list"], queryFn: () => rpc.call("ports/list", {}),
    enabled: open && !!(target || legacy), refetchOnMount: "always",
  });
  const forwarded = ports.data?.ports.find(item => target
    ? item.port === target.port && (item.session_id ?? null) === (target.sessionId ?? null)
    : item.id === legacy?.[1]);
  const url = target ? (forwarded && proxyPath(forwarded.id, target.path)) : legacy && !forwarded ? undefined : activeApp?.url;
  const [starting, setStarting] = useState(false);
  useEffect(() => {
    setViewport(target?.viewport ?? "desktop");
  }, [activeApp?.id]);

  async function restore() {
    if (!target) return;
    setStarting(true);
    try {
      await forwardPort(target, target.workspace, target.sessionId);
      await ports.refetch();
    } catch (err) {
      useAppStore.getState().pushToast("error", `重新转发失败 ${String(err)}`);
    } finally { setStarting(false); }
  }

  if (!open || typeof document === "undefined") {
    return null;
  }

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="微应用中心"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-5"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex h-[88dvh] w-full max-w-6xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-2.5 text-xs"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <AppWindow size={16} style={{ color: "var(--accent)" }} />
            <span className="text-sm font-semibold">微应用中心</span>
            <span
              className="mono tabular rounded-full px-1.5 py-0.5 text-[10px]"
              style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
            >
              {pinnedApps.length}
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {activeApp && (
              <>
                <ResponsiveViewportBar value={viewport} onChange={setViewport} />
                <button
                  type="button"
                  onClick={() => { if (target || legacy) void ports.refetch(); setReloadNonce(n => n + 1); }}
                  className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)" }}
                  title="重新加载"
                >
                  <RefreshCw size={12} />
                  <span>刷新</span>
                </button>
                {activeApp.kind === "port" && isSafePortUrl(url) && (
                  <button
                    type="button"
                    onClick={() => window.open(workspaceUrl(url.trim()), "_blank", "noopener,noreferrer")}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                    title="在新标签页打开"
                  >
                    <ExternalLink size={12} />
                    <span>新窗口打开</span>
                  </button>
                )}
              </>
            )}
            <button
              type="button"
              onClick={onClose}
              className="rounded border p-1 hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)" }}
              title="关闭 (Esc)"
              aria-label="关闭微应用中心"
            >
              <X size={14} />
            </button>
          </div>
        </div>

        {/* Body */}
        {pinnedApps.length === 0 ? (
          <div className="flex flex-1 flex-col items-center justify-center p-8 text-center text-xs">
            <AppWindow size={28} className="mb-2 opacity-40" style={{ color: "var(--text-muted)" }} />
            <div className="font-medium" style={{ color: "var(--text-secondary)" }}>
              尚未固定任何微应用
            </div>
            <div className="mt-1 max-w-md text-[11px]" style={{ color: "var(--text-muted)" }}>
              在对话中预览 HTML / SVG 代码块，或在「端口」工作台中预览本地服务时，点击「固定为微应用」即可在此集中常驻访问。
            </div>
          </div>
        ) : (
          <div className="grid min-h-0 flex-1 grid-cols-1 grid-rows-[auto_minmax(0,1fr)] md:grid-cols-[240px_minmax(0,1fr)] md:grid-rows-1">
            {/* Left sidebar */}
            <aside
              className="flex min-h-0 max-h-[26dvh] flex-col border-b md:max-h-none md:border-r md:border-b-0"
              style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
            >
              <div
                className="border-b px-3 py-2 text-[11px] font-semibold"
                style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
              >
                已固定微应用 ({pinnedApps.length})
              </div>
              <div className="flex-1 space-y-1 overflow-y-auto p-2 text-xs">
                {pinnedApps.map((app) => {
                  const active = activeApp?.id === app.id;
                  return (
                    <div
                      key={app.id}
                      className="group flex items-center justify-between gap-1.5 rounded-lg border px-2 py-2 transition-colors"
                      style={{
                        borderColor: active ? "var(--accent-border)" : "transparent",
                        background: active ? "var(--accent-soft)" : "transparent",
                      }}
                    >
                      <button
                        type="button"
                        onClick={() => setSelectedId(app.id)}
                        className="flex min-w-0 flex-1 items-center gap-2 text-left"
                      >
                        {app.kind === "port" ? (
                          <Globe
                            size={13}
                            className="shrink-0"
                            style={{ color: active ? "var(--accent)" : "var(--text-muted)" }}
                          />
                        ) : (
                          <AppWindow
                            size={13}
                            className="shrink-0"
                            style={{ color: active ? "var(--accent)" : "var(--text-muted)" }}
                          />
                        )}
                        <div className="min-w-0 flex-1">
                          <div
                            className="truncate font-medium"
                            style={{ color: active ? "var(--accent)" : "var(--text-primary)" }}
                          >
                            {app.title}
                          </div>
                          <div className="mt-0.5 flex items-center gap-1">
                            <span
                              className="mono rounded px-1 py-0.2 text-[9px] font-medium"
                              style={{
                                background:
                                  app.kind === "port" ? "var(--ok-soft)" : "var(--signal-soft)",
                                color: app.kind === "port" ? "var(--ok)" : "var(--signal)",
                              }}
                            >
                              {app.kind === "port" ? "端口" : "HTML"}
                            </span>
                            {(app.portTarget || app.url) && (
                              <span
                                className="mono truncate text-[10px]"
                                style={{ color: "var(--text-muted)" }}
                              >
                                {app.portTarget ? `:${app.portTarget.port}${app.portTarget.path}` : app.url}
                              </span>
                            )}
                          </div>
                        </div>
                      </button>
                      <button
                        type="button"
                        onClick={() => unpinApp(app.id)}
                        className="shrink-0 rounded p-1 opacity-60 hover:bg-[var(--bg-hover)] hover:opacity-100"
                        style={{ color: "var(--danger)" }}
                        title="取消固定"
                        aria-label={`取消固定 ${app.title}`}
                      >
                        <X size={12} />
                      </button>
                    </div>
                  );
                })}
              </div>
            </aside>

            {/* Right canvas */}
            <div
              className="flex min-h-0 flex-1 flex-col overflow-auto p-3"
              style={{ background: "var(--bg-shell)" }}
            >
              {activeApp && (
                <div
                  className="h-full min-h-[360px] overflow-hidden rounded-lg border bg-white shadow-lg transition-[width]"
                  style={{
                    ...viewportContainerStyle(viewport),
                    borderColor:
                      viewport === "desktop" ? "var(--border-subtle)" : "var(--border-strong)",
                  }}
                >
                  {activeApp.kind === "html" ? (
                    <iframe
                      key={`${activeApp.id}-${reloadNonce}`}
                      sandbox="allow-scripts"
                      srcDoc={activeApp.html ?? ""}
                      title={activeApp.title}
                      className="h-full w-full border-0 bg-white"
                    />
                  ) : isSafePortUrl(url) ? (
                    <iframe
                      key={`${activeApp.id}-${reloadNonce}`}
                      src={workspaceUrl(url.trim())}
                      title={activeApp.title}
                      className="h-full w-full border-0 bg-white"
                    />
                  ) : (
                    <div className="flex h-full flex-col items-center justify-center gap-3 bg-[var(--bg-surface)] p-6 text-center text-xs">
                      {ports.isFetching ? "正在读取转发…" : ports.error ? ports.error.message : target ? <>
                        <span>端口 {target.port} 的转发已关闭</span>
                        <button className="rounded-lg bg-[var(--accent)] px-3 py-2 text-[var(--text-inverse)]" disabled={starting} onClick={() => void restore()}>重新转发并打开</button>
                      </> : legacy ? <>
                        <span>旧链接已失效，请选择对应的运行中端口</span>
                        <select aria-label="重新关联端口" className="max-w-full rounded border bg-[var(--bg-input)] p-2" value="" onChange={e => {
                          const item = ports.data?.ports.find(x => x.id === e.target.value);
                          if (!item) return;
                          const store = useAppStore.getState();
                          store.pinApp({kind:"port",title:activeApp.title,portTarget:pinTarget(item,legacy[2] || "/",viewport)});
                          unpinApp(activeApp.id);
                          setSelectedId(null);
                        }}>
                          <option disabled value="">选择已转发端口</option>
                          {ports.data?.ports.map(p => <option key={p.id} value={p.id}>:{p.port} {p.label} {p.workspace}</option>)}
                        </select>
                      </> : "无效或不受支持的端口 URL，已拒绝加载。"}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
        )}
      </div>
    </div>,
    document.body,
  );
};
