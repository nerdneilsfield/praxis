import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  Check,
  Copy,
  FileText,
  Home,
  Loader2,
  Monitor,
  Moon,
  RefreshCw,
  RotateCcw,
  Settings,
  X,
} from "lucide-react";
import type {
  DesktopDetectedTool,
  DesktopGatewayDiagnostics,
  DesktopGatewayStatus,
  DesktopProfileSummary,
  DesktopSettings,
  PraxisDesktopBridge,
} from "../types/desktop";
import { useAppStore, useSuspendNativeBrowser } from "../stores/app";
import { copyText } from "../utils/clipboard";

function formatProfileKind(profile: DesktopProfileSummary): string {
  if (profile.kind === "ssh") {
    return profile.sshHost ? `SSH · ${profile.sshHost}` : "SSH";
  }
  if (profile.kind === "direct") return "直连";
  return "本机";
}

function formatGatewaySummary(status: DesktopGatewayStatus): string {
  const base =
    status.state === "reconnecting"
      ? "正在尝试重新连接网关..."
      : "本地或远程网关进程异常退出";
  const details: string[] = [];
  if (status.message) details.push(status.message);
  if (typeof status.exitCode === "number") details.push(`exit ${status.exitCode}`);
  if (status.signal) details.push(status.signal);
  return details.length > 0 ? `${base}（${details.join(" · ")}）` : base;
}

export const DesktopGatewayBanner: React.FC<{
  status: DesktopGatewayStatus;
  restarting: boolean;
  onViewLogs: () => void;
  onRestart: () => void;
  onOpenHub: () => void;
}> = ({ status, restarting, onViewLogs, onRestart, onOpenHub }) => {
  if (status.state !== "crashed" && status.state !== "reconnecting") {
    return null;
  }
  const isCrashed = status.state === "crashed";
  const accentColor = isCrashed ? "var(--danger)" : "var(--warn)";
  const bgColor = isCrashed ? "var(--danger-soft)" : "var(--warn-soft)";

  return (
    <div
      role="status"
      className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-3 py-1.5 text-xs"
      style={{
        background: bgColor,
        borderColor: accentColor,
        color: "var(--text-primary)",
      }}
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        {isCrashed ? (
          <AlertTriangle size={14} className="shrink-0" style={{ color: accentColor }} />
        ) : (
          <RefreshCw size={13} className="shrink-0 animate-spin" style={{ color: accentColor }} />
        )}
        <span className="truncate font-medium">{formatGatewaySummary(status)}</span>
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        <button
          type="button"
          onClick={onViewLogs}
          className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
          style={{ borderColor: "var(--border-default)", background: "var(--bg-surface)" }}
        >
          <FileText size={11} />
          <span>查看日志</span>
        </button>
        <button
          type="button"
          disabled={restarting}
          onClick={onRestart}
          className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50"
          style={{
            borderColor: accentColor,
            background: "var(--bg-surface)",
            color: accentColor,
          }}
        >
          {restarting ? (
            <Loader2 size={11} className="animate-spin" />
          ) : (
            <RotateCcw size={11} />
          )}
          <span>重启网关</span>
        </button>
        <button
          type="button"
          onClick={onOpenHub}
          className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
          style={{ borderColor: "var(--border-default)", background: "var(--bg-surface)" }}
        >
          <Home size={11} />
          <span>返回连接中心</span>
        </button>
      </div>
    </div>
  );
};

export const DesktopHostCapsule: React.FC<{
  desktopBridge: PraxisDesktopBridge;
  onOpenDiagnostics: () => void;
  onOpenSettings: () => void;
}> = ({ desktopBridge, onOpenDiagnostics, onOpenSettings }) => {
  const pushToast = useAppStore((s) => s.pushToast);
  const [open, setOpen] = useState(false);
  useSuspendNativeBrowser(open);
  const [profiles, setProfiles] = useState<DesktopProfileSummary[]>([]);
  const [loadingProfiles, setLoadingProfiles] = useState(false);
  const [hibernatingId, setHibernatingId] = useState<string | null>(null);
  const [pos, setPos] = useState<React.CSSProperties | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);

  const refreshProfiles = useCallback(async () => {
    setLoadingProfiles(true);
    try {
      const list = await desktopBridge.listProfiles();
      setProfiles(list);
    } catch {
      setProfiles([]);
    } finally {
      setLoadingProfiles(false);
    }
  }, [desktopBridge]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setLoadingProfiles(true);
    void desktopBridge
      .listProfiles()
      .then((list) => {
        if (!cancelled) setProfiles(list);
      })
      .catch(() => {
        if (!cancelled) setProfiles([]);
      })
      .finally(() => {
        if (!cancelled) setLoadingProfiles(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, desktopBridge]);

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) {
      setPos(null);
      return;
    }
    const update = () => {
      const trigger = triggerRef.current;
      if (!trigger) return;
      const rect = trigger.getBoundingClientRect();
      const width = 308;
      const left = Math.max(8, Math.min(rect.left, window.innerWidth - width - 8));
      const bottom = Math.max(8, window.innerHeight - rect.top + 6);
      setPos({
        position: "fixed",
        left: `${left}px`,
        bottom: `${bottom}px`,
        width: `${width}px`,
      });
    };
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (triggerRef.current?.contains(target) || panelRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [open]);

  const handleOpenProfile = (profile: DesktopProfileSummary) => {
    if (profile.id === desktopBridge.profileId) return;
    setOpen(false);
    void desktopBridge
      .openProfileWindow(profile.id)
      .then((res) => {
        if (!res.ok) {
          pushToast("error", res.error || `无法打开主机 ${profile.name}`);
        }
      })
      .catch((err) => {
        pushToast("error", err instanceof Error ? err.message : String(err));
      });
  };

  const handleHibernateProfile = async (profile: DesktopProfileSummary) => {
    if (hibernatingId) return;
    setHibernatingId(profile.id);
    try {
      const res = await desktopBridge.hibernateProfileWindow(profile.id);
      if (!res.ok) {
        pushToast("error", res.error || `休眠主机 ${profile.name} 失败`);
        return;
      }
      pushToast("ok", `已休眠「${profile.name}」窗口：释放渲染内存，网关保持保活`);
      await refreshProfiles();
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setHibernatingId(null);
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="mono inline-flex max-w-[140px] shrink-0 items-center gap-1 truncate rounded border px-1.5 py-0 text-[10px] leading-4 hover:bg-[var(--bg-hover)] sm:max-w-[180px]"
        style={{
          background: open ? "var(--bg-active)" : "var(--bg-elevated)",
          borderColor: open ? "var(--signal)" : "var(--border-default)",
          color: "var(--text-primary)",
        }}
        title="桌面主机、诊断与设置"
        aria-label="桌面主机菜单"
        aria-expanded={open}
      >
        <Monitor size={10} className="shrink-0" style={{ color: "var(--signal)" }} />
        <span className="truncate">{desktopBridge.profileName}</span>
      </button>

      {open &&
        pos &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={panelRef}
            role="menu"
            className="praxis-animate-in z-50 rounded-xl border p-1.5 text-xs"
            style={{
              ...pos,
              background: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
              boxShadow: "var(--shadow-popover)",
              color: "var(--text-primary)",
            }}
          >
            <div
              className="px-2 py-1 text-[10px] font-medium"
              style={{ color: "var(--text-muted)" }}
            >
              桌面主机 ({profiles.length || 1})
            </div>

            <div className="max-h-52 space-y-0.5 overflow-y-auto">
              {loadingProfiles && profiles.length === 0 ? (
                <div
                  className="flex items-center gap-1.5 px-2 py-2 text-[11px]"
                  style={{ color: "var(--text-muted)" }}
                >
                  <Loader2 size={11} className="animate-spin" />
                  <span>正在加载主机列表...</span>
                </div>
              ) : (
                profiles.map((p) => {
                  const isCurrent = p.id === desktopBridge.profileId;
                  const isHibernated = Boolean(p.hibernated);
                  const isRunning = p.active && !isHibernated;
                  const canHibernate = !isCurrent && isRunning && !p.busyCount;
                  const memLabel =
                    isRunning && typeof p.memoryMb === "number"
                      ? `${Math.round(p.memoryMb)} MB`
                      : null;
                  return (
                    <div
                      key={p.id}
                      className="flex items-center gap-1 rounded-lg px-1 py-0.5 hover:bg-[var(--bg-hover)]"
                      style={{
                        background: isCurrent ? "var(--bg-elevated)" : undefined,
                      }}
                    >
                      <button
                        type="button"
                        role="menuitem"
                        disabled={isCurrent}
                        onClick={() => handleOpenProfile(p)}
                        className="flex min-w-0 flex-1 items-center justify-between gap-2 rounded px-1 py-1 text-left disabled:cursor-default"
                      >
                        <span className="flex min-w-0 items-center gap-2">
                          <span
                            className="h-1.5 w-1.5 shrink-0 rounded-full"
                            style={{
                              background: isRunning
                                ? "var(--ok)"
                                : isHibernated
                                  ? "var(--warn)"
                                  : "var(--text-muted)",
                              opacity: isRunning || isHibernated ? 1 : 0.45,
                            }}
                          />
                          <span className="min-w-0">
                            <span className="block truncate font-medium">{p.name}</span>
                            <span
                              className="mono block truncate text-[10px]"
                              style={{ color: "var(--text-muted)" }}
                            >
                              {formatProfileKind(p)}
                              {memLabel ? ` · ${memLabel}` : ""}
                            </span>
                          </span>
                        </span>
                        <span
                          className="shrink-0 text-[10px]"
                          style={{
                            color: isCurrent
                              ? "var(--signal)"
                              : isHibernated
                                ? "var(--warn)"
                                : "var(--text-muted)",
                          }}
                        >
                          {isCurrent ? (
                            "当前"
                          ) : isHibernated ? (
                            <span
                              className="rounded px-1.5 py-0.5"
                              style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
                            >
                              已休眠 · 唤醒
                            </span>
                          ) : p.busyCount ? (
                            `运行中 (${p.busyCount})`
                          ) : (
                            "打开"
                          )}
                        </span>
                      </button>
                      {canHibernate && (
                        <button
                          type="button"
                          disabled={hibernatingId === p.id}
                          onClick={() => void handleHibernateProfile(p)}
                          className="inline-flex shrink-0 items-center gap-0.5 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-surface)] disabled:opacity-50"
                          style={{
                            borderColor: "var(--border-default)",
                            color: "var(--text-secondary)",
                          }}
                          title="休眠此窗口以释放渲染内存（网关保活）"
                        >
                          {hibernatingId === p.id ? (
                            <Loader2 size={10} className="animate-spin" />
                          ) : (
                            <Moon size={10} />
                          )}
                          <span>休眠</span>
                        </button>
                      )}
                    </div>
                  );
                })
              )}
            </div>

            <div className="my-1 border-t" style={{ borderColor: "var(--border-subtle)" }} />

            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setOpen(false);
                onOpenDiagnostics();
              }}
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
            >
              <FileText size={13} style={{ color: "var(--text-secondary)" }} />
              <span>网关日志与诊断</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setOpen(false);
                onOpenSettings();
              }}
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
            >
              <Settings size={13} style={{ color: "var(--text-secondary)" }} />
              <span>桌面偏好设置</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setOpen(false);
                void desktopBridge.openHub();
              }}
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
            >
              <Home size={13} style={{ color: "var(--accent)" }} />
              <span>打开连接中心</span>
            </button>
          </div>,
          document.body,
        )}
    </>
  );
};

export const DesktopDiagnosticsModal: React.FC<{
  open: boolean;
  desktopBridge: PraxisDesktopBridge;
  onClose: () => void;
}> = ({ open, desktopBridge, onClose }) => {
  const pushToast = useAppStore((s) => s.pushToast);
  const [data, setData] = useState<DesktopGatewayDiagnostics | null>(null);
  const [loading, setLoading] = useState(false);
  const [restarting, setRestarting] = useState(false);
  const [copied, setCopied] = useState(false);

  const loadDiagnostics = useCallback(async () => {
    setLoading(true);
    try {
      const next = await desktopBridge.getGatewayDiagnostics();
      setData(next);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [desktopBridge, pushToast]);

  useEffect(() => {
    if (!open) return;
    void loadDiagnostics();
  }, [open, loadDiagnostics]);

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

  if (!open || typeof document === "undefined") return null;

  const handleCopyLogs = async () => {
    const logs = data?.logs ?? "";
    if (!logs) return;
    try {
      await desktopBridge.writeClipboardText(logs);
      setCopied(true);
      pushToast("ok", "已复制网关日志");
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      const ok = await copyText(logs);
      if (ok) {
        setCopied(true);
        pushToast("ok", "已复制网关日志");
        window.setTimeout(() => setCopied(false), 1500);
      } else {
        pushToast("error", "复制日志失败");
      }
    }
  };

  const handleRestart = async () => {
    setRestarting(true);
    try {
      const res = await desktopBridge.restartGateway();
      if (!res.ok) {
        pushToast("error", res.error || "重启网关失败");
      } else {
        pushToast("ok", "已请求重启网关");
      }
      await loadDiagnostics();
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setRestarting(false);
    }
  };

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="网关日志与诊断"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-6"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex max-h-[86dvh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div
          className="flex shrink-0 items-center justify-between gap-2 border-b px-4 py-3"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex min-w-0 items-center gap-2">
            <FileText size={15} style={{ color: "var(--signal)" }} />
            <span className="truncate text-sm font-semibold">网关日志与诊断</span>
            <span
              className="mono truncate rounded px-1.5 py-0.5 text-[10px]"
              style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
            >
              {desktopBridge.profileName}
            </span>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              disabled={loading}
              onClick={() => void loadDiagnostics()}
              className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{ borderColor: "var(--border-default)" }}
            >
              <RefreshCw size={12} className={loading ? "animate-spin" : ""} />
              <span>刷新</span>
            </button>
            <button
              type="button"
              disabled={!data?.logs}
              onClick={() => void handleCopyLogs()}
              className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
              style={{ borderColor: "var(--border-default)" }}
            >
              {copied ? <Check size={12} style={{ color: "var(--ok)" }} /> : <Copy size={12} />}
              <span>{copied ? "已复制" : "复制日志"}</span>
            </button>
            <button
              type="button"
              disabled={restarting}
              onClick={() => void handleRestart()}
              className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{ borderColor: "var(--signal)", color: "var(--signal)" }}
            >
              {restarting ? (
                <Loader2 size={12} className="animate-spin" />
              ) : (
                <RotateCcw size={12} />
              )}
              <span>重启网关</span>
            </button>
            <button
              type="button"
              onClick={onClose}
              className="rounded border p-1 hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)" }}
              title="关闭 (Esc)"
              aria-label="关闭诊断窗口"
            >
              <X size={14} />
            </button>
          </div>
        </div>

        <div
          className="flex flex-wrap items-center gap-x-4 gap-y-1 border-b px-4 py-2 text-[11px]"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <span>
            状态:{" "}
            <strong className="mono">{data?.status.state ?? (loading ? "加载中..." : "未知")}</strong>
          </span>
          {typeof data?.status.pid === "number" && (
            <span className="mono" style={{ color: "var(--text-secondary)" }}>
              PID {data.status.pid}
            </span>
          )}
          {typeof data?.status.exitCode === "number" && (
            <span className="mono" style={{ color: "var(--danger)" }}>
              exit {data.status.exitCode}
            </span>
          )}
          {data?.status.signal && (
            <span className="mono" style={{ color: "var(--danger)" }}>
              signal {data.status.signal}
            </span>
          )}
          {data?.status.message && (
            <span className="truncate" style={{ color: "var(--text-secondary)" }}>
              {data.status.message}
            </span>
          )}
        </div>

        <div
          className="min-h-0 flex-1 overflow-auto p-3"
          style={{ background: "var(--bg-code)" }}
        >
          <pre
            className="mono m-0 whitespace-pre-wrap break-words text-[11px] leading-relaxed"
            style={{ color: "var(--text-primary)" }}
          >
            {data?.logs || (loading ? "正在获取网关日志..." : "暂无网关日志输出")}
          </pre>
        </div>
      </div>
    </div>,
    document.body,
  );
};

function renderToolOptionLabel(tool: DesktopDetectedTool): string {
  const flags: string[] = [];
  if (!tool.available) flags.push("未检测到");
  if (tool.supportsSshRemote) flags.push("支持 SSH");
  return flags.length > 0 ? `${tool.name} (${flags.join(" · ")})` : tool.name;
}

export const DesktopSettingsModal: React.FC<{
  open: boolean;
  desktopBridge: PraxisDesktopBridge;
  onClose: () => void;
}> = ({ open, desktopBridge, onClose }) => {
  const pushToast = useAppStore((s) => s.pushToast);
  const [settings, setSettings] = useState<DesktopSettings | null>(null);
  const [editors, setEditors] = useState<DesktopDetectedTool[]>([]);
  const [terminals, setTerminals] = useState<DesktopDetectedTool[]>([]);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setLoading(true);
    void desktopBridge
      .getSettings()
      .then((payload) => {
        if (cancelled) return;
        setSettings(payload.settings);
        setEditors(payload.editors);
        setTerminals(payload.terminals);
      })
      .catch((err) => {
        if (!cancelled) {
          pushToast("error", err instanceof Error ? err.message : String(err));
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, desktopBridge, pushToast]);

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

  if (!open || typeof document === "undefined") return null;

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!settings || saving) return;
    setSaving(true);
    try {
      const updated = await desktopBridge.updateSettings(settings);
      setSettings(updated);
      pushToast("ok", "桌面偏好设置已保存");
      onClose();
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  const toggleRows: Array<{
    key:
      | "autoConnectLastProfile"
      | "minimizeToTrayOnClose"
      | "preventSleepWhenBusy"
      | "openAtLogin";
    label: string;
    desc: string;
  }> = [
    {
      key: "autoConnectLastProfile",
      label: "自动重连上次主机",
      desc: "启动桌面端时自动打开最近连接的主机窗口",
    },
    {
      key: "minimizeToTrayOnClose",
      label: "关闭窗口最小化到托盘",
      desc: "点击关闭按钮时保留后台网关与托盘常驻",
    },
    {
      key: "preventSleepWhenBusy",
      label: "任务运行期间防止系统休眠",
      desc: "存在活跃会话或待审批请求时保持系统唤醒",
    },
    {
      key: "openAtLogin",
      label: "开机自启",
      desc: "系统登录后自动启动 Praxis 桌面端",
    },
  ];

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="桌面偏好设置"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-6"
      onClick={onClose}
    >
      <form
        onSubmit={(e) => void handleSave(e)}
        className="praxis-animate-in flex max-h-[88dvh] w-full max-w-lg flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div
          className="flex shrink-0 items-center justify-between border-b px-4 py-3"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <Settings size={15} style={{ color: "var(--signal)" }} />
            <span className="text-sm font-semibold">桌面偏好设置</span>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border p-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="关闭 (Esc)"
            aria-label="关闭设置窗口"
          >
            <X size={14} />
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4 text-xs">
          {loading || !settings ? (
            <div
              className="flex items-center justify-center gap-2 py-8"
              style={{ color: "var(--text-muted)" }}
            >
              <Loader2 size={14} className="animate-spin" />
              <span>正在加载桌面设置...</span>
            </div>
          ) : (
            <>
              <div className="space-y-2">
                {toggleRows.map((row) => (
                  <label
                    key={row.key}
                    className="flex cursor-pointer items-start justify-between gap-3 rounded-lg border px-3 py-2 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                  >
                    <span>
                      <span className="block font-medium">{row.label}</span>
                      <span className="block text-[11px]" style={{ color: "var(--text-muted)" }}>
                        {row.desc}
                      </span>
                    </span>
                    <input
                      type="checkbox"
                      checked={settings[row.key]}
                      onChange={(e) =>
                        setSettings((prev) =>
                          prev ? { ...prev, [row.key]: e.target.checked } : prev,
                        )
                      }
                      className="mt-1 h-4 w-4 shrink-0 accent-[var(--signal)]"
                    />
                  </label>
                ))}
              </div>

              <div className="space-y-3">
                <label className="block space-y-1">
                  <span className="block font-medium">全局快捷键</span>
                  <input
                    type="text"
                    value={settings.globalShortcut}
                    onChange={(e) =>
                      setSettings((prev) =>
                        prev ? { ...prev, globalShortcut: e.target.value } : prev,
                      )
                    }
                    placeholder="例如 CommandOrControl+Shift+Space（留空禁用）"
                    className="mono w-full rounded-md border px-2.5 py-1.5 text-xs"
                    style={{
                      background: "var(--bg-input)",
                      borderColor: "var(--border-default)",
                    }}
                  />
                </label>

                <label className="block space-y-1">
                  <span className="block font-medium">首选编辑器</span>
                  <select
                    value={settings.preferredEditor}
                    onChange={(e) =>
                      setSettings((prev) =>
                        prev ? { ...prev, preferredEditor: e.target.value } : prev,
                      )
                    }
                    className="w-full rounded-md border px-2.5 py-1.5 text-xs"
                    style={{
                      background: "var(--bg-input)",
                      borderColor: "var(--border-default)",
                    }}
                  >
                    <option value="">自动选择可用编辑器</option>
                    {editors.map((tool) => (
                      <option key={tool.id} value={tool.id}>
                        {renderToolOptionLabel(tool)}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="block space-y-1">
                  <span className="block font-medium">首选终端</span>
                  <select
                    value={settings.preferredTerminal}
                    onChange={(e) =>
                      setSettings((prev) =>
                        prev ? { ...prev, preferredTerminal: e.target.value } : prev,
                      )
                    }
                    className="w-full rounded-md border px-2.5 py-1.5 text-xs"
                    style={{
                      background: "var(--bg-input)",
                      borderColor: "var(--border-default)",
                    }}
                  >
                    <option value="">自动选择可用终端</option>
                    {terminals.map((tool) => (
                      <option key={tool.id} value={tool.id}>
                        {renderToolOptionLabel(tool)}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="block space-y-1">
                  <span className="block font-medium">后台空闲自动休眠</span>
                  <select
                    value={settings.idleHibernateMinutes ?? 0}
                    onChange={(e) =>
                      setSettings((prev) =>
                        prev
                          ? { ...prev, idleHibernateMinutes: Number(e.target.value) }
                          : prev,
                      )
                    }
                    className="w-full rounded-md border px-2.5 py-1.5 text-xs"
                    style={{
                      background: "var(--bg-input)",
                      borderColor: "var(--border-default)",
                    }}
                  >
                    <option value={0}>关闭</option>
                    <option value={15}>15 分钟</option>
                    <option value={30}>30 分钟</option>
                    <option value={60}>60 分钟</option>
                  </select>
                  <span className="block text-[11px]" style={{ color: "var(--text-muted)" }}>
                    非当前且无运行任务的窗口空闲超时后自动休眠释放渲染内存，网关保持运行
                  </span>
                </label>
              </div>
            </>
          )}
        </div>

        <div
          className="flex shrink-0 items-center justify-end gap-2 border-t px-4 py-2.5 text-xs"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <button
            type="button"
            onClick={onClose}
            className="rounded-md border px-3 py-1.5 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
          >
            取消
          </button>
          <button
            type="submit"
            disabled={loading || saving || !settings}
            className="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 font-medium disabled:opacity-50"
            style={{ background: "var(--signal)", color: "var(--text-inverse)" }}
          >
            {saving && <Loader2 size={12} className="animate-spin" />}
            <span>保存设置</span>
          </button>
        </div>
      </form>
    </div>,
    document.body,
  );
};
