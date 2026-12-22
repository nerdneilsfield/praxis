import React, { useEffect, useRef, useState } from "react";
import { Bell, BellOff, Check, LogOut, Moon, Palette, Sun, Volume2, VolumeX } from "lucide-react";
import {
  JAPANESE_PALETTES,
  useAppStore,
  type DensityMode,
  type FontScale,
} from "../stores/app";
import { playSound } from "../utils/sound";

export const ThemeMenu: React.FC<{ onLogout?: () => Promise<void> | void }> = ({ onLogout }) => {
  const palette = useAppStore((s) => s.palette);
  const theme = useAppStore((s) => s.theme);
  const density = useAppStore((s) => s.density);
  const fontScale = useAppStore((s) => s.fontScale);
  const notificationsEnabled = useAppStore((s) => s.notificationsEnabled);
  const soundEnabled = useAppStore((s) => s.soundEnabled);
  const soundVolume = useAppStore((s) => s.soundVolume);
  const setPalette = useAppStore((s) => s.setPalette);
  const toggleTheme = useAppStore((s) => s.toggleTheme);
  const setDensity = useAppStore((s) => s.setDensity);
  const setFontScale = useAppStore((s) => s.setFontScale);
  const setNotificationsEnabled = useAppStore((s) => s.setNotificationsEnabled);
  const setSoundEnabled = useAppStore((s) => s.setSoundEnabled);
  const pushToast = useAppStore((s) => s.pushToast);

  const [open, setOpen] = useState(false);
  const [confirmLogout, setConfirmLogout] = useState(false);
  const ref = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) {
      setConfirmLogout(false);
      return;
    }
    const onDown = (e: PointerEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const currentMeta = JAPANESE_PALETTES.find((p) => p.id === palette) ?? JAPANESE_PALETTES[0];

  const toggleNotifications = async () => {
    if (notificationsEnabled) {
      setNotificationsEnabled(false);
      pushToast("info", "已关闭桌面通知");
      return;
    }
    if (typeof window !== "undefined" && !window.isSecureContext) {
      pushToast("warn", "浏览器通知需要 HTTPS 或本机访问");
      return;
    }
    if (typeof window === "undefined" || !("Notification" in window)) {
      pushToast("warn", "当前浏览器不支持桌面通知");
      return;
    }
    if (Notification.permission === "granted") {
      setNotificationsEnabled(true);
      pushToast("ok", "已开启后台审批与完成通知");
      return;
    }
    try {
      const perm = await Notification.requestPermission();
      if (perm === "granted") {
        setNotificationsEnabled(true);
        pushToast("ok", "已开启后台审批与完成通知");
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

  return (
    <div ref={ref} className="relative">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="inline-flex h-8 w-8 items-center justify-center gap-1.5 rounded border text-xs hover:bg-[var(--bg-hover)] sm:h-7 sm:w-auto sm:px-2"
        style={{
          borderColor: open ? "var(--signal)" : "var(--border-subtle)",
          color: "var(--text-secondary)",
        }}
        title={`日本传统色主题 · 当前：${currentMeta.name}`}
        aria-label="外观与日本配色"
        aria-expanded={open}
      >
        <Palette size={14} className="sm:hidden" />
        <span className="hidden items-center gap-0.5 sm:inline-flex">
          {currentMeta.swatches.map((hex, i) => (
            <span
              key={i}
              className="inline-block h-2.5 w-2.5 rounded-full border"
              style={{ background: hex, borderColor: "var(--border-strong)" }}
            />
          ))}
        </span>
        <Palette size={12} className="hidden sm:inline" />
      </button>

      {open && (
        <div
          className="praxis-animate-in fixed inset-x-3 top-[calc(3rem+env(safe-area-inset-top))] z-40 mt-1.5 max-h-[calc(100dvh-64px-env(safe-area-inset-top))] w-auto overflow-y-auto overscroll-contain rounded-lg border p-3 text-xs sm:absolute sm:inset-x-auto sm:right-0 sm:top-full sm:max-h-[calc(100dvh-64px)] sm:w-80"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-strong)",
            boxShadow: "var(--shadow-popover)",
          }}
        >
          <div className="mb-2 flex items-center justify-between">
            <span className="font-semibold">和色主题 · Japanese Palettes</span>
            <button
              type="button"
              onClick={toggleTheme}
              className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
              title="快速切换明暗"
            >
              {theme === "dark" ? <Sun size={11} /> : <Moon size={11} />}
              <span>{theme === "dark" ? "切至浅色" : "切至深色"}</span>
            </button>
          </div>

          <div className="grid grid-cols-2 gap-1.5">
            {JAPANESE_PALETTES.map((p) => {
              const active = p.id === palette;
              return (
                <button
                  key={p.id}
                  type="button"
                  onClick={() => setPalette(p.id)}
                  className="flex flex-col items-start rounded-md border p-2 text-left hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: active ? "var(--signal)" : "var(--border-subtle)",
                    background: active ? "var(--signal-soft)" : "var(--bg-canvas)",
                  }}
                >
                  <div className="flex w-full items-center justify-between">
                    <span className="font-medium" style={{ color: "var(--text-primary)" }}>
                      {p.name}
                    </span>
                    {active && <Check size={12} style={{ color: "var(--signal)" }} />}
                  </div>
                  <div className="mt-1 flex items-center gap-1">
                    {p.swatches.map((hex, i) => (
                      <span
                        key={i}
                        className="inline-block h-3 w-5 rounded-sm border"
                        style={{ background: hex, borderColor: "var(--border-default)" }}
                      />
                    ))}
                    <span className="mono ml-auto text-[10px]" style={{ color: "var(--text-muted)" }}>
                      {p.mode === "light" ? "明" : "暗"}
                    </span>
                  </div>
                </button>
              );
            })}
          </div>

          {/* Density & Font scale */}
          <div
            className="mt-3 grid grid-cols-2 gap-2 border-t pt-2.5"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <div>
              <div className="mb-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
                排版密度
              </div>
              <div className="grid grid-cols-3 gap-1">
                {(
                  [
                    ["compact", "紧凑"],
                    ["comfortable", "标准"],
                    ["spacious", "舒展"],
                  ] as Array<[DensityMode, string]>
                ).map(([id, label]) => (
                  <button
                    key={id}
                    type="button"
                    onClick={() => setDensity(id)}
                    className="rounded border py-1 text-[11px]"
                    style={{
                      borderColor: density === id ? "var(--accent)" : "var(--border-subtle)",
                      background: density === id ? "var(--accent-soft)" : "transparent",
                      color: density === id ? "var(--accent)" : "var(--text-secondary)",
                    }}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>

            <div>
              <div className="mb-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
                阅读字号
              </div>
              <div className="grid grid-cols-3 gap-1">
                {(
                  [
                    ["sm", "小"],
                    ["md", "中"],
                    ["lg", "大"],
                  ] as Array<[FontScale, string]>
                ).map(([id, label]) => (
                  <button
                    key={id}
                    type="button"
                    onClick={() => setFontScale(id)}
                    className="rounded border py-1 text-[11px]"
                    style={{
                      borderColor: fontScale === id ? "var(--accent)" : "var(--border-subtle)",
                      background: fontScale === id ? "var(--accent-soft)" : "transparent",
                      color: fontScale === id ? "var(--accent)" : "var(--text-secondary)",
                    }}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
          </div>

          <div
            className="mt-2.5 flex items-center justify-between border-t pt-2.5"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <div className="flex items-center gap-1.5" style={{ color: "var(--text-secondary)" }}>
              {notificationsEnabled ? <Bell size={12} /> : <BellOff size={12} />}
              <span>后台审批与完成通知</span>
            </div>
            <button
              type="button"
              onClick={() => void toggleNotifications()}
              className="rounded border px-2 py-0.5 text-[11px]"
              style={{
                borderColor: notificationsEnabled ? "var(--ok)" : "var(--border-default)",
                background: notificationsEnabled ? "var(--ok-soft)" : "transparent",
                color: notificationsEnabled ? "var(--ok)" : "var(--text-secondary)",
              }}
            >
              {notificationsEnabled ? "已开启" : "开启"}
            </button>
          </div>

          <div
            className="mt-2 flex items-center justify-between border-t pt-2"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <div className="flex items-center gap-1.5" style={{ color: "var(--text-secondary)" }}>
              {soundEnabled ? <Volume2 size={12} /> : <VolumeX size={12} />}
              <span>提示音</span>
            </div>
            <button
              type="button"
              onClick={() => {
                const next = !soundEnabled;
                setSoundEnabled(next);
                if (next) {
                  playSound("info", { volume: soundVolume, force: true });
                }
              }}
              className="rounded border px-2 py-0.5 text-[11px]"
              style={{
                borderColor: soundEnabled ? "var(--ok)" : "var(--border-default)",
                background: soundEnabled ? "var(--ok-soft)" : "transparent",
                color: soundEnabled ? "var(--ok)" : "var(--text-secondary)",
              }}
            >
              {soundEnabled ? "已开启" : "开启"}
            </button>
          </div>

          {onLogout && (
            <div
              className="mt-2.5 flex items-center justify-between border-t pt-2.5 sm:hidden"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <span style={{ color: "var(--text-secondary)" }}>会话认证</span>
              <button
                type="button"
                onClick={() => {
                  if (!confirmLogout) {
                    setConfirmLogout(true);
                    return;
                  }
                  setOpen(false);
                  void onLogout();
                }}
                className="inline-flex min-h-8 items-center gap-1 rounded border px-2.5 py-1 text-[11px] font-medium"
                style={{
                  borderColor: confirmLogout ? "var(--danger)" : "var(--border-default)",
                  background: confirmLogout ? "var(--danger-soft)" : "transparent",
                  color: confirmLogout ? "var(--danger)" : "var(--text-secondary)",
                }}
              >
                <LogOut size={11} />
                <span>{confirmLogout ? "确认退出登录" : "退出登录"}</span>
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
};
