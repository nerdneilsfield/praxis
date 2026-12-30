import { PresetPicker, useToolShelf, type ShelfItem } from "./ToolShelf";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertCircle,
  ArrowRight,
  CheckCircle2,
  Columns2,
  Loader2,
  Play,
  X,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import { newClientMsgId, type ActiveSubscription } from "../rpc/client";
import { useAppStore } from "../stores/app";
import { RichMarkdown } from "./RichMarkdown";

export interface ArenaCompareModalProps {
  open: boolean;
  workspace: string;
  onClose: () => void;
}

interface CatalogModel {
  id?: string;
  key?: string;
  provider?: string;
  usable?: boolean;
}

interface ArenaSlotState {
  sessionId: string | null;
  turnId: string | null;
  turnStarted: boolean;
  model: string;
  status: "idle" | "running" | "done" | "error" | "cancelled";
  committedText: string;
  streamText: string;
  finalText: string | null;
  error: string | null;
  durationMs: number | null;
}

function createInitialSlot(model = ""): ArenaSlotState {
  return {
    sessionId: null,
    turnId: null,
    turnStarted: false,
    model,
    status: "idle",
    committedText: "",
    streamText: "",
    finalText: null,
    error: null,
    durationMs: null,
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

function combineSlotText(slot: ArenaSlotState): string {
  if (slot.finalText !== null && slot.finalText.trim()) {
    return slot.finalText;
  }
  if (slot.committedText && slot.streamText) {
    return slot.committedText.endsWith("\n")
      ? `${slot.committedText}${slot.streamText}`
      : `${slot.committedText}\n\n${slot.streamText}`;
  }
  return slot.committedText || slot.streamText;
}

type ArenaPreset = ShelfItem & { modelA: string; modelB: string; prompt?: string };

export const ArenaCompareModal: React.FC<ArenaCompareModalProps> = ({
  open,
  workspace,
  onClose,
}) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);
  const selectSession = useAppStore((s) => s.selectSession);
  const setViewMode = useAppStore((s) => s.setViewMode);

  const shelf = useToolShelf<ArenaPreset>("arena",workspace);
  const [modelA, setModelA] = useState(shelf.recent[0]?.modelA ?? "");
  const [modelB, setModelB] = useState(shelf.recent[0]?.modelB ?? "");
  const [prompt, setPrompt] = useState("");
  const pair: ArenaPreset = {modelA, modelB, name:`${modelA} × ${modelB}`, id:JSON.stringify([modelA,modelB])};
  const preset = prompt.trim() ? {...pair, prompt, id: JSON.stringify([modelA,modelB,prompt]), name:`${prompt.trim().slice(0,28)} · ${pair.name}`} : pair;
  const [starting, setStarting] = useState(false);

  const [slotA, setSlotA] = useState<ArenaSlotState>(() => createInitialSlot());
  const [slotB, setSlotB] = useState<ArenaSlotState>(() => createInitialSlot());

  const subsRef = useRef<ActiveSubscription[]>([]);
  const runGenRef = useRef(0);
  const adoptedSessionIdRef = useRef<string | null>(null);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const slotsRef = useRef({ A: slotA, B: slotB });
  slotsRef.current = { A: slotA, B: slotB };

  const cleanupSubs = useCallback(() => {
    runGenRef.current += 1;
    const prev = subsRef.current;
    subsRef.current = [];
    for (const sub of prev) {
      void sub.unsubscribe().catch(() => {});
    }
  }, []);

  const cancelUnadoptedRunningSlots = useCallback(() => {
    const cur = slotsRef.current;
    const adoptedId = adoptedSessionIdRef.current;
    for (const slot of [cur.A, cur.B]) {
      if (slot.status === "running" && slot.sessionId && slot.sessionId !== adoptedId) {
        void rpc
          .call("turn/cancel", {
            session_id: slot.sessionId,
            ...(slot.turnId ? { turn_id: slot.turnId } : {}),
          })
          .catch(() => {});
      }
    }
  }, []);

  useEffect(() => {
    if (!open) {
      cleanupSubs();
      setStarting(false);
      cancelUnadoptedRunningSlots();
      setSlotA((prev) => (prev.status === "running" ? { ...prev, status: "cancelled" } : prev));
      setSlotB((prev) => (prev.status === "running" ? { ...prev, status: "cancelled" } : prev));
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        const dialogs = document.querySelectorAll('[role="dialog"][aria-modal="true"]');
        if (dialogs.length > 0 && dialogRef.current && dialogs[dialogs.length - 1] !== dialogRef.current) {
          return;
        }
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose, cleanupSubs, cancelUnadoptedRunningSlots]);

  useEffect(() => {
    return () => {
      cleanupSubs();
      cancelUnadoptedRunningSlots();
    };
  }, [cleanupSubs, cancelUnadoptedRunningSlots]);

  const { data: modelsData, isLoading: modelsLoading } = useQuery({
    queryKey: ["models", workspace],
    queryFn: () => rpc.call("models/list", { workspace }),
    enabled: open && Boolean(workspace),
    staleTime: 60_000,
  });

  const models = useMemo(() => {
    const raw = (modelsData as { models?: CatalogModel[] } | undefined)?.models ?? [];
    const list: Array<{ key: string; provider?: string }> = [];
    const seen = new Set<string>();
    for (const m of raw) {
      const key = m.key || m.id || "";
      if (!key || seen.has(key) || m.usable === false) continue;
      seen.add(key);
      list.push({ key, provider: m.provider });
    }
    return list;
  }, [modelsData]);

  useEffect(() => {
    if (models.length === 0) return;
    setModelA((cur) => (cur && models.some((m) => m.key === cur) ? cur : models[0].key));
    setModelB((cur) =>
      cur && models.some((m) => m.key === cur)
        ? cur
        : (models[1]?.key ?? models[0].key),
    );
  }, [models]);

  const runSide = useCallback(
    async (
      side: "A" | "B",
      model: string,
      promptText: string,
      gen: number,
    ) => {
      const setSlot = side === "A" ? setSlotA : setSlotB;
      const startedAt = Date.now();
      setSlot({
        ...createInitialSlot(model),
        status: "running",
      });

      try {
        const created = await rpc.call("session/create", {
          workspace,
          model,
        });
        if (runGenRef.current !== gen) return;
        const sessionId = created.session_id;
        useAppStore
          .getState()
          .setSessionWorkspace(sessionId, created.workspace || workspace);
        setSlot((prev) => ({
          ...prev,
          sessionId,
          model: created.model || model,
        }));

        const sub = await rpc.subscribe(
          "session/subscribe",
          { session_id: sessionId, after: 0 },
          (notif) => {
            if (runGenRef.current !== gen) return;
            if (notif.type === "delta") {
              setSlot((prev) => ({
                ...prev,
                streamText: prev.streamText + notif.delta,
              }));
            } else if (notif.type === "event") {
              const p =
                notif.payload && typeof notif.payload === "object"
                  ? (notif.payload as Record<string, unknown>)
                  : {};
              if (notif.kind === "model_output") {
                const text = extractModelOutputText(notif.payload);
                setSlot((prev) => ({
                  ...prev,
                  committedText: text
                    ? prev.committedText
                      ? `${prev.committedText}\n\n${text}`
                      : text
                    : prev.committedText,
                  streamText: "",
                }));
              } else if (notif.kind === "turn_finished") {
                const text = typeof p.text === "string" && p.text.trim() ? p.text : null;
                setSlot((prev) => ({
                  ...prev,
                  turnStarted: true,
                  status: "done",
                  finalText: text ?? prev.finalText,
                  durationMs: Date.now() - startedAt,
                }));
              } else if (notif.kind === "turn_failed") {
                const msg = String(p.message ?? p.error ?? p.reason ?? "执行失败");
                setSlot((prev) => ({
                  ...prev,
                  status: "error",
                  error: msg,
                  durationMs: Date.now() - startedAt,
                }));
              } else if (notif.kind === "turn_cancelled") {
                setSlot((prev) => ({
                  ...prev,
                  status: "cancelled",
                  durationMs: Date.now() - startedAt,
                }));
              }
            } else if (notif.type === "state") {
              if (notif.caught_up && !notif.busy) {
                setSlot((prev) =>
                  prev.status === "running" && (prev.committedText || prev.streamText)
                    ? { ...prev, status: "done", durationMs: Date.now() - startedAt }
                    : prev,
                );
              }
            }
          },
        );

        if (runGenRef.current !== gen) {
          void sub.unsubscribe().catch(() => {});
          if (adoptedSessionIdRef.current !== sessionId) {
            return;
          }
        } else {
          subsRef.current.push(sub);
        }

        const started = await rpc.call("turn/start", {
          workspace,
          session_id: sessionId,
          model,
          turn: { message: promptText },
          client_msg_id: newClientMsgId(),
        });
        if (runGenRef.current !== gen) {
          const adoptedId = adoptedSessionIdRef.current;
          const targetSessionId = started.session_id || sessionId;
          if (adoptedId !== sessionId && adoptedId !== targetSessionId) {
            void rpc
              .call("turn/cancel", {
                session_id: targetSessionId,
                turn_id: started.turn_id,
              })
              .catch(() => {});
          }
          return;
        }
        setSlot((prev) => ({
          ...prev,
          turnId: started.turn_id,
          turnStarted: true,
        }));
      } catch (err) {
        if (runGenRef.current !== gen) return;
        setSlot((prev) => ({
          ...prev,
          status: "error",
          error: err instanceof Error ? err.message : String(err),
          durationMs: Date.now() - startedAt,
        }));
      }
    },
    [workspace],
  );

  const isRunning = slotA.status === "running" || slotB.status === "running" || starting;

  const handleCompare = async (e: React.FormEvent) => {
    e.preventDefault();
    if (isRunning) return;
    const promptText = prompt.trim();
    if (!workspace) {
      pushToast("warn", "没有可用工作区");
      return;
    }
    if (!modelA || !modelB) {
      pushToast("warn", "请先选择两个对比模型");
      return;
    }
    if (!promptText) {
      pushToast("warn", "请输入对比提示词");
      return;
    }
    adoptedSessionIdRef.current = null;
    cleanupSubs();
    const gen = runGenRef.current;
    setStarting(true);
    try {
      await Promise.all([
        runSide("A", modelA, promptText, gen),
        runSide("B", modelB, promptText, gen),
      ]);
      shelf.remember(pair);
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
    } finally {
      if (runGenRef.current === gen) {
        setStarting(false);
      }
    }
  };

  const adoptBranch = (slot: ArenaSlotState) => {
    if (!slot.sessionId || (slot.status === "running" && !slot.turnStarted)) return;
    adoptedSessionIdRef.current = slot.sessionId;
    cleanupSubs();
    const targetWs = useAppStore.getState().sessionWorkspaces[slot.sessionId] || workspace;
    selectSession(slot.sessionId, { workspace: targetWs });
    setViewMode("chat");
    void queryClient.invalidateQueries({ queryKey: ["sessions"] });
    onClose();
    pushToast("ok", `已采纳 ${slot.model || "该模型"} 分支继续对话`);
  };

  if (!open || typeof document === "undefined") {
    return null;
  }

  return createPortal(
    <div
      ref={dialogRef}
      role="dialog"
      aria-modal="true"
      aria-label="双模型并排对比 (Arena)"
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
          className="flex shrink-0 items-center justify-between border-b px-4 py-2.5"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <Columns2 size={16} style={{ color: "var(--signal)" }} />
            <span className="text-sm font-semibold">双模型并排对比 · Arena</span>
            {workspace && (
              <span
                className="mono hidden rounded px-1.5 py-0.5 text-[10px] sm:inline"
                style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
              >
                {workspace.replace(/\/+$/, "").split("/").pop() || workspace}
              </span>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border p-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="关闭 (Esc)"
            aria-label="关闭 Arena 对比"
          >
            <X size={14} />
          </button>
        </div>

        {/* Controls */}
        <form
          onSubmit={(e) => void handleCompare(e)}
          className="shrink-0 space-y-2.5 border-b p-3 text-xs"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <fieldset disabled={isRunning} className="min-w-0">
            <PresetPicker shelf={shelf} label="对比预设" item={modelA && modelB ? preset : null} onPick={p=>{
              if (![p.modelA,p.modelB].every(id=>models.some(m=>m.key===id))) {pushToast("warn","预设中的模型不在当前目录");return;}
              setModelA(p.modelA);setModelB(p.modelB);if(p.prompt != null) setPrompt(p.prompt);
            }}/>
            {!!prompt.trim() && <p className="mt-1 text-[var(--text-muted)]">点星标会同时保存当前提示词和模型组合。</p>}
          </fieldset>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <label className="flex items-center gap-2">
              <span className="mono shrink-0 font-semibold" style={{ color: "var(--accent)" }}>
                模型 A
              </span>
              <select
                value={modelA}
                onChange={(e) => setModelA(e.target.value)}
                disabled={modelsLoading || models.length === 0}
                className="mono min-w-0 flex-1 rounded-md border px-2 py-1.5 text-xs"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-input)",
                  color: "var(--text-primary)",
                }}
              >
                {models.length === 0 ? (
                  <option value="">{modelsLoading ? "加载模型中..." : "暂无可用模型"}</option>
                ) : (
                  models.map((m) => (
                    <option key={m.key} value={m.key}>
                      {m.key}
                      {m.provider ? ` (${m.provider})` : ""}
                    </option>
                  ))
                )}
              </select>
            </label>

            <label className="flex items-center gap-2">
              <span className="mono shrink-0 font-semibold" style={{ color: "var(--signal)" }}>
                模型 B
              </span>
              <select
                value={modelB}
                onChange={(e) => setModelB(e.target.value)}
                disabled={modelsLoading || models.length === 0}
                className="mono min-w-0 flex-1 rounded-md border px-2 py-1.5 text-xs"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-input)",
                  color: "var(--text-primary)",
                }}
              >
                {models.length === 0 ? (
                  <option value="">{modelsLoading ? "加载模型中..." : "暂无可用模型"}</option>
                ) : (
                  models.map((m) => (
                    <option key={m.key} value={m.key}>
                      {m.key}
                      {m.provider ? ` (${m.provider})` : ""}
                    </option>
                  ))
                )}
              </select>
            </label>
          </div>

          <div className="flex flex-col gap-2 sm:flex-row sm:items-end">
            <textarea
              rows={2}
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              onKeyDown={(e) => {
                if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                  e.preventDefault();
                  void handleCompare(e);
                }
              }}
              placeholder="输入同一个提示词，同时让模型 A 与模型 B 在当前工作区各自生成方案对比… (Cmd/Ctrl+Enter 发起)"
              className="min-w-0 flex-1 rounded-md border px-2.5 py-1.5 text-xs"
              style={{
                borderColor: "var(--border-default)",
                background: "var(--bg-input)",
                color: "var(--text-primary)",
              }}
            />
            <button
              type="submit"
              disabled={!workspace || !modelA || !modelB || !prompt.trim() || isRunning}
              className="inline-flex h-9 shrink-0 items-center justify-center gap-1.5 rounded-md px-4 font-medium disabled:opacity-45"
              style={{ background: "var(--signal)", color: "var(--text-inverse)" }}
            >
              {isRunning ? <Loader2 size={13} className="animate-spin" /> : <Play size={13} />}
              <span>并排对比</span>
            </button>
          </div>
        </form>

        {/* Split Comparison Columns */}
        <div className="grid min-h-0 flex-1 grid-cols-1 divide-y md:grid-cols-2 md:divide-x md:divide-y-0" style={{ borderColor: "var(--border-subtle)" }}>
          {(
            [
              { label: "A", slot: slotA, color: "var(--accent)" },
              { label: "B", slot: slotB, color: "var(--signal)" },
            ] as const
          ).map(({ label, slot, color }) => {
            const text = combineSlotText(slot);
            return (
              <section key={label} className="flex min-h-0 flex-col overflow-hidden">
                <div
                  className="flex shrink-0 items-center justify-between gap-2 border-b px-3 py-2 text-xs"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span
                      className="mono rounded px-1.5 py-0.5 text-[10px] font-semibold"
                      style={{ background: "var(--bg-elevated)", color }}
                    >
                      {label}
                    </span>
                    <span className="mono truncate font-medium">
                      {slot.model || (label === "A" ? modelA : modelB) || "未选择模型"}
                    </span>
                    {slot.status === "running" && (
                      <Loader2 size={12} className="shrink-0 animate-spin" style={{ color }} />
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

                  {slot.sessionId && (
                    <button
                      type="button"
                      disabled={slot.status === "running" && !slot.turnStarted}
                      onClick={() => adoptBranch(slot)}
                      className="inline-flex shrink-0 items-center gap-1 rounded-md border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:cursor-not-allowed disabled:opacity-50"
                      style={{
                        borderColor: "var(--accent-border)",
                        background: "var(--accent-soft)",
                        color: "var(--accent)",
                      }}
                    >
                      <span>
                        {slot.status === "running" && !slot.turnStarted
                          ? "启动中..."
                          : "采纳此分支继续"}
                      </span>
                      <ArrowRight size={11} />
                    </button>
                  )}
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
                  {text ? (
                    <RichMarkdown
                      content={text}
                      workspace={workspace}
                      streaming={slot.status === "running"}
                    />
                  ) : slot.status === "running" ? (
                    <div className="flex items-center gap-2 py-8 text-[11px]" style={{ color: "var(--text-muted)" }}>
                      <Loader2 size={13} className="animate-spin" />
                      <span>正在生成回答…</span>
                    </div>
                  ) : (
                    <div className="py-12 text-center text-[11px]" style={{ color: "var(--text-muted)" }}>
                      选择模型并点击「并排对比」后，回复将实时流式呈现于此。
                    </div>
                  )}
                </div>
              </section>
            );
          })}
        </div>
      </div>
    </div>,
    document.body,
  );
};
