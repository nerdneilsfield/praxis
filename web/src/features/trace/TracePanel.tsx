import React, { useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Coins,
  Cpu,
  Layers,
  Loader2,
  Terminal,
} from "lucide-react";
import type { SessionEvent } from "../../rpc/types.generated";

export interface TracePanelProps {
  sessionId: string;
  events: SessionEvent[];
  usage?: Record<string, unknown> | null;
  onJumpToSeq?: (seq: number) => void;
}

interface CallSpan {
  callId: string;
  tool: string;
  label: string;
  startSeq: number;
  endSeq: number;
  startMs: number | null;
  endMs: number | null;
  durationMs: number | null;
  status: "ok" | "error" | "running";
}

interface TurnTrace {
  turnId: string;
  index: number;
  label: string;
  startSeq: number;
  endSeq: number;
  startMs: number | null;
  endMs: number | null;
  durationMs: number | null;
  status: "ok" | "error" | "cancelled" | "running";
  calls: CallSpan[];
  inputTokens: number;
  cachedInputTokens: number;
  outputTokens: number;
  costUsd: number;
}

function parseAtMs(at: string | undefined): number | null {
  if (!at) return null;
  const ms = Date.parse(at);
  return Number.isFinite(ms) ? ms : null;
}

function formatDurationMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return "--";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(2)} s`;
  const mins = Math.floor(ms / 60_000);
  const secs = ((ms % 60_000) / 1000).toFixed(0);
  return `${mins}m ${secs}s`;
}

function formatTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(Math.round(n));
}

function formatCostUsd(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) return "$0.00";
  if (usd < 0.01) return `$${usd.toFixed(4)}`;
  if (usd < 1) return `$${usd.toFixed(3)}`;
  return `$${usd.toFixed(2)}`;
}

function summarizeCallLabel(p: Record<string, unknown>, tool: string): string {
  const raw =
    (typeof p.command === "string" && p.command) ||
    (typeof p.code === "string" && p.code) ||
    (typeof p.path === "string" && p.path) ||
    (typeof p.title === "string" && p.title) ||
    "";
  const single = raw.trim().replace(/\s+/g, " ");
  if (!single) return tool;
  return single.length > 64 ? `${single.slice(0, 64)}…` : single;
}

export const TracePanel: React.FC<TracePanelProps> = ({
  sessionId,
  events,
  usage,
  onJumpToSeq,
}) => {
  const [collapsedTurns, setCollapsedTurns] = useState<Record<string, boolean>>({});
  const eventsRef = useRef(events);
  eventsRef.current = events;
  const eventCount = events.length;
  const firstEventSeq = eventCount > 0 ? events[0].seq : 0;
  const lastEventSeq = eventCount > 0 ? events[eventCount - 1].seq : 0;

  const parsedEvents = useMemo(() => {
    const turnMap = new Map<string, Omit<TurnTrace, "inputTokens" | "cachedInputTokens" | "outputTokens" | "costUsd">>();
    const turnOrder: string[] = [];
    const openCallsById = new Map<string, { turnKey: string; index: number }>();

    const ensureTurn = (key: string, ev: SessionEvent) => {
      const existing = turnMap.get(key);
      if (existing) return existing;
      const created = {
        turnId: key,
        index: turnOrder.length + 1,
        label: `Turn #${turnOrder.length + 1}`,
        startSeq: ev.seq,
        endSeq: ev.seq,
        startMs: parseAtMs(ev.at),
        endMs: parseAtMs(ev.at),
        durationMs: null as number | null,
        status: "running" as TurnTrace["status"],
        calls: [] as CallSpan[],
      };
      turnMap.set(key, created);
      turnOrder.push(key);
      return created;
    };

    let fallbackTurnKey = "";
    for (const ev of eventsRef.current) {
      const p =
        ev.payload && typeof ev.payload === "object"
          ? (ev.payload as Record<string, unknown>)
          : {};
      const key = ev.turn_id || fallbackTurnKey || `seq:${ev.seq}`;
      if (ev.turn_id) fallbackTurnKey = ev.turn_id;

      const evMs = parseAtMs(ev.at);

      if (ev.kind === "user_message" || ev.kind === "turn_started") {
        const t = ensureTurn(key, ev);
        t.startSeq = Math.min(t.startSeq, ev.seq);
        t.endSeq = Math.max(t.endSeq, ev.seq);
        if (evMs !== null) {
          t.startMs = t.startMs === null ? evMs : Math.min(t.startMs, evMs);
          t.endMs = t.endMs === null ? evMs : Math.max(t.endMs, evMs);
        }
        if (ev.kind === "user_message") {
          const rawText = String(p.content ?? p.text ?? "").trim().replace(/\s+/g, " ");
          if (rawText) {
            t.label = rawText.length > 48 ? `${rawText.slice(0, 48)}…` : rawText;
          }
        }
        continue;
      }

      if (
        ev.kind === "turn_finished" ||
        ev.kind === "turn_failed" ||
        ev.kind === "turn_cancelled"
      ) {
        const t = ensureTurn(key, ev);
        t.endSeq = Math.max(t.endSeq, ev.seq);
        if (evMs !== null) {
          t.endMs = t.endMs === null ? evMs : Math.max(t.endMs, evMs);
        }
        t.status =
          ev.kind === "turn_finished"
            ? "ok"
            : ev.kind === "turn_failed"
              ? "error"
              : "cancelled";
        continue;
      }

      if (ev.kind === "execution_started" || ev.kind === "call_started") {
        const t = ensureTurn(key, ev);
        t.endSeq = Math.max(t.endSeq, ev.seq);
        if (evMs !== null) {
          t.endMs = t.endMs === null ? evMs : Math.max(t.endMs, evMs);
        }
        const callId = String(p.execution_id ?? p.call_id ?? ev.seq);
        const tool = String(p.tool ?? p.language ?? p.name ?? "exec");
        const span: CallSpan = {
          callId,
          tool,
          label: summarizeCallLabel(p, tool),
          startSeq: ev.seq,
          endSeq: ev.seq,
          startMs: evMs,
          endMs: evMs,
          durationMs: null,
          status: "running",
        };
        openCallsById.set(callId, { turnKey: key, index: t.calls.length });
        t.calls.push(span);
        continue;
      }

      if (ev.kind === "execution_finished" || ev.kind === "call_finished") {
        const t = ensureTurn(key, ev);
        t.endSeq = Math.max(t.endSeq, ev.seq);
        if (evMs !== null) {
          t.endMs = t.endMs === null ? evMs : Math.max(t.endMs, evMs);
        }
        const callId = String(p.execution_id ?? p.call_id ?? ev.seq);
        const tool = String(p.tool ?? p.language ?? p.name ?? "exec");
        const exitCode = typeof p.exit_code === "number" ? p.exit_code : null;
        const ok =
          p.ok === false ||
          p.timed_out === true ||
          Boolean(p.error) ||
          (exitCode !== null && exitCode !== 0)
            ? false
            : true;
        const explicitDuration =
          typeof p.duration_ms === "number" && Number.isFinite(p.duration_ms)
            ? p.duration_ms
            : null;

        const existing = openCallsById.get(callId);
        if (existing && turnMap.get(existing.turnKey)?.calls[existing.index]) {
          const targetTurn = turnMap.get(existing.turnKey)!;
          const prev = targetTurn.calls[existing.index];
          const computedMs =
            explicitDuration ??
            (prev.startMs !== null && evMs !== null ? Math.max(0, evMs - prev.startMs) : null);
          targetTurn.calls[existing.index] = {
            ...prev,
            endSeq: ev.seq,
            endMs: evMs ?? (prev.startMs !== null && computedMs !== null ? prev.startMs + computedMs : null),
            durationMs: computedMs,
            status: ok ? "ok" : "error",
            tool: prev.tool || tool,
            label: prev.label !== prev.tool ? prev.label : summarizeCallLabel(p, tool),
          };
        } else {
          const span: CallSpan = {
            callId,
            tool,
            label: summarizeCallLabel(p, tool),
            startSeq: ev.seq,
            endSeq: ev.seq,
            startMs:
              evMs !== null && explicitDuration !== null ? evMs - explicitDuration : evMs,
            endMs: evMs,
            durationMs: explicitDuration,
            status: ok ? "ok" : "error",
          };
          t.calls.push(span);
        }
        continue;
      }

      if (turnMap.has(key)) {
        const t = turnMap.get(key)!;
        t.endSeq = Math.max(t.endSeq, ev.seq);
        if (evMs !== null) {
          t.endMs = t.endMs === null ? evMs : Math.max(t.endMs, evMs);
        }
      }
    }

    let callCounter = 0;
    const orderedTurns = turnOrder.map((k) => {
      const t = turnMap.get(k)!;
      callCounter += t.calls.length;
      const callDurationSum = t.calls.reduce((acc, c) => acc + (c.durationMs ?? 0), 0);
      const wallDuration =
        t.startMs !== null && t.endMs !== null ? Math.max(0, t.endMs - t.startMs) : null;
      t.durationMs =
        wallDuration !== null && wallDuration > 0
          ? wallDuration
          : callDurationSum > 0
            ? callDurationSum
            : wallDuration;
      // If turn still marked running but has no running calls and isn't the very last turn, infer ok
      if (t.status === "running" && t.index < turnOrder.length && !t.calls.some((c) => c.status === "running")) {
        t.status = "ok";
      }
      return t;
    });

    return { orderedTurns, callCounter };
  }, [sessionId, eventCount, firstEventSeq, lastEventSeq]);

  const { turns, totalCalls, totalTokens, cacheHitRate, hasCacheTelemetry, totalCostUsd } =
    useMemo(() => {
      // Index per-turn usage from usage.requests
      const turnUsageMap = new Map<
        string,
        { input: number; cached: number; output: number; cost: number }
      >();
      let reqInputSum = 0;
      let reqCachedSum = 0;
      let reqOutputSum = 0;
      let reqCostSum = 0;

      if (usage && Array.isArray(usage.requests)) {
        for (const r of usage.requests) {
          if (!r || typeof r !== "object") continue;
          const req = r as Record<string, unknown>;
          const tid = typeof req.turn === "string" ? req.turn : "";
          const inp = typeof req.input_tokens === "number" ? req.input_tokens : 0;
          const cached =
            typeof req.cached_input_tokens === "number" ? req.cached_input_tokens : 0;
          const out = typeof req.output_tokens === "number" ? req.output_tokens : 0;
          const cost = typeof req.cost_usd === "number" ? req.cost_usd : 0;
          reqInputSum += inp;
          reqCachedSum += cached;
          reqOutputSum += out;
          reqCostSum += cost;
          if (tid) {
            const cur = turnUsageMap.get(tid) ?? { input: 0, cached: 0, output: 0, cost: 0 };
            cur.input += inp;
            cur.cached += cached;
            cur.output += out;
            cur.cost += cost;
            turnUsageMap.set(tid, cur);
          }
        }
      }

      const hydratedTurns: TurnTrace[] = parsedEvents.orderedTurns.map((t) => {
        const tUsage = turnUsageMap.get(t.turnId);
        return {
          ...t,
          inputTokens: tUsage?.input ?? 0,
          cachedInputTokens: tUsage?.cached ?? 0,
          outputTokens: tUsage?.output ?? 0,
          costUsd: tUsage?.cost ?? 0,
        };
      });

      const uInput =
        typeof usage?.input_tokens === "number" ? usage.input_tokens : reqInputSum;
      const uCached =
        typeof usage?.cached_input_tokens === "number"
          ? usage.cached_input_tokens
          : reqCachedSum;
      const uOutput =
        typeof usage?.output_tokens === "number" ? usage.output_tokens : reqOutputSum;
      const uCost =
        typeof usage?.total_cost_usd === "number"
          ? usage.total_cost_usd
          : typeof usage?.cost_usd === "number"
            ? usage.cost_usd
            : reqCostSum;

      const hitRate = uInput > 0 ? Math.min(100, Math.round((uCached / uInput) * 100)) : 0;

      return {
        turns: hydratedTurns,
        totalCalls:
          typeof usage?.tool_calls === "number" && usage.tool_calls > parsedEvents.callCounter
            ? usage.tool_calls
            : parsedEvents.callCounter,
        totalTokens: uInput + uOutput,
        cacheHitRate: hitRate,
        hasCacheTelemetry: uInput > 0,
        totalCostUsd: uCost,
      };
    }, [parsedEvents, usage]);

  const toggleTurn = (turnId: string) => {
    setCollapsedTurns((prev) => ({ ...prev, [turnId]: !prev[turnId] }));
  };

  const cacheColor =
    cacheHitRate >= 60 ? "var(--ok)" : cacheHitRate >= 30 ? "var(--accent)" : "var(--warn)";

  return (
    <div className="flex h-full flex-col gap-3 overflow-y-auto p-3 text-xs" data-session-id={sessionId}>
      {/* Summary KPI strip */}
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
        <div
          className="rounded-lg border p-2"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
        >
          <div className="flex items-center gap-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
            <Layers size={11} />
            <span>总回合</span>
          </div>
          <div className="mono tabular mt-0.5 text-sm font-semibold" style={{ color: "var(--text-primary)" }}>
            {turns.length}
          </div>
        </div>

        <div
          className="rounded-lg border p-2"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
        >
          <div className="flex items-center gap-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
            <Terminal size={11} />
            <span>工具调用</span>
          </div>
          <div className="mono tabular mt-0.5 text-sm font-semibold" style={{ color: "var(--text-primary)" }}>
            {totalCalls}
          </div>
        </div>

        <div
          className="rounded-lg border p-2"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
        >
          <div className="flex items-center gap-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
            <Cpu size={11} />
            <span>总 Token</span>
          </div>
          <div className="mono tabular mt-0.5 text-sm font-semibold" style={{ color: "var(--text-primary)" }}>
            {formatTokens(totalTokens)}
          </div>
        </div>

        <div
          className="rounded-lg border p-2 col-span-2 sm:col-span-2"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
        >
          <div className="flex items-center justify-between text-[10px]" style={{ color: "var(--text-muted)" }}>
            <span className="inline-flex items-center gap-1">
              <Activity size={11} />
              <span>Prompt Cache 命中率</span>
            </span>
            <span className="mono tabular font-semibold" style={{ color: hasCacheTelemetry ? cacheColor : "var(--text-muted)" }}>
              {hasCacheTelemetry ? `${cacheHitRate}%` : "--"}
            </span>
          </div>
          <div
            className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full"
            style={{ background: "var(--bg-elevated)" }}
          >
            <div
              className="h-full rounded-full transition-all"
              style={{
                width: `${hasCacheTelemetry ? cacheHitRate : 0}%`,
                background: cacheColor,
              }}
            />
          </div>
        </div>

        <div
          className="rounded-lg border p-2"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
        >
          <div className="flex items-center gap-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
            <Coins size={11} />
            <span>预估费用</span>
          </div>
          <div className="mono tabular mt-0.5 text-sm font-semibold" style={{ color: "var(--text-primary)" }}>
            {formatCostUsd(totalCostUsd)}
          </div>
        </div>
      </div>

      {/* Per-turn Execution Waterfall */}
      {turns.length === 0 ? (
        <div
          className="rounded-lg border border-dashed py-8 text-center text-[11px]"
          style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
        >
          当前会话暂无执行轨迹事件
        </div>
      ) : (
        <div className="space-y-2">
          {turns.map((turn) => {
            const isCollapsed = Boolean(collapsedTurns[turn.turnId]);
            const hasWallWindow =
              turn.startMs !== null &&
              turn.endMs !== null &&
              turn.endMs > turn.startMs;
            const turnSpanMs = hasWallWindow
              ? turn.endMs! - turn.startMs!
              : Math.max(
                  1,
                  turn.calls.reduce((acc, c) => acc + (c.durationMs ?? 50), 0),
                );
            let fallbackCursorMs = 0;

            return (
              <div
                key={turn.turnId}
                className="overflow-hidden rounded-lg border"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
              >
                <div
                  className="flex items-center justify-between gap-2 px-2.5 py-2 hover:bg-[var(--bg-hover)]"
                >
                  <button
                    type="button"
                    onClick={() => toggleTurn(turn.turnId)}
                    className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                  >
                    {isCollapsed ? (
                      <ChevronRight size={13} className="shrink-0" style={{ color: "var(--text-muted)" }} />
                    ) : (
                      <ChevronDown size={13} className="shrink-0" style={{ color: "var(--text-muted)" }} />
                    )}
                    {turn.status === "running" ? (
                      <Loader2 size={12} className="shrink-0 animate-spin" style={{ color: "var(--accent)" }} />
                    ) : turn.status === "error" ? (
                      <AlertCircle size={12} className="shrink-0" style={{ color: "var(--danger)" }} />
                    ) : (
                      <CheckCircle2
                        size={12}
                        className="shrink-0"
                        style={{ color: turn.status === "cancelled" ? "var(--warn)" : "var(--ok)" }}
                      />
                    )}
                    <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
                      {turn.label}
                    </span>
                  </button>

                  <div className="flex shrink-0 items-center gap-1.5">
                    {turn.calls.length > 0 && (
                      <span
                        className="mono tabular rounded px-1.5 py-0.5 text-[10px]"
                        style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                      >
                        {turn.calls.length} 次调用
                      </span>
                    )}
                    {turn.durationMs !== null && (
                      <span
                        className="mono tabular inline-flex items-center gap-0.5 text-[10px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        <Clock size={10} />
                        {formatDurationMs(turn.durationMs)}
                      </span>
                    )}
                    {onJumpToSeq && (
                      <button
                        type="button"
                        onClick={() => onJumpToSeq(turn.startSeq)}
                        className="mono rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                        style={{
                          borderColor: "var(--border-default)",
                          color: "var(--accent)",
                        }}
                        title={`跳转到事件 #${turn.startSeq}`}
                      >
                        #{turn.startSeq}
                      </button>
                    )}
                  </div>
                </div>

                {!isCollapsed && (
                  <div
                    className="border-t px-2.5 py-2"
                    style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                  >
                    {(turn.inputTokens > 0 || turn.outputTokens > 0 || turn.costUsd > 0) && (
                      <div
                        className="mb-2 flex flex-wrap items-center gap-2 text-[10px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        <span className="mono tabular">
                          输入 {formatTokens(turn.inputTokens)}
                          {turn.cachedInputTokens > 0
                            ? ` (缓存 ${Math.round((turn.cachedInputTokens / Math.max(1, turn.inputTokens)) * 100)}%)`
                            : ""}
                        </span>
                        <span className="mono tabular">输出 {formatTokens(turn.outputTokens)}</span>
                        {turn.costUsd > 0 && (
                          <span className="mono tabular">{formatCostUsd(turn.costUsd)}</span>
                        )}
                      </div>
                    )}

                    {turn.calls.length === 0 ? (
                      <div className="py-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
                        纯模型推理回合（无工具调用）
                      </div>
                    ) : (
                      <div className="space-y-1.5">
                        {turn.calls.map((call, idx) => {
                          let leftPct = 0;
                          let widthPct = 100;
                          if (
                            hasWallWindow &&
                            call.startMs !== null &&
                            call.startMs >= turn.startMs!
                          ) {
                            leftPct = Math.min(
                              98,
                              Math.max(0, ((call.startMs - turn.startMs!) / turnSpanMs) * 100),
                            );
                            const endMs =
                              call.endMs ??
                              (call.durationMs !== null
                                ? call.startMs + call.durationMs
                                : turn.endMs!);
                            widthPct = Math.max(
                              2,
                              Math.min(100 - leftPct, ((endMs - call.startMs) / turnSpanMs) * 100),
                            );
                          } else {
                            const dur = call.durationMs ?? 50;
                            leftPct = Math.min(98, (fallbackCursorMs / turnSpanMs) * 100);
                            widthPct = Math.max(2, Math.min(100 - leftPct, (dur / turnSpanMs) * 100));
                            fallbackCursorMs += dur;
                          }

                          const barColor =
                            call.status === "error"
                              ? "var(--danger)"
                              : call.status === "running"
                                ? "var(--accent)"
                                : "var(--ok)";

                          return (
                            <button
                              key={`${call.callId}-${idx}`}
                              type="button"
                              onClick={() => onJumpToSeq?.(call.startSeq)}
                              className="group block w-full rounded p-1 text-left transition-colors hover:bg-[var(--bg-hover)]"
                              title={`点击跳转到 #${call.startSeq}`}
                            >
                              <div className="mb-1 flex items-center justify-between gap-2 text-[11px]">
                                <div className="flex min-w-0 items-center gap-1.5">
                                  <span
                                    className="mono shrink-0 rounded px-1 py-0.5 text-[10px]"
                                    style={{
                                      background: "var(--bg-elevated)",
                                      color: barColor,
                                    }}
                                  >
                                    {call.tool}
                                  </span>
                                  <span
                                    className="mono truncate"
                                    style={{ color: "var(--text-secondary)" }}
                                  >
                                    {call.label}
                                  </span>
                                </div>
                                <span
                                  className="mono tabular shrink-0 text-[10px]"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  {call.status === "running"
                                    ? "运行中"
                                    : formatDurationMs(call.durationMs)}
                                </span>
                              </div>
                              <div
                                className="relative h-2 w-full overflow-hidden rounded-full"
                                style={{ background: "var(--bg-elevated)" }}
                              >
                                <div
                                  className="absolute top-0 bottom-0 rounded-full"
                                  style={{
                                    left: `${leftPct}%`,
                                    width: `${widthPct}%`,
                                    background: barColor,
                                    opacity: call.status === "running" ? 0.85 : 0.9,
                                  }}
                                />
                              </div>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
