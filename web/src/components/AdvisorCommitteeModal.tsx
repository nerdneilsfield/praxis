import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertCircle,
  CheckCircle2,
  ExternalLink,
  FilePlus2,
  Loader2,
  Play,
  Sparkles,
  Users,
  X,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import { newClientMsgId } from "../rpc/client";
import type { SessionEvent } from "../rpc/types.generated";
import { useAppStore } from "../stores/app";
import { RichMarkdown } from "./RichMarkdown";

export interface AdvisorCommitteeModalProps {
  open: boolean;
  onClose: () => void;
  sessionId: string | null;
  workspace: string;
  initialMode?: "advisor" | "committee";
  initialPrompt?: string;
  onInsertToDraft: (text: string) => void;
  onOpenSessionTab: (sessionId: string) => void;
}

type ConsultMode = "advisor" | "committee";

interface CatalogModel {
  id?: string;
  key?: string;
  provider?: string;
  usable?: boolean;
}

interface TargetOption {
  id: string;
  kind: "native" | "acp";
  value: string;
  label: string;
}

interface ConsultSlotState {
  roleLabel: string;
  target: TargetOption | null;
  sessionId: string | null;
  status: "idle" | "running" | "done" | "error" | "cancelled";
  text: string;
  error: string | null;
  durationMs: number | null;
  lastSeq: number;
  pollFailures: number;
}

const MAX_CONSECUTIVE_POLL_FAILURES = 5;

function createEmptySlot(roleLabel: string): ConsultSlotState {
  return {
    roleLabel,
    target: null,
    sessionId: null,
    status: "idle",
    text: "",
    error: null,
    durationMs: null,
    lastSeq: 0,
    pollFailures: 0,
  };
}

function extractModelOutputText(payload: unknown): string {
  const parts: string[] = [];
  const items = Array.isArray(payload)
    ? payload
    : payload &&
        typeof payload === "object" &&
        Array.isArray((payload as Record<string, unknown>).output)
      ? ((payload as Record<string, unknown>).output as unknown[])
      : null;

  if (items) {
    for (const item of items) {
      if (!item || typeof item !== "object") continue;
      const obj = item as Record<string, unknown>;
      if (obj.type === "message" && Array.isArray(obj.content)) {
        for (const part of obj.content) {
          if (part && typeof part === "object") {
            const text = (part as Record<string, unknown>).text;
            if (typeof text === "string" && text) parts.push(text);
          }
        }
      } else if (typeof obj.text === "string" && obj.text && obj.type !== "reasoning") {
        parts.push(obj.text);
      }
    }
  } else if (payload && typeof payload === "object") {
    const text = (payload as Record<string, unknown>).text;
    if (typeof text === "string" && text) parts.push(text);
  }
  return parts.join("");
}

function parseHistoryEvents(
  events: SessionEvent[],
  prevLastSeq: number,
): {
  chunks: string[];
  finishedText: string | null;
  status: "done" | "error" | "cancelled" | null;
  error: string | null;
  maxSeq: number;
} {
  const chunks: string[] = [];
  let finishedText: string | null = null;
  let status: "done" | "error" | "cancelled" | null = null;
  let error: string | null = null;
  let maxSeq = prevLastSeq;

  for (const ev of events) {
    if (ev.seq > maxSeq) maxSeq = ev.seq;
    const p =
      ev.payload && typeof ev.payload === "object"
        ? (ev.payload as Record<string, unknown>)
        : {};
    if (ev.kind === "model_output") {
      const txt = extractModelOutputText(ev.payload).trim();
      if (txt) chunks.push(txt);
    } else if (ev.kind === "turn_finished") {
      status = "done";
      if (typeof p.text === "string" && p.text.trim()) {
        finishedText = p.text.trim();
      }
    } else if (ev.kind === "turn_failed") {
      status = "error";
      error = String(p.reason ?? p.error ?? p.message ?? "执行失败");
    } else if (ev.kind === "turn_cancelled") {
      status = "cancelled";
      error = String(p.reason ?? "回合已取消");
    }
  }

  return { chunks, finishedText, status, error, maxSeq };
}

export const AdvisorCommitteeModal: React.FC<AdvisorCommitteeModalProps> = ({
  open,
  onClose,
  sessionId,
  workspace,
  initialMode,
  initialPrompt,
  onInsertToDraft,
  onOpenSessionTab,
}) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);

  const [mode, setMode] = useState<ConsultMode>(initialMode ?? "advisor");
  const [targetAId, setTargetAId] = useState("");
  const [targetBId, setTargetBId] = useState("");
  const [focusPrompt, setFocusPrompt] = useState(initialPrompt ?? "");
  const [launching, setLaunching] = useState(false);

  const [slots, setSlots] = useState<ConsultSlotState[]>([createEmptySlot("顾问")]);
  const slotsRef = useRef<ConsultSlotState[]>(slots);
  slotsRef.current = slots;
  const pollTimerRef = useRef<number | null>(null);
  const pollInFlightGenRef = useRef<number | null>(null);
  const startedAtRef = useRef<number>(Date.now());
  const pollGenRef = useRef(0);
  const launchGenRef = useRef(0);
  const openRef = useRef(open);
  openRef.current = open;

  const commitSlots = useCallback((nextSlots: ConsultSlotState[]) => {
    slotsRef.current = nextSlots;
    setSlots(nextSlots);
  }, []);

  const stopPolling = useCallback(() => {
    pollGenRef.current += 1;
    if (pollTimerRef.current !== null) {
      window.clearInterval(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  const pollOnce = useCallback(
    async (gen: number) => {
      if (pollGenRef.current !== gen || pollInFlightGenRef.current === gen) return;
      const active = slotsRef.current
        .map((slot, idx) => ({ idx, sid: slot.sessionId, after: slot.lastSeq, status: slot.status }))
        .filter((x) => x.status === "running" && Boolean(x.sid));

      if (active.length === 0) {
        if (pollTimerRef.current !== null) {
          window.clearInterval(pollTimerRef.current);
          pollTimerRef.current = null;
        }
        return;
      }

      pollInFlightGenRef.current = gen;
      try {
        const updates = await Promise.all(
          active.map(async ({ idx, sid, after }) => {
            try {
              const hist = await rpc.call("session/history", {
                session_id: sid!,
                after,
              });
              return {
                idx,
                parsed: parseHistoryEvents(hist.events, after),
                fetchError: null as string | null,
              };
            } catch (err) {
              return {
                idx,
                parsed: null,
                fetchError: err instanceof Error ? err.message : String(err),
              };
            }
          }),
        );

        if (pollGenRef.current !== gen) return;

        const updateMap = new Map(updates.map((u) => [u.idx, u]));
        const nextSlots = slotsRef.current.map((slot, idx) => {
          const u = updateMap.get(idx);
          if (!u) return slot;
          if (u.fetchError || !u.parsed) {
            const failures = slot.pollFailures + 1;
            if (failures < MAX_CONSECUTIVE_POLL_FAILURES) {
              return {
                ...slot,
                pollFailures: failures,
                error: `拉取进度失败，正在重试 (${failures}/${MAX_CONSECUTIVE_POLL_FAILURES}): ${u.fetchError || "网络异常"}`,
              };
            }
            return {
              ...slot,
              pollFailures: failures,
              status: "error" as const,
              error: `连续 ${failures} 次拉取结果失败: ${u.fetchError || "未知错误"}`,
              durationMs: slot.durationMs ?? Date.now() - startedAtRef.current,
            };
          }
          const p = u.parsed;
          const nextStatus = p.status ?? slot.status;
          const nextText =
            p.finishedText ??
            (p.chunks.length > 0
              ? slot.text
                ? `${slot.text}\n\n${p.chunks.join("\n\n")}`
                : p.chunks.join("\n\n")
              : slot.text);
          const nextError = p.error ?? (nextStatus === "running" ? null : slot.error);
          return {
            ...slot,
            pollFailures: 0,
            status: nextStatus,
            text: nextText,
            error: nextError,
            lastSeq: p.maxSeq,
            durationMs:
              nextStatus === "running"
                ? slot.durationMs
                : (slot.durationMs ?? Date.now() - startedAtRef.current),
          };
        });

        commitSlots(nextSlots);

        const anyRunning = nextSlots.some((s) => s.status === "running" && Boolean(s.sessionId));
        if (!anyRunning && pollTimerRef.current !== null) {
          window.clearInterval(pollTimerRef.current);
          pollTimerRef.current = null;
        }
      } finally {
        if (pollInFlightGenRef.current === gen) {
          pollInFlightGenRef.current = null;
        }
      }
    },
    [commitSlots],
  );

  const startPolling = useCallback(
    (gen: number) => {
      if (pollTimerRef.current !== null) {
        window.clearInterval(pollTimerRef.current);
        pollTimerRef.current = null;
      }
      void pollOnce(gen);
      pollTimerRef.current = window.setInterval(() => {
        void pollOnce(gen);
      }, 800);
    },
    [pollOnce],
  );

  useEffect(() => {
    if (!open) {
      stopPolling();
      return;
    }
    if (initialMode) {
      setMode(initialMode);
    }
    if (initialPrompt !== undefined) {
      setFocusPrompt(initialPrompt);
    }
    if (slotsRef.current.some((s) => s.status === "running" && Boolean(s.sessionId))) {
      startPolling(pollGenRef.current);
    }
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
  }, [open, initialMode, initialPrompt, onClose, stopPolling, startPolling]);

  useEffect(() => {
    return () => {
      launchGenRef.current += 1;
      stopPolling();
    };
  }, [stopPolling]);

  const { data: modelsData, isLoading: modelsLoading } = useQuery({
    queryKey: ["models", workspace],
    queryFn: () => rpc.call("models/list", { workspace }),
    enabled: open && Boolean(workspace),
    staleTime: 60_000,
  });

  const { data: profilesData, isLoading: profilesLoading } = useQuery({
    queryKey: ["profiles", workspace],
    queryFn: () => rpc.call("agents/profiles", { workspace: workspace || undefined }),
    enabled: open,
    staleTime: 60_000,
  });

  const targets = useMemo<TargetOption[]>(() => {
    const out: TargetOption[] = [];
    const seen = new Set<string>();
    const rawModels = (modelsData as { models?: CatalogModel[] } | undefined)?.models ?? [];
    for (const m of rawModels) {
      const key = m.key || m.id || "";
      if (!key || m.usable === false) continue;
      const id = `native:${key}`;
      if (seen.has(id)) continue;
      seen.add(id);
      out.push({
        id,
        kind: "native",
        value: key,
        label: `原生 · ${key}${m.provider ? ` (${m.provider})` : ""}`,
      });
    }
    for (const p of profilesData?.profiles ?? []) {
      const id = `acp:${p.id}`;
      if (seen.has(id)) continue;
      seen.add(id);
      out.push({
        id,
        kind: "acp",
        value: p.id,
        label: `ACP · ${p.name ? `${p.name} (${p.id})` : p.id}`,
      });
    }
    return out;
  }, [modelsData, profilesData]);

  useEffect(() => {
    if (targets.length === 0) return;
    setTargetAId((cur) => (cur && targets.some((t) => t.id === cur) ? cur : targets[0].id));
    setTargetBId((cur) => {
      if (cur && targets.some((t) => t.id === cur) && cur !== targetAId) return cur;
      const alt = targets.find((t) => t.id !== (targetAId || targets[0].id));
      return alt ? alt.id : targets[0].id;
    });
  }, [targets, targetAId]);

  const buildConsultPrompt = (
    handoffContext: string | null,
    question: string,
    consultMode: ConsultMode,
  ): string => {
    const header =
      consultMode === "advisor"
        ? "你现在担任独立技术顾问（Second Opinion）。请基于以下上下文给出客观审查：指出潜在盲点、风险、更好的替代方案以及可执行的下一步建议。"
        : "你现在是专家会诊成员之一，请独立进行根因分析（Root-Cause Analysis）与方案评审。请给出核心判断、隐含假设检查、权衡对比以及分步行动计划。";

    const parts = [header];
    if (question) {
      parts.push(`## 用户关注重点\n${question}`);
    }
    if (handoffContext) {
      parts.push(`## 当前会话交接上下文\n${handoffContext}`);
    } else if (workspace) {
      parts.push(`## 工作区\n${workspace}`);
    }
    return parts.join("\n\n");
  };

  const launchConsult = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!workspace) {
      pushToast("warn", "当前没有可用工作区");
      return;
    }
    const targetA = targets.find((t) => t.id === targetAId) ?? null;
    const targetB = targets.find((t) => t.id === targetBId) ?? null;
    if (!targetA) {
      pushToast("warn", "请先选择顾问目标");
      return;
    }
    if (mode === "committee" && (!targetB || targetB.id === targetA.id)) {
      if (targets.length >= 2) {
        pushToast("warn", "专家会诊请选择 2 个不同的模型或 Agent");
        return;
      }
      if (!targetB) {
        pushToast("warn", "请选择第 2 位会诊专家");
        return;
      }
    }

    stopPolling();
    launchGenRef.current += 1;
    const myLaunchGen = launchGenRef.current;
    const startedAt = Date.now();
    startedAtRef.current = startedAt;
    setLaunching(true);

    const chosen: Array<{ roleLabel: string; target: TargetOption }> =
      mode === "advisor"
        ? [{ roleLabel: "顾问", target: targetA }]
        : [
            { roleLabel: "专家 A", target: targetA },
            { roleLabel: "专家 B", target: targetB! },
          ];

    commitSlots(
      chosen.map((c) => ({
        roleLabel: c.roleLabel,
        target: c.target,
        sessionId: null,
        status: "running",
        text: "",
        error: null,
        durationMs: null,
        lastSeq: 0,
        pollFailures: 0,
      })),
    );

    try {
      let handoffContext: string | null = null;
      if (sessionId) {
        try {
          const handoff = await rpc.call("session/handoff", {
            session_id: sessionId,
            format: "prompt",
            note: focusPrompt.trim() || undefined,
          });
          handoffContext = handoff.prompt;
        } catch {
          handoffContext = null;
        }
      }
      if (launchGenRef.current !== myLaunchGen) return;

      const fullPrompt = buildConsultPrompt(handoffContext, focusPrompt.trim(), mode);

      const createdSessions = await Promise.all(
        chosen.map(async ({ roleLabel, target }, idx) => {
          try {
            const created = await rpc.call(
              "session/create",
              target.kind === "acp"
                ? {
                    workspace,
                    backend: "acp",
                    profile: target.value,
                  }
                : {
                    workspace,
                    model: target.value,
                  },
            );
            const targetWs = created.workspace || workspace;
            useAppStore.getState().setSessionWorkspace(created.session_id, targetWs);
            await rpc.call("turn/start", {
              workspace: targetWs,
              session_id: created.session_id,
              model: target.kind === "native" ? target.value : undefined,
              turn: { message: fullPrompt },
              client_msg_id: newClientMsgId(),
            });
            return { idx, roleLabel, sessionId: created.session_id, error: null as string | null };
          } catch (err) {
            return {
              idx,
              roleLabel,
              sessionId: null,
              error: err instanceof Error ? err.message : String(err),
            };
          }
        }),
      );

      if (launchGenRef.current !== myLaunchGen) return;

      const updatedSlots = slotsRef.current.map((slot, idx) => {
        const res = createdSessions[idx];
        if (!res) return slot;
        if (res.error) {
          return {
            ...slot,
            status: "error" as const,
            error: res.error,
            durationMs: Date.now() - startedAt,
          };
        }
        return {
          ...slot,
          sessionId: res.sessionId,
          status: "running" as const,
          lastSeq: 0,
        };
      });
      commitSlots(updatedSlots);

      void queryClient.invalidateQueries({ queryKey: ["sessions"] });

      if (!updatedSlots.some((s) => s.status === "running" && Boolean(s.sessionId))) {
        return;
      }

      if (openRef.current) {
        startPolling(pollGenRef.current);
      }
    } finally {
      if (launchGenRef.current === myLaunchGen) {
        setLaunching(false);
      }
    }
  };

  const handleInsertCombined = () => {
    const blocks = slots
      .filter((s) => s.text.trim())
      .map((s) => {
        const title = s.target ? `${s.roleLabel} (${s.target.value})` : s.roleLabel;
        return `### ${title} 建议\n\n${s.text.trim()}`;
      });
    if (blocks.length === 0) {
      pushToast("warn", "暂无可插入的结论内容");
      return;
    }
    onInsertToDraft(blocks.join("\n\n---\n\n"));
    pushToast("ok", "已将结论插入当前草稿");
  };

  if (!open || typeof document === "undefined") {
    return null;
  }

  const catalogLoading = modelsLoading || profilesLoading;
  const anyBusy = launching || slots.some((s) => s.status === "running");
  const hasAnyResultText = slots.some((s) => s.text.trim().length > 0);

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="顾问与专家会诊 (Advisor / Committee)"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-5"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex h-[90dvh] w-full max-w-6xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-2.5"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <Sparkles size={16} style={{ color: "var(--signal)" }} />
            <span className="text-sm font-semibold">顾问与专家会诊</span>
            <div
              className="ml-2 inline-flex rounded-md border p-0.5 text-xs"
              style={{ borderColor: "var(--border-default)", background: "var(--bg-canvas)" }}
            >
              <button
                type="button"
                onClick={() => setMode("advisor")}
                className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium"
                style={
                  mode === "advisor"
                    ? { background: "var(--accent-soft)", color: "var(--accent)" }
                    : { color: "var(--text-secondary)" }
                }
              >
                <Sparkles size={12} />
                <span>顾问模式 (Advisor)</span>
              </button>
              <button
                type="button"
                onClick={() => setMode("committee")}
                className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium"
                style={
                  mode === "committee"
                    ? { background: "var(--signal-soft)", color: "var(--signal)" }
                    : { color: "var(--text-secondary)" }
                }
              >
                <Users size={12} />
                <span>专家会诊 (Committee)</span>
              </button>
            </div>
          </div>

          <div className="flex items-center gap-2">
            {hasAnyResultText && (
              <button
                type="button"
                onClick={handleInsertCombined}
                className="inline-flex items-center gap-1 rounded-md border px-2.5 py-1 text-xs font-medium hover:bg-[var(--bg-hover)]"
                style={{
                  borderColor: "var(--accent-border)",
                  background: "var(--accent-soft)",
                  color: "var(--accent)",
                }}
              >
                <FilePlus2 size={12} />
                <span>把结论插回当前草稿</span>
              </button>
            )}
            <button
              type="button"
              onClick={onClose}
              className="rounded border p-1 hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)" }}
              title="关闭 (Esc)"
              aria-label="关闭顾问会诊弹窗"
            >
              <X size={14} />
            </button>
          </div>
        </div>

        {/* Configuration Form */}
        <form
          onSubmit={(e) => void launchConsult(e)}
          className="shrink-0 space-y-2.5 border-b p-3 text-xs"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className={`grid grid-cols-1 gap-2 ${mode === "committee" ? "sm:grid-cols-2" : ""}`}>
            <label className="flex items-center gap-2">
              <span className="mono shrink-0 font-semibold" style={{ color: "var(--accent)" }}>
                {mode === "advisor" ? "顾问目标" : "专家 A"}
              </span>
              <select
                value={targetAId}
                onChange={(e) => setTargetAId(e.target.value)}
                disabled={catalogLoading || targets.length === 0}
                className="mono min-w-0 flex-1 rounded-md border px-2 py-1.5 text-xs"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-input)",
                  color: "var(--text-primary)",
                }}
              >
                {targets.length === 0 ? (
                  <option value="">{catalogLoading ? "加载模型与 Agent 中..." : "暂无可用目标"}</option>
                ) : (
                  targets.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.label}
                    </option>
                  ))
                )}
              </select>
            </label>

            {mode === "committee" && (
              <label className="flex items-center gap-2">
                <span className="mono shrink-0 font-semibold" style={{ color: "var(--signal)" }}>
                  专家 B
                </span>
                <select
                  value={targetBId}
                  onChange={(e) => setTargetBId(e.target.value)}
                  disabled={catalogLoading || targets.length === 0}
                  className="mono min-w-0 flex-1 rounded-md border px-2 py-1.5 text-xs"
                  style={{
                    borderColor: "var(--border-default)",
                    background: "var(--bg-input)",
                    color: "var(--text-primary)",
                  }}
                >
                  {targets.length === 0 ? (
                    <option value="">{catalogLoading ? "加载模型与 Agent 中..." : "暂无可用目标"}</option>
                  ) : (
                    targets.map((t) => (
                      <option key={t.id} value={t.id} disabled={targets.length > 1 && t.id === targetAId}>
                        {t.label}
                      </option>
                    ))
                  )}
                </select>
              </label>
            )}
          </div>

          <div className="flex flex-col gap-2 sm:flex-row sm:items-end">
            <textarea
              rows={2}
              value={focusPrompt}
              onChange={(e) => setFocusPrompt(e.target.value)}
              placeholder={
                sessionId
                  ? "输入想重点咨询的问题或评审角度（将自动附带当前会话 Handoff 上下文）…"
                  : "输入想咨询的技术问题或根因排查目标…"
              }
              className="min-w-0 flex-1 rounded-md border px-2.5 py-1.5 text-xs"
              style={{
                borderColor: "var(--border-default)",
                background: "var(--bg-input)",
                color: "var(--text-primary)",
              }}
            />
            <button
              type="submit"
              disabled={!workspace || targets.length === 0 || launching}
              className="inline-flex h-9 shrink-0 items-center justify-center gap-1.5 rounded-md px-4 font-medium disabled:opacity-45"
              style={{ background: "var(--signal)", color: "var(--text-inverse)" }}
            >
              {anyBusy ? <Loader2 size={13} className="animate-spin" /> : <Play size={13} />}
              <span>{mode === "advisor" ? "请顾问评审" : "发起双专家会诊"}</span>
            </button>
          </div>
        </form>

        {/* Live Output Area */}
        <div
          className={`grid min-h-0 flex-1 grid-cols-1 divide-y ${
            slots.length > 1 ? "md:grid-cols-2 md:divide-x md:divide-y-0" : ""
          }`}
          style={{ borderColor: "var(--border-subtle)" }}
        >
          {slots.map((slot, index) => (
            <section key={`${slot.roleLabel}-${index}`} className="flex min-h-0 flex-col overflow-hidden">
              <div
                className="flex shrink-0 items-center justify-between gap-2 border-b px-3 py-2 text-xs"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
              >
                <div className="flex min-w-0 items-center gap-1.5">
                  <span
                    className="mono rounded px-1.5 py-0.5 text-[10px] font-semibold"
                    style={{
                      background: "var(--bg-elevated)",
                      color: index === 0 ? "var(--accent)" : "var(--signal)",
                    }}
                  >
                    {slot.roleLabel}
                  </span>
                  <span className="mono truncate font-medium">
                    {slot.target?.label || "待发起"}
                  </span>
                  {slot.status === "running" && (
                    <Loader2 size={12} className="shrink-0 animate-spin" style={{ color: "var(--accent)" }} />
                  )}
                  {slot.status === "done" && (
                    <CheckCircle2 size={12} className="shrink-0" style={{ color: "var(--ok)" }} />
                  )}
                  {slot.status === "error" && (
                    <AlertCircle size={12} className="shrink-0" style={{ color: "var(--danger)" }} />
                  )}
                  {slot.durationMs !== null && (
                    <span className="mono tabular text-[10px]" style={{ color: "var(--text-muted)" }}>
                      {(slot.durationMs / 1000).toFixed(1)}s
                    </span>
                  )}
                </div>

                <div className="flex shrink-0 items-center gap-1.5">
                  {slot.text.trim() && (
                    <button
                      type="button"
                      onClick={() => {
                        onInsertToDraft(slot.text.trim());
                        pushToast("ok", `已将 ${slot.roleLabel} 结论插入草稿`);
                      }}
                      className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                    >
                      <FilePlus2 size={11} />
                      <span>插回草稿</span>
                    </button>
                  )}
                  {slot.sessionId && (
                    <button
                      type="button"
                      onClick={() => {
                        onOpenSessionTab(slot.sessionId!);
                        onClose();
                      }}
                      className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--accent-border)",
                        background: "var(--accent-soft)",
                        color: "var(--accent)",
                      }}
                    >
                      <ExternalLink size={11} />
                      <span>在新标签打开此会话</span>
                    </button>
                  )}
                </div>
              </div>

              <div className="min-h-0 flex-1 overflow-y-auto p-3.5 text-xs">
                {slot.error && (
                  <div
                    className="mb-3 rounded-md border px-2.5 py-2 text-[11px]"
                    style={{
                      borderColor: "var(--danger)",
                      background: "var(--danger-soft)",
                      color: "var(--danger)",
                    }}
                  >
                    {slot.error}
                  </div>
                )}
                {slot.text ? (
                  <RichMarkdown
                    content={slot.text}
                    workspace={workspace}
                    streaming={slot.status === "running"}
                  />
                ) : slot.status === "running" ? (
                  <div className="flex items-center gap-2 py-8 text-[11px]" style={{ color: "var(--text-muted)" }}>
                    <Loader2 size={13} className="animate-spin" />
                    <span>正在独立分析上下文并生成意见…</span>
                  </div>
                ) : (
                  <div className="py-12 text-center text-[11px]" style={{ color: "var(--text-muted)" }}>
                    选择模型或外部 ACP Agent，点击上方按钮即可基于当前会话上下文获得独立第二意见。
                  </div>
                )}
              </div>
            </section>
          ))}
        </div>
      </div>
    </div>,
    document.body,
  );
};

export default AdvisorCommitteeModal;
