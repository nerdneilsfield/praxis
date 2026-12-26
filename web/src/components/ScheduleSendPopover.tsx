import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useQueryClient } from "@tanstack/react-query";
import {
  ArrowRight,
  CalendarClock,
  Clock,
  Loader2,
  Repeat,
  Send,
  X,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import type { ScheduleInfo, ScheduleKind } from "../rpc/types.generated";
import { useSuspendNativeBrowser } from "../stores/app";

export interface ScheduleSendPopoverProps {
  open: boolean;
  anchorEl: HTMLElement | null;
  onClose: () => void;
  sessionId: string;
  initialPrompt: string;
  onScheduled: (info: ScheduleInfo, usedDraft: boolean) => void;
}

type PopoverMode = "at" | "repeat";

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

function formatLocalSpec(date: Date): string {
  if (Number.isNaN(date.getTime())) return "";
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ${pad2(date.getHours())}:${pad2(date.getMinutes())}:00`;
}

function formatLocalRfc3339(date: Date): string {
  const offsetMin = -date.getTimezoneOffset();
  const sign = offsetMin >= 0 ? "+" : "-";
  const absMin = Math.abs(offsetMin);
  const tzH = pad2(Math.floor(absMin / 60));
  const tzM = pad2(absMin % 60);
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}T${pad2(date.getHours())}:${pad2(date.getMinutes())}:${pad2(date.getSeconds())}${sign}${tzH}:${tzM}`;
}

function parseLocalDateTimeInput(value: string): Date | null {
  const match =
    /^(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2})(?::(\d{2}))?$/.exec(
      value.trim(),
    );
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const hour = Number(match[4]);
  const minute = Number(match[5]);
  const second = match[6] ? Number(match[6]) : 0;
  const d = new Date(year, month - 1, day, hour, minute, second, 0);
  if (
    Number.isNaN(d.getTime()) ||
    d.getFullYear() !== year ||
    d.getMonth() !== month - 1 ||
    d.getDate() !== day ||
    d.getHours() !== hour ||
    d.getMinutes() !== minute ||
    d.getSeconds() !== second
  ) {
    return null;
  }
  return d;
}

function formatDatetimeLocalInput(date: Date): string {
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}T${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
}

function getTomorrowMorningSpec(): string {
  const d = new Date();
  d.setDate(d.getDate() + 1);
  d.setHours(9, 0, 0, 0);
  return formatLocalRfc3339(d);
}

function datetimeLocalToSpec(value: string): string {
  const parsed = parseLocalDateTimeInput(value);
  return parsed ? formatLocalRfc3339(parsed) : "";
}

const AT_PRESETS: Array<{ id: string; label: string; spec: () => string }> = [
  { id: "10m", label: "10 分钟后", spec: () => "10m" },
  { id: "30m", label: "30 分钟后", spec: () => "30m" },
  { id: "1h", label: "1 小时后", spec: () => "1h" },
  { id: "2h", label: "2 小时后", spec: () => "2h" },
  { id: "tomorrow-9", label: "明早 09:00", spec: getTomorrowMorningSpec },
];

const REPEAT_PRESETS: Array<{
  id: string;
  label: string;
  kind: "every" | "cron";
  spec: string;
}> = [
  { id: "15m", label: "每 15 分钟", kind: "every", spec: "15m" },
  { id: "30m", label: "每 30 分钟", kind: "every", spec: "30m" },
  { id: "1h", label: "每 1 小时", kind: "every", spec: "1h" },
  { id: "6h", label: "每 6 小时", kind: "every", spec: "6h" },
  { id: "daily-9", label: "每天 09:00", kind: "cron", spec: "0 9 * * *" },
  { id: "weekday-9", label: "工作日 09:00", kind: "cron", spec: "0 9 * * 1-5" },
];

export const ScheduleSendPopover: React.FC<ScheduleSendPopoverProps> = ({
  open,
  anchorEl,
  onClose,
  sessionId,
  initialPrompt,
  onScheduled,
}) => {
  const queryClient = useQueryClient();
  const panelRef = useRef<HTMLDivElement | null>(null);
  const promptRef = useRef<HTMLTextAreaElement | null>(null);

  const [mode, setMode] = useState<PopoverMode>("at");
  const [atPresetId, setAtPresetId] = useState<string | null>("30m");
  const [customDateTime, setCustomDateTime] = useState<string>(() =>
    formatDatetimeLocalInput(new Date(Date.now() + 3_600_000)),
  );
  const [repeatKind, setRepeatKind] = useState<"every" | "cron">("every");
  const [repeatSpec, setRepeatSpec] = useState("30m");
  const [prompt, setPrompt] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [posStyle, setPosStyle] = useState<React.CSSProperties>({});
  useSuspendNativeBrowser(open);

  // Sync draft prompt and reset transient state whenever opened.
  useEffect(() => {
    if (!open) return;
    setPrompt(initialPrompt);
    setErrorMsg(null);
    setSubmitting(false);
    setCustomDateTime((prev) =>
      prev || formatDatetimeLocalInput(new Date(Date.now() + 3_600_000)),
    );
    requestAnimationFrame(() => {
      promptRef.current?.focus();
    });
  }, [open, initialPrompt]);

  // Position directly above anchorEl.
  useLayoutEffect(() => {
    if (!open) return;
    const updatePosition = () => {
      if (!anchorEl) {
        setPosStyle({
          right: 16,
          bottom: 72,
          maxHeight: "calc(100dvh - 96px)",
        });
        return;
      }
      const rect = anchorEl.getBoundingClientRect();
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const width = Math.min(368, vw - 24);
      const right = Math.max(12, Math.min(vw - width - 12, vw - rect.right));
      const bottom = Math.max(12, vh - rect.top + 8);
      const maxHeight = Math.max(220, vh - bottom - 16);
      setPosStyle({
        width,
        right,
        bottom,
        maxHeight,
      });
    };

    updatePosition();
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open, anchorEl]);

  // Close on outside click or Escape.
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (panelRef.current?.contains(target)) return;
      onClose();
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [open, onClose]);

  if (!open || typeof document === "undefined") {
    return null;
  }

  const resolveScheduleTarget = (): { kind: ScheduleKind; spec: string } | null => {
    if (mode === "at") {
      if (atPresetId) {
        const preset = AT_PRESETS.find((p) => p.id === atPresetId);
        if (preset) {
          return { kind: "at", spec: preset.spec() };
        }
      }
      const spec = datetimeLocalToSpec(customDateTime);
      if (!spec) {
        setErrorMsg("请选择有效的本地触发时间");
        return null;
      }
      return { kind: "at", spec };
    }
    const spec = repeatSpec.trim();
    if (!spec) {
      setErrorMsg(repeatKind === "every" ? "请输入重复间隔，如 45m 或 2h" : "请输入 Cron 表达式");
      return null;
    }
    return { kind: repeatKind, spec };
  };

  const handleSubmit = async () => {
    if (submitting) return;
    const trimmedPrompt = prompt.trim();
    if (!trimmedPrompt) {
      setErrorMsg("请输入要定时发送的消息正文");
      promptRef.current?.focus();
      return;
    }
    const target = resolveScheduleTarget();
    if (!target) return;

    setSubmitting(true);
    setErrorMsg(null);
    try {
      const info = await rpc.call("schedule/add", {
        session_id: sessionId,
        kind: target.kind,
        spec: target.spec,
        prompt: trimmedPrompt,
      });
      await queryClient.invalidateQueries({ queryKey: ["schedules"] });
      const usedDraft = Boolean(initialPrompt.trim());
      onScheduled(info, usedDraft);
      onClose();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const handleOpenAutomations = () => {
    onClose();
    window.dispatchEvent(new CustomEvent("praxis:open-automations"));
  };

  return createPortal(
    <div
      ref={panelRef}
      role="dialog"
      aria-label="定时与周期发送"
      className="praxis-animate-in fixed z-[120] flex flex-col overflow-y-auto overscroll-contain rounded-xl border p-3 text-xs"
      style={{
        ...posStyle,
        background: "var(--bg-surface)",
        borderColor: "var(--border-strong)",
        color: "var(--text-primary)",
        boxShadow: "var(--shadow-popover)",
      }}
    >
      {/* Header */}
      <div className="mb-2.5 flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-semibold">
          <CalendarClock size={14} style={{ color: "var(--accent)" }} />
          <span>定时 / 周期发送</span>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="rounded p-1 hover:bg-[var(--bg-hover)]"
          style={{ color: "var(--text-muted)" }}
          title="关闭 (Esc)"
          aria-label="关闭定时发送菜单"
        >
          <X size={13} />
        </button>
      </div>

      {/* Mode Switch */}
      <div
        className="mb-2.5 grid grid-cols-2 gap-1 rounded-lg border p-0.5"
        style={{
          borderColor: "var(--border-subtle)",
          background: "var(--bg-canvas)",
        }}
      >
        <button
          type="button"
          onClick={() => {
            setMode("at");
            setErrorMsg(null);
          }}
          className="inline-flex items-center justify-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium"
          style={{
            background: mode === "at" ? "var(--accent-soft)" : "transparent",
            color: mode === "at" ? "var(--accent)" : "var(--text-secondary)",
          }}
        >
          <Clock size={12} />
          <span>定时一次 (at)</span>
        </button>
        <button
          type="button"
          onClick={() => {
            setMode("repeat");
            setErrorMsg(null);
          }}
          className="inline-flex items-center justify-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium"
          style={{
            background: mode === "repeat" ? "var(--accent-soft)" : "transparent",
            color: mode === "repeat" ? "var(--accent)" : "var(--text-secondary)",
          }}
        >
          <Repeat size={12} />
          <span>周期发送 (every / cron)</span>
        </button>
      </div>

      {/* Mode Content */}
      {mode === "at" ? (
        <div className="mb-2.5 space-y-2">
          <div className="flex flex-wrap gap-1.5">
            {AT_PRESETS.map((preset) => {
              const active = atPresetId === preset.id;
              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() => {
                    setAtPresetId(preset.id);
                    setErrorMsg(null);
                  }}
                  className="rounded-md border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: active ? "var(--accent-border)" : "var(--border-default)",
                    background: active ? "var(--accent-soft)" : "var(--bg-elevated)",
                    color: active ? "var(--accent)" : "var(--text-secondary)",
                  }}
                >
                  {preset.label}
                </button>
              );
            })}
          </div>
          <div className="space-y-1">
            <label
              htmlFor="praxis-schedule-at-dt"
              className="block text-[11px]"
              style={{ color: "var(--text-muted)" }}
            >
              或指定本地日期时间
            </label>
            <input
              id="praxis-schedule-at-dt"
              type="datetime-local"
              value={customDateTime}
              onFocus={() => setAtPresetId(null)}
              onChange={(e) => {
                setCustomDateTime(e.target.value);
                setAtPresetId(null);
                setErrorMsg(null);
              }}
              className="mono w-full rounded-md border px-2 py-1 text-xs focus:outline-none"
              style={{
                background: "var(--bg-input)",
                borderColor: atPresetId === null ? "var(--accent-border)" : "var(--border-default)",
                color: "var(--text-primary)",
              }}
            />
          </div>
        </div>
      ) : (
        <div className="mb-2.5 space-y-2">
          <div className="flex flex-wrap gap-1.5">
            {REPEAT_PRESETS.map((preset) => {
              const active = repeatKind === preset.kind && repeatSpec.trim() === preset.spec;
              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() => {
                    setRepeatKind(preset.kind);
                    setRepeatSpec(preset.spec);
                    setErrorMsg(null);
                  }}
                  className="rounded-md border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: active ? "var(--accent-border)" : "var(--border-default)",
                    background: active ? "var(--accent-soft)" : "var(--bg-elevated)",
                    color: active ? "var(--accent)" : "var(--text-secondary)",
                  }}
                >
                  {preset.label}
                </button>
              );
            })}
          </div>
          <div className="flex items-center gap-1.5">
            <div
              className="inline-flex shrink-0 rounded-md border p-0.5"
              style={{
                borderColor: "var(--border-subtle)",
                background: "var(--bg-canvas)",
              }}
            >
              <button
                type="button"
                onClick={() => {
                  setRepeatKind("every");
                  if (!/^\d+[smhd]$/i.test(repeatSpec.trim())) setRepeatSpec("45m");
                  setErrorMsg(null);
                }}
                className="rounded px-1.5 py-0.5 text-[11px]"
                style={{
                  background: repeatKind === "every" ? "var(--accent-soft)" : "transparent",
                  color: repeatKind === "every" ? "var(--accent)" : "var(--text-muted)",
                }}
              >
                间隔
              </button>
              <button
                type="button"
                onClick={() => {
                  setRepeatKind("cron");
                  if (/^\d+[smhd]$/i.test(repeatSpec.trim())) setRepeatSpec("0 9 * * 1-5");
                  setErrorMsg(null);
                }}
                className="rounded px-1.5 py-0.5 text-[11px]"
                style={{
                  background: repeatKind === "cron" ? "var(--accent-soft)" : "transparent",
                  color: repeatKind === "cron" ? "var(--accent)" : "var(--text-muted)",
                }}
              >
                Cron
              </button>
            </div>
            <input
              type="text"
              value={repeatSpec}
              onChange={(e) => {
                setRepeatSpec(e.target.value);
                setErrorMsg(null);
              }}
              placeholder={repeatKind === "every" ? "如 45m、2h" : "如 0 9 * * 1-5"}
              className="mono min-w-0 flex-1 rounded-md border px-2 py-1 text-xs focus:outline-none"
              style={{
                background: "var(--bg-input)",
                borderColor: "var(--border-default)",
                color: "var(--text-primary)",
              }}
            />
          </div>
          <div className="text-[10px]" style={{ color: "var(--text-muted)" }}>
            {repeatKind === "every"
              ? "支持 s / m / h / d 时长格式，例如 45m、2h"
              : "5 段标准 Cron（本地时区）：分 时 日 月 周，如 0 9 * * 1-5"}
          </div>
        </div>
      )}

      {/* Message Body */}
      <div className="mb-2.5 space-y-1">
        <label
          htmlFor="praxis-schedule-prompt"
          className="flex items-center justify-between text-[11px]"
          style={{ color: "var(--text-secondary)" }}
        >
          <span>消息正文</span>
          <span style={{ color: "var(--text-muted)" }}>
            {atPresetId && mode === "at"
              ? `预设: ${AT_PRESETS.find((p) => p.id === atPresetId)?.label ?? ""}`
              : mode === "at"
                ? (() => {
                    const d = customDateTime
                      ? parseLocalDateTimeInput(customDateTime)
                      : new Date();
                    return d ? formatLocalSpec(d).slice(0, 16) : "请选择有效时间";
                  })()
                : `${repeatKind} ${repeatSpec}`}
          </span>
        </label>
        <textarea
          id="praxis-schedule-prompt"
          ref={promptRef}
          rows={3}
          value={prompt}
          onChange={(e) => {
            setPrompt(e.target.value);
            if (errorMsg) setErrorMsg(null);
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return;
            if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
              e.preventDefault();
              void handleSubmit();
            }
          }}
          placeholder="输入到点自动发送给当前会话的指令..."
          className="w-full resize-y rounded-md border px-2.5 py-1.5 text-xs leading-relaxed focus:outline-none"
          style={{
            background: "var(--bg-input)",
            borderColor: "var(--border-default)",
            color: "var(--text-primary)",
          }}
        />
      </div>

      {errorMsg && (
        <div
          className="mb-2 rounded-md border px-2 py-1 text-[11px]"
          style={{
            borderColor: "var(--danger)",
            background: "var(--danger-soft)",
            color: "var(--danger)",
          }}
        >
          {errorMsg}
        </div>
      )}

      {/* Actions */}
      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          onClick={handleOpenAutomations}
          className="inline-flex items-center gap-1 rounded px-1 py-1 text-[11px] hover:underline"
          style={{ color: "var(--accent)" }}
        >
          <span>管理全部自动化任务</span>
          <ArrowRight size={11} />
        </button>
        <button
          type="button"
          disabled={submitting || !prompt.trim()}
          onClick={() => void handleSubmit()}
          className="inline-flex shrink-0 items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium disabled:opacity-40"
          style={{
            background: "var(--accent)",
            color: "var(--text-inverse)",
          }}
        >
          {submitting ? <Loader2 size={12} className="animate-spin" /> : <Send size={12} />}
          <span>确认定时</span>
        </button>
      </div>
    </div>,
    document.body,
  );
};
