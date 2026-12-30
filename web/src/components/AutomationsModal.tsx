import { sessionTitle } from "../utils/sessionTitle";
import React, { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowUpRight,
  CalendarClock,
  ChevronDown,
  ChevronUp,
  Clock,
  History,
  Loader2,
  Plus,
  RefreshCw,
  Repeat,
  Trash2,
  X,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import type {
  ScheduleInfo,
  ScheduleKind,
  ScheduleRun,
  SessionSummary,
} from "../rpc/types.generated";
import { useAppStore } from "../stores/app";
import { sendWithReceipt } from "../rpc/send";
import { scheduleUpdateParams } from "./scheduleUpdate";

export interface AutomationsModalProps {
  open: boolean;
  onClose: () => void;
  activeSessionId: string | null;
  sessions: SessionSummary[];
  onJumpToSession: (sessionId: string) => void;
}

type ModalTab = "tasks" | "runs";
type ScopeFilter = "all" | "current";

function pad2(n: number): string {
  return String(n).padStart(2, "0");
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

function getTomorrowMorningSpec(): string {
  const d = new Date();
  d.setDate(d.getDate() + 1);
  d.setHours(9, 0, 0, 0);
  return formatLocalRfc3339(d);
}

function formatCountdown(nextAtMs: number, nowMs: number): string {
  const diff = nextAtMs - nowMs;
  if (diff <= 0) return "即将触发";
  if (diff < 60_000) return "1 分钟内";
  const totalMin = Math.ceil(diff / 60_000);
  if (totalMin < 60) return `${totalMin} 分钟后`;
  const hours = Math.floor(diff / 3_600_000);
  const mins = Math.floor((diff % 3_600_000) / 60_000);
  if (hours < 24) {
    return mins > 0 ? `${hours} 小时 ${mins} 分钟后` : `${hours} 小时后`;
  }
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  return remHours > 0 ? `${days} 天 ${remHours} 小时后` : `${days} 天后`;
}

function kindBadge(item: ScheduleInfo): {
  label: string;
  bg: string;
  fg: string;
} {
  if (item.kind === "at") {
    return { label: "一次", bg: "var(--signal-soft)", fg: "var(--signal)" };
  }
  if (item.kind === "every") {
    return { label: `每 ${item.spec}`, bg: "var(--accent-soft)", fg: "var(--accent)" };
  }
  return { label: `Cron ${item.spec}`, bg: "var(--ok-soft)", fg: "var(--ok)" };
}

function runStatusBadge(status: string): {
  label: string;
  bg: string;
  fg: string;
} {
  const low = status.toLowerCase();
  if (low === "done" || low === "completed" || low === "ok" || low === "finished") {
    return { label: status, bg: "var(--ok-soft)", fg: "var(--ok)" };
  }
  if (low === "running" || low === "active") {
    return { label: status, bg: "var(--accent-soft)", fg: "var(--accent)" };
  }
  if (low === "failed" || low === "error") {
    return { label: status, bg: "var(--danger-soft)", fg: "var(--danger)" };
  }
  return { label: status || "queued", bg: "var(--warn-soft)", fg: "var(--warn)" };
}

type ScheduleExtras = { purpose?: string; version?: number };

function isSystemSchedule(row: ScheduleInfo): boolean {
  return (row as ScheduleInfo & ScheduleExtras).purpose === "quota_park" || row.created_by === "quota-park";
}

function scheduleVersion(row: ScheduleInfo): number | undefined {
  return (row as ScheduleInfo & ScheduleExtras).version;
}

const CREATE_PRESETS: Record<ScheduleKind, Array<{ label: string; spec: () => string }>> = {
  at: [
    { label: "10 分钟后", spec: () => "10m" },
    { label: "30 分钟后", spec: () => "30m" },
    { label: "1 小时后", spec: () => "1h" },
    { label: "2 小时后", spec: () => "2h" },
    { label: "明早 09:00", spec: getTomorrowMorningSpec },
  ],
  every: [
    { label: "每 15 分钟", spec: () => "15m" },
    { label: "每 30 分钟", spec: () => "30m" },
    { label: "每 1 小时", spec: () => "1h" },
    { label: "每 6 小时", spec: () => "6h" },
  ],
  cron: [
    { label: "每天 09:00", spec: () => "0 9 * * *" },
    { label: "工作日 09:00", spec: () => "0 9 * * 1-5" },
    { label: "每整点", spec: () => "0 * * * *" },
  ],
};

export const AutomationsModal: React.FC<AutomationsModalProps> = ({
  open,
  onClose,
  activeSessionId,
  sessions,
  onJumpToSession,
}) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);

  const [tab, setTab] = useState<ModalTab>("tasks");
  const [scope, setScope] = useState<ScopeFilter>("all");
  const [filterScheduleId, setFilterScheduleId] = useState<string | null>(null);
  const [confirmRemoveId, setConfirmRemoveId] = useState<string | null>(null);
  const [removingId, setRemovingId] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editKind, setEditKind] = useState<ScheduleKind>("every");
  const [editSpec, setEditSpec] = useState("");
  const [editPrompt, setEditPrompt] = useState("");
  const [savingEdit, setSavingEdit] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());

  // Create form state
  const [createOpen, setCreateOpen] = useState(false);
  const [targetSessionId, setTargetSessionId] = useState<string>("");
  const [createKind, setCreateKind] = useState<ScheduleKind>("every");
  const [createSpec, setCreateSpec] = useState("30m");
  const [createPrompt, setCreatePrompt] = useState("");
  const [creating, setCreating] = useState(false);

  const effectiveScope: ScopeFilter = scope === "current" && activeSessionId ? "current" : "all";
  const prevActiveSessionIdRef = useRef(activeSessionId);

  useEffect(() => {
    if (prevActiveSessionIdRef.current !== activeSessionId) {
      prevActiveSessionIdRef.current = activeSessionId;
      if (effectiveScope === "current" && filterScheduleId) {
        setFilterScheduleId(null);
      }
    }
  }, [activeSessionId, effectiveScope, filterScheduleId]);

  const selectableSessions = useMemo(
    () => sessions.filter((s) => s.archived_at == null),
    [sessions],
  );

  const sessionMap = useMemo(() => {
    const map = new Map<string, SessionSummary>();
    for (const s of sessions) {
      map.set(s.session_id, s);
    }
    return map;
  }, [sessions]);

  const sessionLabel = (sid: string): string => {
    const s = sessionMap.get(sid);
    return s ? sessionTitle(s) : `会话 ${sid.slice(0, 8)}`;
  };

  const initSnapshotRef = useRef({
    activeSessionId,
    selectableSessions,
    sessions,
    sessionMap,
  });
  initSnapshotRef.current = {
    activeSessionId,
    selectableSessions,
    sessions,
    sessionMap,
  };

  // Refresh countdown timestamps independently while open.
  useEffect(() => {
    if (!open) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 15_000);
    return () => window.clearInterval(timer);
  }, [open]);

  // Initialize form defaults only when opened/mounted.
  useEffect(() => {
    if (!open) return;
    const {
      activeSessionId: curActiveSessionId,
      selectableSessions: curSelectable,
      sessions: curSessions,
      sessionMap: curMap,
    } = initSnapshotRef.current;
    setConfirmRemoveId(null);
    setTargetSessionId((cur) => {
      if (curActiveSessionId) return curActiveSessionId;
      if (cur && curMap.has(cur)) return cur;
      return curSelectable[0]?.session_id || curSessions[0]?.session_id || "";
    });
  }, [open]);

  // Sync target session when sessions list resolves asynchronously.
  useEffect(() => {
    if (!open || selectableSessions.length === 0) return;
    setTargetSessionId((cur) => {
      if (cur && selectableSessions.some((s) => s.session_id === cur)) {
        return cur;
      }
      if (
        activeSessionId &&
        selectableSessions.some((s) => s.session_id === activeSessionId)
      ) {
        return activeSessionId;
      }
      return selectableSessions[0].session_id;
    });
  }, [open, selectableSessions, activeSessionId]);

  // Escape to close modal.
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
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

  const {
    data: schedulesData,
    isLoading: schedulesLoading,
    refetch: refetchSchedules,
  } = useQuery({
    queryKey: [
      "schedules",
      "automations-modal",
      effectiveScope,
      effectiveScope === "current" ? activeSessionId : null,
    ],
    queryFn: () =>
      rpc.call(
        "schedule/list",
        effectiveScope === "current" && activeSessionId
          ? { session_id: activeSessionId }
          : {},
      ),
    enabled: open,
  });

  const {
    data: runsData,
    isLoading: runsLoading,
    refetch: refetchRuns,
  } = useQuery({
    queryKey: [
      "schedule-runs",
      "automations-modal",
      effectiveScope,
      effectiveScope === "current" ? activeSessionId : null,
      filterScheduleId,
    ],
    queryFn: () =>
      rpc.call("schedule/runs", {
        schedule_id: filterScheduleId ?? undefined,
        session_id:
          !filterScheduleId && effectiveScope === "current" && activeSessionId
            ? activeSessionId
            : undefined,
        limit: 50,
      }),
    enabled: open && tab === "runs",
  });

  const sortedSchedules = useMemo(() => {
    const list = (schedulesData?.schedules ?? []).filter((row) => !isSystemSchedule(row));
    return [...list].sort((a, b) => a.next_at - b.next_at);
  }, [schedulesData]);

  const runs: ScheduleRun[] = runsData?.items ?? [];

  if (!open || typeof document === "undefined") {
    return null;
  }

  const handleJump = (sid: string) => {
    onJumpToSession(sid);
    onClose();
  };

  const handleDelete = async (id: string) => {
    if (removingId) return;
    const row = schedulesData?.schedules?.find((item) => item.id === id);
    if (row && isSystemSchedule(row)) {
      pushToast("warn", "限流恢复任务不能作为普通计划移除");
      return;
    }
    setRemovingId(id);
    try {
      const version = row ? scheduleVersion(row) : undefined;
      await rpc.call(
        "schedule/remove",
        version === undefined ? { id } : { id, version },
      );
      setConfirmRemoveId(null);
      await queryClient.invalidateQueries({ queryKey: ["schedules"] });
      if (filterScheduleId === id) {
        setFilterScheduleId(null);
      }
      pushToast("ok", "已删除自动化任务");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setRemovingId(null);
    }
  };

  const beginEdit = (item: ScheduleInfo) => {
    setConfirmRemoveId(null);
    setEditingId(item.id);
    setEditKind(item.kind);
    setEditSpec(item.spec);
    setEditPrompt(item.prompt);
  };

  const handleUpdate = async (item: ScheduleInfo, e: React.FormEvent) => {
    e.preventDefault();
    if (savingEdit) return;
    const spec = editSpec.trim();
    const prompt = editPrompt.trim();
    if (!spec || !prompt) {
      pushToast("warn", "请填写触发规则与指令内容");
      return;
    }
    setSavingEdit(true);
    try {
      await sendWithReceipt(rpc,
        "schedule/update",
        scheduleUpdateParams(item, editKind, spec, prompt),
      );
      setEditingId(null);
      await queryClient.invalidateQueries({ queryKey: ["schedules"] });
      pushToast("ok", "已更新自动化任务");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSavingEdit(false);
    }
  };

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (creating) return;
    const sid = targetSessionId || activeSessionId;
    if (!sid) {
      pushToast("warn", "请选择目标会话");
      return;
    }
    const rawSpec = createSpec.trim();
    const prompt = createPrompt.trim();
    if (!rawSpec || !prompt) {
      pushToast("warn", "请填写触发规则与指令内容");
      return;
    }
    const localAtDate =
      createKind === "at" ? parseLocalDateTimeInput(rawSpec) : null;
    const spec = localAtDate ? formatLocalRfc3339(localAtDate) : rawSpec;
    setCreating(true);
    try {
      const info = await sendWithReceipt(rpc, "schedule/add", {
        session_id: sid,
        kind: createKind,
        spec,
        prompt,
      });
      await queryClient.invalidateQueries({ queryKey: ["schedules"] });
      setCreatePrompt("");
      setCreateOpen(false);
      pushToast("ok", `已创建自动化任务，下次触发: ${new Date(info.next_at).toLocaleString()}`);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setCreating(false);
    }
  };

  const handleKindChange = (nextKind: ScheduleKind) => {
    setCreateKind(nextKind);
    if (nextKind === "at") setCreateSpec("30m");
    else if (nextKind === "every") setCreateSpec("30m");
    else setCreateSpec("0 9 * * *");
  };

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Automations 自动化中心"
      className="fixed inset-0 z-[110] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-6"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex max-h-[88dvh] w-full max-w-4xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-3"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <CalendarClock size={16} style={{ color: "var(--signal)" }} />
            <span className="text-sm font-semibold">Automations · 定时与周期自动化中心</span>
          </div>

          <div className="flex items-center gap-2">
            {/* Scope Filter */}
            <div
              className="inline-flex rounded-lg border p-0.5 text-[11px]"
              style={{
                borderColor: "var(--border-subtle)",
                background: "var(--bg-canvas)",
              }}
            >
              <button
                type="button"
                onClick={() => setScope("all")}
                className="rounded-md px-2 py-1 font-medium"
                style={{
                  background: effectiveScope === "all" ? "var(--accent-soft)" : "transparent",
                  color: effectiveScope === "all" ? "var(--accent)" : "var(--text-secondary)",
                }}
              >
                全部会话
              </button>
              <button
                type="button"
                disabled={!activeSessionId}
                onClick={() => {
                  setScope("current");
                  if (filterScheduleId) {
                    const matched = sortedSchedules.find(
                      (s) => s.id === filterScheduleId,
                    );
                    if (!matched || matched.session_id !== activeSessionId) {
                      setFilterScheduleId(null);
                    }
                  }
                }}
                className="rounded-md px-2 py-1 font-medium disabled:opacity-40"
                style={{
                  background: effectiveScope === "current" ? "var(--accent-soft)" : "transparent",
                  color: effectiveScope === "current" ? "var(--accent)" : "var(--text-secondary)",
                }}
              >
                仅当前会话
              </button>
            </div>

            <button
              type="button"
              onClick={() => {
                void refetchSchedules();
                if (tab === "runs") void refetchRuns();
              }}
              className="rounded border p-1.5 hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
              title="刷新"
              aria-label="刷新自动化列表"
            >
              <RefreshCw size={13} />
            </button>

            <button
              type="button"
              onClick={onClose}
              className="rounded border p-1.5 hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)" }}
              title="关闭 (Esc)"
              aria-label="关闭自动化中心"
            >
              <X size={14} />
            </button>
          </div>
        </div>

        {/* Sub-navigation Tabs + New Automation Button */}
        <div
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-2 text-xs"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => setTab("tasks")}
              className="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 font-medium"
              style={{
                background: tab === "tasks" ? "var(--accent-soft)" : "transparent",
                color: tab === "tasks" ? "var(--accent)" : "var(--text-secondary)",
              }}
            >
              <Repeat size={13} />
              <span>定时与周期任务 ({sortedSchedules.length})</span>
            </button>
            <button
              type="button"
              onClick={() => setTab("runs")}
              className="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 font-medium"
              style={{
                background: tab === "runs" ? "var(--accent-soft)" : "transparent",
                color: tab === "runs" ? "var(--accent)" : "var(--text-secondary)",
              }}
            >
              <History size={13} />
              <span>运行记录</span>
            </button>
          </div>

          {tab === "tasks" && (
            <button
              type="button"
              onClick={() => setCreateOpen((v) => !v)}
              className="inline-flex items-center gap-1 rounded-md border px-2.5 py-1 text-xs font-medium hover:bg-[var(--bg-hover)]"
              style={{
                borderColor: createOpen ? "var(--accent-border)" : "var(--border-default)",
                background: createOpen ? "var(--accent-soft)" : "var(--bg-surface)",
                color: createOpen ? "var(--accent)" : "var(--text-primary)",
              }}
            >
              <Plus size={13} />
              <span>新建自动化</span>
              {createOpen ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
            </button>
          )}
        </div>

        {/* Body */}
        <div className="min-h-0 flex-1 overflow-y-auto p-4 text-xs">
          {tab === "tasks" && (
            <div className="space-y-3">
              {/* Collapsible Create Form */}
              {createOpen && (
                <form
                  onSubmit={(e) => void handleCreate(e)}
                  className="space-y-3 rounded-xl border p-3.5"
                  style={{
                    borderColor: "var(--accent-border)",
                    background: "var(--bg-canvas)",
                  }}
                >
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                    <div>
                      <label
                        className="mb-1 block text-[11px] font-medium"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        目标会话
                      </label>
                      <select
                        value={targetSessionId}
                        onChange={(e) => setTargetSessionId(e.target.value)}
                        className="w-full rounded-md border px-2 py-1.5 text-xs focus:outline-none"
                        style={{
                          background: "var(--bg-input)",
                          borderColor: "var(--border-default)",
                          color: "var(--text-primary)",
                        }}
                      >
                        {selectableSessions.length === 0 && (
                          <option value="">暂无可用会话</option>
                        )}
                        {activeSessionId &&
                          !selectableSessions.some((s) => s.session_id === activeSessionId) && (
                            <option value={activeSessionId}>
                              {sessionLabel(activeSessionId)}
                            </option>
                          )}
                        {selectableSessions.map((s) => (
                          <option key={s.session_id} value={s.session_id}>
                            {sessionTitle(s)}
                          </option>
                        ))}
                      </select>
                    </div>

                    <div>
                      <label
                        className="mb-1 block text-[11px] font-medium"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        调度模式
                      </label>
                      <select
                        value={createKind}
                        onChange={(e) => handleKindChange(e.target.value as ScheduleKind)}
                        className="w-full rounded-md border px-2 py-1.5 text-xs focus:outline-none"
                        style={{
                          background: "var(--bg-input)",
                          borderColor: "var(--border-default)",
                          color: "var(--text-primary)",
                        }}
                      >
                        <option value="at">定时一次 (at)</option>
                        <option value="every">固定间隔 (every)</option>
                        <option value="cron">Cron 表达式 (cron)</option>
                      </select>
                    </div>

                    <div>
                      <label
                        className="mb-1 block text-[11px] font-medium"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        触发规则 (spec)
                      </label>
                      <input
                        type="text"
                        value={createSpec}
                        onChange={(e) => setCreateSpec(e.target.value)}
                        placeholder={
                          createKind === "cron"
                            ? "0 9 * * 1-5"
                            : createKind === "at"
                              ? "30m 或 YYYY-MM-DD HH:MM:00"
                              : "30m / 2h"
                        }
                        className="mono w-full rounded-md border px-2 py-1.5 text-xs focus:outline-none"
                        style={{
                          background: "var(--bg-input)",
                          borderColor: "var(--border-default)",
                          color: "var(--text-primary)",
                        }}
                      />
                    </div>
                  </div>

                  {/* Quick Presets */}
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      常用预设:
                    </span>
                    {CREATE_PRESETS[createKind].map((preset) => {
                      const val = preset.spec();
                      const active = createSpec.trim() === val;
                      return (
                        <button
                          key={preset.label}
                          type="button"
                          onClick={() => setCreateSpec(val)}
                          className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor: active
                              ? "var(--accent-border)"
                              : "var(--border-default)",
                            background: active ? "var(--accent-soft)" : "var(--bg-elevated)",
                            color: active ? "var(--accent)" : "var(--text-secondary)",
                          }}
                        >
                          {preset.label}
                        </button>
                      );
                    })}
                  </div>

                  <div>
                    <label
                      className="mb-1 block text-[11px] font-medium"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      Prompt 内容
                    </label>
                    <textarea
                      rows={3}
                      value={createPrompt}
                      onChange={(e) => setCreatePrompt(e.target.value)}
                      placeholder="输入到点自动发往目标会话的指令..."
                      className="w-full resize-y rounded-md border px-2.5 py-1.5 text-xs leading-relaxed focus:outline-none"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                    />
                  </div>

                  <div className="flex items-center justify-end gap-2">
                    <button
                      type="button"
                      onClick={() => setCreateOpen(false)}
                      className="rounded-md border px-3 py-1.5 text-xs hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      取消
                    </button>
                    <button
                      type="submit"
                      disabled={creating || !createSpec.trim() || !createPrompt.trim()}
                      className="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium disabled:opacity-40"
                      style={{
                        background: "var(--accent)",
                        color: "var(--text-inverse)",
                      }}
                    >
                      {creating ? (
                        <Loader2 size={12} className="animate-spin" />
                      ) : (
                        <Plus size={12} />
                      )}
                      <span>创建任务</span>
                    </button>
                  </div>
                </form>
              )}

              {/* Task List */}
              {schedulesLoading ? (
                <div
                  className="flex items-center justify-center gap-2 py-12"
                  style={{ color: "var(--text-muted)" }}
                >
                  <Loader2 size={15} className="animate-spin" />
                  <span>正在加载自动化任务...</span>
                </div>
              ) : sortedSchedules.length === 0 ? (
                <div
                  className="rounded-xl border border-dashed px-4 py-12 text-center"
                  style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
                >
                  {effectiveScope === "current"
                    ? "当前会话暂无定时或周期任务。长按/右键「发送」按钮，或点击右上角「新建自动化」创建。"
                    : "暂无定时或周期任务。长按/右键输入框「发送」按钮即可快速设定。"}
                </div>
              ) : (
                <div className="space-y-2">
                  {sortedSchedules.map((item) => {
                    const badge = kindBadge(item);
                    const isConfirming = confirmRemoveId === item.id;
                    return (
                      <div
                        key={item.id}
                        className="rounded-xl border p-3"
                        style={{
                          borderColor: "var(--border-subtle)",
                          background: "var(--bg-canvas)",
                        }}
                      >
                        <div className="flex flex-wrap items-start justify-between gap-2">
                          <div className="flex min-w-0 flex-wrap items-center gap-2">
                            <span
                              className="mono rounded-md px-2 py-0.5 text-[11px] font-medium"
                              style={{ background: badge.bg, color: badge.fg }}
                            >
                              {badge.label}
                            </span>
                            <span
                              className="inline-flex items-center gap-1 text-[11px]"
                              style={{ color: "var(--text-secondary)" }}
                            >
                              <Clock size={11} style={{ color: "var(--accent)" }} />
                              <span className="mono tabular">
                                {new Date(item.next_at).toLocaleString()}
                              </span>
                            </span>
                            <span
                              className="rounded px-1.5 py-0.5 text-[10px] font-medium"
                              style={{
                                background: "var(--bg-elevated)",
                                color: "var(--warn)",
                              }}
                            >
                              {formatCountdown(item.next_at, nowMs)}
                            </span>
                            <button
                              type="button"
                              onClick={() => handleJump(item.session_id)}
                              className="inline-flex max-w-[220px] items-center gap-0.5 rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                              style={{
                                borderColor: "var(--border-default)",
                                color: "var(--accent)",
                              }}
                              title={`跳转到会话 ${item.session_id}`}
                            >
                              <span className="truncate">{sessionLabel(item.session_id)}</span>
                              <ArrowUpRight size={11} className="shrink-0" />
                            </button>
                          </div>

                          <div className="flex shrink-0 items-center gap-1.5">
                            <button
                              type="button"
                              onClick={() => {
                                setFilterScheduleId(item.id);
                                setTab("runs");
                              }}
                              className="inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                              style={{
                                borderColor: "var(--border-default)",
                                color: "var(--text-secondary)",
                              }}
                            >
                              <History size={11} />
                              <span>查看该任务历史</span>
                            </button>
                            {editingId === item.id ? (
                              <span className="inline-flex items-center gap-1">
                                <button
                                  type="button"
                                  form={`edit-schedule-${item.id}`}
                                  disabled={savingEdit}
                                  className="rounded px-2 py-1 text-[11px] font-medium disabled:opacity-50"
                                  style={{
                                    background: "var(--accent)",
                                    color: "var(--text-inverse)",
                                  }}
                                >
                                  {savingEdit ? "保存中..." : "保存"}
                                </button>
                                <button
                                  type="button"
                                  onClick={() => setEditingId(null)}
                                  className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                                  style={{
                                    borderColor: "var(--border-default)",
                                    color: "var(--text-secondary)",
                                  }}
                                >
                                  取消
                                </button>
                              </span>
                            ) : (
                              <button
                                type="button"
                                onClick={() => beginEdit(item)}
                                className="inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                                style={{
                                  borderColor: "var(--border-default)",
                                  color: "var(--text-secondary)",
                                }}
                                title="编辑该任务"
                              >
                                <span>编辑</span>
                              </button>
                            )}
                            {isConfirming ? (
                              <span className="inline-flex items-center gap-1">
                                <button
                                  type="button"
                                  disabled={removingId === item.id}
                                  onClick={() => void handleDelete(item.id)}
                                  className="rounded px-2 py-1 text-[11px] font-medium disabled:opacity-50"
                                  style={{
                                    background: "var(--danger)",
                                    color: "var(--text-inverse)",
                                  }}
                                >
                                  {removingId === item.id ? "删除中..." : "确认删除"}
                                </button>
                                <button
                                  type="button"
                                  onClick={() => setConfirmRemoveId(null)}
                                  className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                                  style={{
                                    borderColor: "var(--border-default)",
                                    color: "var(--text-secondary)",
                                  }}
                                >
                                  取消
                                </button>
                              </span>
                            ) : (
                              <button
                                type="button"
                                onClick={() => setConfirmRemoveId(item.id)}
                                className="inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] hover:bg-[var(--danger-soft)]"
                                style={{
                                  borderColor: "var(--border-default)",
                                  color: "var(--danger)",
                                }}
                                title="删除该任务"
                              >
                                <Trash2 size={11} />
                                <span>删除</span>
                              </button>
                            )}
                          </div>
                        </div>

                        {editingId === item.id ? (
                          <form
                            id={`edit-schedule-${item.id}`}
                            onSubmit={(e) => void handleUpdate(item, e)}
                            className="mt-2 space-y-2 rounded-lg border p-2.5"
                            style={{
                              borderColor: "var(--border-subtle)",
                              background: "var(--bg-surface)",
                            }}
                          >
                            <div className="grid grid-cols-[auto_1fr] gap-2">
                              <select
                                aria-label="编辑触发方式"
                                value={editKind}
                                onChange={(e) => setEditKind(e.target.value as ScheduleKind)}
                                className="rounded-md border px-2 py-1.5 text-xs focus:outline-none"
                                style={{
                                  background: "var(--bg-input)",
                                  borderColor: "var(--border-default)",
                                  color: "var(--text-primary)",
                                }}
                              >
                                <option value="at">定时一次 (at)</option>
                                <option value="every">固定间隔 (every)</option>
                                <option value="cron">Cron 表达式 (cron)</option>
                              </select>
                              <input
                                aria-label="编辑触发规则"
                                value={editSpec}
                                onChange={(e) => setEditSpec(e.target.value)}
                                className="mono rounded-md border px-2 py-1.5 text-xs focus:outline-none"
                                style={{
                                  background: "var(--bg-input)",
                                  borderColor: "var(--border-default)",
                                  color: "var(--text-primary)",
                                }}
                              />
                            </div>
                            <textarea
                              aria-label="编辑任务指令"
                              rows={2}
                              value={editPrompt}
                              onChange={(e) => setEditPrompt(e.target.value)}
                              className="w-full resize-y rounded-md border px-2.5 py-1.5 text-xs leading-relaxed focus:outline-none"
                              style={{
                                background: "var(--bg-input)",
                                borderColor: "var(--border-default)",
                                color: "var(--text-primary)",
                              }}
                            />
                          </form>
                        ) : (
                          <div
                            className="mt-2 whitespace-pre-wrap break-words rounded-lg border px-2.5 py-2 text-xs leading-relaxed"
                            style={{
                              borderColor: "var(--border-subtle)",
                              background: "var(--bg-surface)",
                              color: "var(--text-primary)",
                            }}
                          >
                            {item.prompt}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {tab === "runs" && (
            <div className="space-y-3">
              {filterScheduleId && (
                <div
                  className="flex items-center justify-between gap-2 rounded-lg border px-3 py-2"
                  style={{
                    borderColor: "var(--accent-border)",
                    background: "var(--accent-soft)",
                    color: "var(--accent)",
                  }}
                >
                  <span className="mono truncate text-[11px]">
                    已筛选任务 ID: {filterScheduleId}
                  </span>
                  <button
                    type="button"
                    onClick={() => setFilterScheduleId(null)}
                    className="inline-flex shrink-0 items-center gap-1 rounded px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                  >
                    <X size={11} />
                    <span>显示全部记录</span>
                  </button>
                </div>
              )}

              {runsLoading ? (
                <div
                  className="flex items-center justify-center gap-2 py-12"
                  style={{ color: "var(--text-muted)" }}
                >
                  <Loader2 size={15} className="animate-spin" />
                  <span>正在加载运行记录...</span>
                </div>
              ) : runs.length === 0 ? (
                <div
                  className="rounded-xl border border-dashed px-4 py-12 text-center"
                  style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
                >
                  暂无触发运行记录。
                </div>
              ) : (
                <div className="space-y-2">
                  {runs.map((run) => {
                    const st = runStatusBadge(run.status);
                    return (
                      <div
                        key={run.id}
                        className="rounded-xl border p-3"
                        style={{
                          borderColor: "var(--border-subtle)",
                          background: "var(--bg-canvas)",
                        }}
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex flex-wrap items-center gap-2">
                            <span
                              className="mono rounded px-1.5 py-0.5 text-[10px] font-semibold uppercase"
                              style={{ background: st.bg, color: st.fg }}
                            >
                              {st.label}
                            </span>
                            <span className="mono tabular text-[11px]">
                              {new Date(run.scheduled_at).toLocaleString()}
                            </span>
                            <button
                              type="button"
                              onClick={() => handleJump(run.session_id)}
                              className="inline-flex max-w-[220px] items-center gap-0.5 rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                              style={{
                                borderColor: "var(--border-default)",
                                color: "var(--accent)",
                              }}
                            >
                              <span className="truncate">{sessionLabel(run.session_id)}</span>
                              <ArrowUpRight size={11} className="shrink-0" />
                            </button>
                          </div>

                          <div
                            className="mono tabular flex flex-wrap items-center gap-2 text-[11px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {run.elapsed_seconds != null && (
                              <span>{run.elapsed_seconds.toFixed(1)}s</span>
                            )}
                            {run.tokens != null && <span>{run.tokens.toLocaleString()} tok</span>}
                            {run.cost_usd != null && <span>${run.cost_usd.toFixed(4)}</span>}
                          </div>
                        </div>

                        <div
                          className="mt-2 truncate text-[11px] font-medium"
                          style={{ color: "var(--text-secondary)" }}
                          title={run.prompt}
                        >
                          指令: {run.prompt}
                        </div>

                        {run.result && (
                          <div
                            className="mt-1.5 whitespace-pre-wrap break-words rounded-lg border px-2.5 py-1.5 text-[11px] leading-relaxed"
                            style={{
                              borderColor: "var(--border-subtle)",
                              background: "var(--bg-surface)",
                              color: "var(--text-primary)",
                            }}
                          >
                            {run.result}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </div>,
    document.body,
  );
};
