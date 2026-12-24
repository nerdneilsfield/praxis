import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  Bell,
  BellOff,
  CheckCheck,
  Info,
  MessageSquare,
  Play,
  Trash2,
  Volume2,
  VolumeX,
  XCircle,
  CheckCircle2,
} from "lucide-react";
import { useAppStore, useSuspendNativeBrowser, type AppNotificationItem } from "../stores/app";
import { useAttention, type AttentionPopoverProps } from "./AttentionPopover";
import { playSound } from "../utils/sound";

function formatRelativeTime(createdAt: number): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - createdAt) / 1000));
  if (diffSec < 45) return "刚刚";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin} 分钟前`;
  const diffHour = Math.floor(diffMin / 60);
  if (diffHour < 24) return `${diffHour} 小时前`;
  const diffDay = Math.floor(diffHour / 24);
  if (diffDay === 1) return "昨天";
  if (diffDay < 7) return `${diffDay} 天前`;
  const d = new Date(createdAt);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

function renderKindIcon(kind: AppNotificationItem["kind"]): React.ReactNode {
  switch (kind) {
    case "done":
      return <CheckCircle2 size={14} style={{ color: "var(--ok)" }} />;
    case "decision":
      return <AlertTriangle size={14} style={{ color: "var(--warn)" }} />;
    case "error":
      return <XCircle size={14} style={{ color: "var(--danger)" }} />;
    case "forum":
      return <MessageSquare size={14} style={{ color: "var(--accent)" }} />;
    default:
      return <Info size={14} style={{ color: "var(--text-secondary)" }} />;
  }
}

export const NotificationCenter: React.FC<AttentionPopoverProps> = (props) => {
  const soundEnabled = useAppStore((s) => s.soundEnabled);
  const soundVolume = useAppStore((s) => s.soundVolume);
  const notificationsEnabled = useAppStore((s) => s.notificationsEnabled);
  const appNotifications = useAppStore((s) => s.appNotifications);
  const setSoundEnabled = useAppStore((s) => s.setSoundEnabled);
  const setSoundVolume = useAppStore((s) => s.setSoundVolume);
  const setNotificationsEnabled = useAppStore((s) => s.setNotificationsEnabled);
  const markNotificationRead = useAppStore((s) => s.markNotificationRead);
  const markAllNotificationsRead = useAppStore((s) => s.markAllNotificationsRead);
  const clearAppNotifications = useAppStore((s) => s.clearAppNotifications);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const setActiveForumPostId = useAppStore((s) => s.setActiveForumPostId);
  const pushToast = useAppStore((s) => s.pushToast);

  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<"pending" | "all">("pending");
  useSuspendNativeBrowser(open);
  const pending = useAttention({
    ...props,
    onJumpToSession: (sessionId, decisions) => {
      setOpen(false);
      props.onJumpToSession(sessionId, decisions);
    },
  }, open && tab === "pending");
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<React.CSSProperties | null>(null);

  const unreadCount = useMemo(
    () => appNotifications.reduce((acc, item) => (item.read ? acc : acc + 1), 0),
    [appNotifications],
  );

  // The activity log also contains notifications for sessions in the inbox.
  const badge = pending.totalCount + appNotifications.filter(item =>
    !item.read && !pending.covered.has(`${item.kind}:${item.sessionId}`)
  ).length;

  useLayoutEffect(() => {
    if (!open) {
      setPos(null);
      return;
    }
    const update = () => {
      const el = triggerRef.current;
      if (!el || typeof window === "undefined") return;
      const rect = el.getBoundingClientRect();
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const width = vw < 640 ? Math.max(200, vw - 24) : Math.min(380, vw - 16);
      const left = vw < 640 ? 12 : Math.max(8, Math.min(rect.right - width, vw - width - 8));
      const top = Math.min(rect.bottom + 6, Math.max(8, vh - 160));
      setPos({
        position: "fixed",
        top: `${top}px`,
        left: `${left}px`,
        width: `${width}px`,
      });
    };
    update();
    window.addEventListener("resize", update);
    window.addEventListener("scroll", update, true);
    return () => {
      window.removeEventListener("resize", update);
      window.removeEventListener("scroll", update, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (
        target &&
        (triggerRef.current?.contains(target) || panelRef.current?.contains(target))
      ) {
        return;
      }
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", onDown);
    window.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  const isSecure = typeof window === "undefined" ? true : window.isSecureContext;
  const supportsBrowserNotify = typeof window !== "undefined" && "Notification" in window;
  const permissionGranted = supportsBrowserNotify && Notification.permission === "granted";

  const toggleDesktopNotifications = async () => {
    if (notificationsEnabled) {
      setNotificationsEnabled(false);
      pushToast("info", "已关闭桌面通知");
      return;
    }
    if (!isSecure) {
      pushToast("info", "局域网 HTTP 仅支持提示音与站内通知");
      return;
    }
    if (!supportsBrowserNotify) {
      pushToast("warn", "当前浏览器不支持桌面通知");
      return;
    }
    if (Notification.permission === "granted") {
      setNotificationsEnabled(true);
      pushToast("ok", "已开启桌面通知");
      return;
    }
    try {
      const perm = await Notification.requestPermission();
      if (perm === "granted") {
        setNotificationsEnabled(true);
        pushToast("ok", "已开启桌面通知");
      } else {
        pushToast("warn", "浏览器未授予通知权限");
      }
    } catch (err) {
      pushToast(
        "warn",
        `请求通知权限失败: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  };

  const sendTestDesktopNotification = () => {
    playSound("info", { volume: soundVolume, force: true });
    if (!isSecure || !supportsBrowserNotify || Notification.permission !== "granted") {
      return;
    }
    try {
      new Notification("Praxis · 测试通知", { body: "桌面通知与提示音工作正常" });
    } catch {
      pushToast("info", "已发送测试通知");
    }
  };

  const handleClickItem = (item: AppNotificationItem) => {
    markNotificationRead(item.id);
    setOpen(false);
    if (item.postId) {
      setViewMode("forum");
      setActiveForumPostId(item.postId);
      return;
    }
    if (item.sessionId) {
      props.onJumpToSession(item.sessionId, item.kind === "decision");
    }
  };

  const mutedAll = !soundEnabled && !notificationsEnabled;

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => {
          if (!open) setTab(pending.totalCount ? "pending" : "all");
          setOpen(!open);
        }}
        className="relative inline-flex h-7 w-7 items-center justify-center rounded border hover:bg-[var(--bg-hover)] sm:h-6 sm:w-6"
        style={{
          borderColor: open ? "var(--signal)" : "var(--border-subtle)",
          color: soundEnabled ? "var(--text-secondary)" : "var(--text-muted)",
        }}
        title={`通知中心 · ${pending.totalCount} 待处理 · ${unreadCount} 条未读通知`}
        aria-label="通知中心"
        aria-expanded={open}
      >
        {mutedAll ? <BellOff size={15} /> : <Bell size={15} />}
        {badge > 0 && (
          <span
            className="tabular pointer-events-none absolute -right-1 -top-1 inline-flex h-4 min-w-4 items-center justify-center rounded-full px-1 text-[10px] font-semibold leading-none"
            style={{
              background: "var(--signal)",
              color: "var(--text-inverse)",
              boxShadow: "0 0 0 1.5px var(--bg-canvas)",
            }}
          >
            {badge > 99 ? "99+" : badge}
          </span>
        )}
      </button>

      {open &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={panelRef}
            role="dialog"
            aria-label="通知中心"
            className="praxis-animate-in z-[110] flex max-h-[calc(100dvh-72px-env(safe-area-inset-top))] flex-col overflow-hidden rounded-lg border text-xs sm:max-h-[calc(100dvh-72px)]"
            style={{
              ...(pos ?? { position: "fixed", top: "42px", right: "12px", width: "320px" }),
              background: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
            <div className="flex shrink-0 gap-4 border-b px-3" style={{ borderColor: "var(--border-subtle)" }}>
              {(["pending", "all"] as const).map(id => (
                <button key={id} type="button" aria-pressed={tab === id}
                  onClick={() => setTab(id)}
                  className="flex items-center gap-1.5 border-b-2 py-2.5 font-medium"
                  style={{
                    color: tab === id ? "var(--accent)" : "var(--text-secondary)",
                    borderColor: tab === id ? "var(--accent)" : "transparent",
                  }}>
                  {id === "pending" ? "待处理" : "全部通知"}
                  <span className="tabular rounded bg-[var(--bg-elevated)] px-1.5 text-[11px]">
                    {id === "pending" ? pending.totalCount : unreadCount}
                  </span>
                </button>
              ))}
            </div>
            {tab === "pending" ? pending.content : (
              <div className="min-h-0 overflow-y-auto">
                {/* Notification list header */}
                <div
                  className="flex shrink-0 items-center justify-between border-b px-3 py-2"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  <div className="flex items-center gap-1.5">
                    <span style={{ color: "var(--text-muted)" }}>通知记录</span>
                    {unreadCount > 0 && (
                      <span
                        className="tabular rounded-full px-1.5 py-0.2 text-[10px] font-medium"
                        style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                      >
                        {unreadCount} 未读
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      disabled={unreadCount === 0}
                      onClick={markAllNotificationsRead}
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                      style={{ color: "var(--text-secondary)" }}
                      title="全部标为已读"
                    >
                      <CheckCheck size={12} />
                      <span>全部已读</span>
                    </button>
                    <button
                      type="button"
                      disabled={appNotifications.length === 0}
                      onClick={clearAppNotifications}
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                      style={{ color: "var(--text-muted)" }}
                      title="清空通知"
                    >
                      <Trash2 size={11} />
                      <span>清空</span>
                    </button>
                  </div>
                </div>

                {/* Notification list */}
                <div className="overscroll-contain">
                  {appNotifications.length === 0 ? (
                    <div
                      className="flex flex-col items-center justify-center gap-1.5 py-8 text-center"
                      style={{ color: "var(--text-muted)" }}
                    >
                      <Bell size={18} className="opacity-45" />
                      <span>暂无新通知</span>
                    </div>
                  ) : (
                    <div className="divide-y" style={{ borderColor: "var(--border-subtle)" }}>
                      {appNotifications.map((item) => (
                        <button
                          key={item.id}
                          type="button"
                          onClick={() => handleClickItem(item)}
                          className="flex w-full items-start gap-2.5 px-3 py-2.5 text-left hover:bg-[var(--bg-hover)]"
                          style={{
                            background: item.read ? "transparent" : "var(--accent-soft)",
                            borderColor: "var(--border-subtle)",
                          }}
                        >
                          <span className="mt-0.5 shrink-0">{renderKindIcon(item.kind)}</span>
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center justify-between gap-2">
                              <span
                                className="truncate font-medium"
                                style={{ color: "var(--text-primary)" }}
                              >
                                {item.title}
                              </span>
                              <div className="flex shrink-0 items-center gap-1.5">
                                <span
                                  className="tabular text-[10px]"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  {formatRelativeTime(item.createdAt)}
                                </span>
                                {!item.read && (
                                  <span
                                    className="inline-block h-2 w-2 rounded-full"
                                    style={{ background: "var(--signal)" }}
                                    aria-label="未读"
                                  />
                                )}
                              </div>
                            </div>
                            {item.body && (
                              <p
                                className="mt-0.5 line-clamp-2 break-words text-[11px] leading-snug"
                                style={{ color: "var(--text-secondary)" }}
                              >
                                {item.body}
                              </p>
                            )}
                          </div>
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            )}
            <details className="shrink-0 max-h-[50dvh] overflow-y-auto border-t" style={{ borderColor: "var(--border-subtle)" }}>
              <summary className="cursor-pointer px-3 py-2 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]">
                提示音与桌面通知
              </summary>
              {/* Top controls: Sound + Volume + Desktop Notification */}
              <div
                className="space-y-2 p-3"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-elevated)" }}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-1.5" style={{ color: "var(--text-primary)" }}>
                    {soundEnabled ? (
                      <Volume2 size={13} style={{ color: "var(--accent)" }} />
                    ) : (
                      <VolumeX size={13} style={{ color: "var(--text-muted)" }} />
                    )}
                    <span className="font-medium">提示音</span>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => playSound("done", { volume: soundVolume, force: true })}
                      className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--text-secondary)",
                        background: "var(--bg-surface)",
                      }}
                      title="试听提示音"
                    >
                      <Play size={10} />
                      <span>试听</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        const next = !soundEnabled;
                        setSoundEnabled(next);
                        if (next) {
                          playSound("info", { volume: soundVolume, force: true });
                        }
                      }}
                      className="rounded border px-2 py-0.5 text-[11px] font-medium"
                      style={{
                        borderColor: soundEnabled ? "var(--ok)" : "var(--border-default)",
                        background: soundEnabled ? "var(--ok-soft)" : "var(--bg-surface)",
                        color: soundEnabled ? "var(--ok)" : "var(--text-secondary)",
                      }}
                    >
                      {soundEnabled ? "已开启" : "已关闭"}
                    </button>
                  </div>
                </div>

                <div className="flex items-center gap-2">
                  <span className="w-8 shrink-0 text-[11px]" style={{ color: "var(--text-muted)" }}>
                    音量
                  </span>
                  <input
                    type="range"
                    min={0.05}
                    max={1}
                    step={0.05}
                    value={soundVolume}
                    onChange={(e) => setSoundVolume(Number(e.target.value))}
                    aria-label="提示音音量"
                    className="h-1.5 flex-1 cursor-pointer accent-[var(--signal)]"
                  />
                  <span
                    className="mono tabular w-8 text-right text-[11px]"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    {Math.round(soundVolume * 100)}%
                  </span>
                </div>

                <div
                  className="flex items-center justify-between gap-2 border-t pt-2"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-1.5" style={{ color: "var(--text-primary)" }}>
                      {notificationsEnabled ? (
                        <Bell size={12} style={{ color: "var(--ok)" }} />
                      ) : (
                        <BellOff size={12} style={{ color: "var(--text-muted)" }} />
                      )}
                      <span className="font-medium">桌面通知</span>
                    </div>
                    {!isSecure && (
                      <div className="mt-0.5 text-[10px]" style={{ color: "var(--text-muted)" }}>
                        局域网 HTTP 仅支持提示音与站内通知
                      </div>
                    )}
                  </div>

                  {isSecure ? (
                    <div className="flex shrink-0 items-center gap-1.5">
                      {permissionGranted && notificationsEnabled && (
                        <button
                          type="button"
                          onClick={sendTestDesktopNotification}
                          className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor: "var(--border-default)",
                            color: "var(--text-secondary)",
                            background: "var(--bg-surface)",
                          }}
                        >
                          测试通知
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={() => void toggleDesktopNotifications()}
                        className="rounded border px-2 py-0.5 text-[11px] font-medium"
                        style={{
                          borderColor: notificationsEnabled ? "var(--ok)" : "var(--border-default)",
                          background: notificationsEnabled ? "var(--ok-soft)" : "var(--bg-surface)",
                          color: notificationsEnabled ? "var(--ok)" : "var(--text-secondary)",
                        }}
                      >
                        {notificationsEnabled ? "已开启" : "开启"}
                      </button>
                    </div>
                  ) : (
                    <span
                      className="shrink-0 rounded border px-1.5 py-0.5 text-[10px]"
                      style={{
                        borderColor: "var(--border-subtle)",
                        color: "var(--text-muted)",
                        background: "var(--bg-surface)",
                      }}
                    >
                      HTTP 模式
                    </span>
                  )}
                </div>
              </div>

            </details>
          </div>,
          document.body,
        )}
    </div>
  );
};
