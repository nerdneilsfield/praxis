import React, { useEffect, useRef, useState } from "react";
import { Loader2, Minimize2 } from "lucide-react";
import { rpc } from "../../rpc/connection";
import { newClientMsgId } from "../../rpc/client";
import { useAppStore } from "../../stores/app";

export interface ContextRingProps {
  sessionId: string;
  workspace?: string;
  activeShow?: Record<string, unknown> | null;
  activeUsage?: Record<string, unknown> | null;
  busy: boolean;
  isAcp: boolean;
  onRefreshSession: () => void;
}

function formatTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  if (n >= 1_000_000) {
    const m = n / 1_000_000;
    return `${Number.isInteger(m) ? m : m.toFixed(2)}M`;
  }
  if (n >= 1_000) {
    const k = n / 1_000;
    return `${Number.isInteger(k) || k >= 100 ? Math.round(k) : k.toFixed(1)}K`;
  }
  return String(Math.round(n));
}

function formatCost(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) return "$0.00";
  if (usd < 0.01) return `$${usd.toFixed(4)}`;
  if (usd < 1) return `$${usd.toFixed(3)}`;
  return `$${usd.toFixed(2)}`;
}

function extractTurnCount(
  usage: Record<string, unknown> | null | undefined,
  show: Record<string, unknown> | null | undefined,
): number | null {
  if (typeof usage?.turns === "number" && Number.isFinite(usage.turns)) {
    return usage.turns;
  }
  if (Array.isArray(usage?.requests)) {
    const turnIds = new Set<string>();
    for (const req of usage.requests) {
      if (req && typeof req === "object") {
        const t = (req as Record<string, unknown>).turn;
        if (typeof t === "string" && t) turnIds.add(t);
      }
    }
    if (turnIds.size > 0) return turnIds.size;
  }
  if (typeof show?.turns === "number" && Number.isFinite(show.turns)) {
    return show.turns;
  }
  if (typeof show?.turn_count === "number" && Number.isFinite(show.turn_count)) {
    return show.turn_count;
  }
  return null;
}

export const ContextRing: React.FC<ContextRingProps> = ({
  sessionId,
  workspace,
  activeShow,
  activeUsage,
  busy,
  isAcp,
  onRefreshSession,
}) => {
  const pushToast = useAppStore((s) => s.pushToast);
  const [open, setOpen] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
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

  const ctxRaw = activeUsage?.context ?? activeShow?.context;
  const ctx =
    ctxRaw && typeof ctxRaw === "object" ? (ctxRaw as Record<string, unknown>) : {};

  const hasMeasured =
    typeof ctx.measured_input_tokens === "number" && Number.isFinite(ctx.measured_input_tokens);
  const used = Number(ctx.estimated_tokens ?? ctx.measured_input_tokens ?? 0);
  const limit = Number(
    ctx.effective_context_window ?? ctx.context_window ?? activeShow?.context_window ?? 0,
  );
  const ratio = limit > 0 ? Math.min(1, Math.max(0, used / limit)) : 0;
  const pct = limit > 0 ? Math.min(100, Math.round(ratio * 100)) : 0;

  const ringColor =
    pct > 85 ? "var(--danger)" : pct >= 70 ? "var(--warn)" : "var(--accent)";

  const rawCost =
    activeUsage?.total_cost_usd ?? activeUsage?.cost_usd;
  const costUsd = typeof rawCost === "number" && Number.isFinite(rawCost) ? rawCost : null;
  const turnCount = extractTurnCount(activeUsage, activeShow);
  const requestCount = Array.isArray(activeUsage?.requests)
    ? activeUsage.requests.length
    : null;
  const compactions =
    typeof activeUsage?.compactions === "number" && activeUsage.compactions > 0
      ? activeUsage.compactions
      : null;

  const effectiveWorkspace =
    workspace ||
    (typeof activeShow?.workspace === "string" ? activeShow.workspace : "");

  const radius = 7;
  const circumference = 2 * Math.PI * radius;
  const dashOffset = circumference * (1 - ratio);

  const compactUnsupported = isAcp && Array.isArray(activeShow?.acp_commands) &&
    !activeShow.acp_commands.some((command) => command.name === "compact" || command.name === "/compact");
  const canCompact = Boolean(sessionId && effectiveWorkspace && !busy && !compactUnsupported && !compacting);

  const handleCompact = async () => {
    if (!canCompact) return;
    setCompacting(true);
    try {
      await rpc.call("turn/start", {
        workspace: effectiveWorkspace,
        session_id: sessionId,
        turn: { compact: {} },
        client_msg_id: newClientMsgId(),
      });
      pushToast("ok", "已发起上下文压缩");
      onRefreshSession();
      setOpen(false);
    } catch (err) {
      pushToast("error", `压缩失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setCompacting(false);
    }
  };

  return (
    <div ref={containerRef} className="relative inline-flex items-center">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="inline-flex min-h-8 items-center gap-1.5 rounded-full border px-2.5 text-[11px] hover:bg-[var(--bg-hover)] sm:h-6 sm:min-h-0 sm:px-2"
        style={{
          borderColor: open ? "var(--accent-border)" : "var(--border-subtle)",
          background: open ? "var(--accent-soft)" : "var(--bg-elevated)",
          color: pct >= 70 ? ringColor : "var(--text-secondary)",
        }}
        title={
          limit > 0
            ? `上下文占用 ${formatTokens(used)} / ${formatTokens(limit)} (${pct}%) · 点击查看详情`
            : "上下文占用详情"
        }
        aria-expanded={open}
        aria-label="上下文用量"
      >
        <svg
          width="18"
          height="18"
          viewBox="0 0 18 18"
          className="shrink-0"
          aria-hidden="true"
        >
          <circle
            cx="9"
            cy="9"
            r={radius}
            fill="none"
            stroke="var(--border-default)"
            strokeWidth="2"
          />
          {limit > 0 && (
            <circle
              cx="9"
              cy="9"
              r={radius}
              fill="none"
              stroke={ringColor}
              strokeWidth="2"
              strokeDasharray={circumference}
              strokeDashoffset={dashOffset}
              strokeLinecap="round"
              transform="rotate(-90 9 9)"
              style={{
                transition:
                  "stroke-dashoffset var(--dur-short) var(--ease-out), stroke var(--dur-micro) var(--ease-out)",
              }}
            />
          )}
        </svg>
        <span className="mono tabular font-medium">
          {limit > 0 ? `${pct}%` : "--"}
        </span>
      </button>

      {open && (
        <div
          className="praxis-animate-in fixed inset-x-3 bottom-20 z-40 mb-2 max-h-[45dvh] w-auto overflow-y-auto overscroll-contain rounded-xl border p-3 text-xs sm:absolute sm:inset-x-auto sm:bottom-full sm:left-0 sm:w-64"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-default)",
            boxShadow: "var(--shadow-popover)",
          }}
        >
          <div className="mb-2 flex items-center justify-between gap-2">
            <span className="font-medium" style={{ color: "var(--text-primary)" }}>
              上下文窗口
            </span>
            <span
              className="rounded-full px-1.5 py-0.5 text-[10px] font-medium"
              style={{
                background: hasMeasured ? "var(--accent-soft)" : "var(--bg-elevated)",
                color: hasMeasured ? "var(--accent)" : "var(--text-muted)",
              }}
            >
              {hasMeasured && used === ctx.measured_input_tokens ? "实测" : "估算"}
            </span>
          </div>

          <div className="mb-1.5 flex items-baseline justify-between gap-2">
            <span className="mono tabular font-medium" style={{ color: "var(--text-primary)" }}>
              {limit > 0 ? `${formatTokens(used)} / ${formatTokens(limit)}` : `${formatTokens(used)}`}
            </span>
            <span className="mono tabular font-semibold" style={{ color: ringColor }}>
              {limit > 0 ? `${pct}%` : "--"}
            </span>
          </div>

          <div
            className="mb-3 h-1.5 w-full overflow-hidden rounded-full"
            style={{ background: "var(--bg-elevated)" }}
          >
            <div
              className="h-full rounded-full"
              style={{
                width: `${pct}%`,
                background: ringColor,
                transition: "width var(--dur-short) var(--ease-out)",
              }}
            />
          </div>

          {hasMeasured && (
            <div className="mb-2" style={{ color: "var(--text-secondary)" }}>
              上次实测输入 {Number(ctx.measured_input_tokens).toLocaleString()}
            </div>
          )}
          {(costUsd !== null || turnCount !== null || compactions !== null) && (
            <div
              className="mb-3 space-y-1 border-t pt-2 text-[11px]"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              {costUsd !== null && (
                <div className="flex items-center justify-between">
                  <span style={{ color: "var(--text-muted)" }}>累计估费（含子代理）</span>
                  <span className="mono tabular" style={{ color: "var(--text-primary)" }}>
                    {formatCost(costUsd)}
                  </span>
                </div>
              )}
              {turnCount !== null && (
                <div className="flex items-center justify-between">
                  <span style={{ color: "var(--text-muted)" }}>对话回合</span>
                  <span className="mono tabular" style={{ color: "var(--text-primary)" }}>
                    {turnCount}
                    {requestCount !== null && requestCount !== turnCount
                      ? ` (${requestCount} 次请求)`
                      : ""}
                  </span>
                </div>
              )}
              {compactions !== null && (
                <div className="flex items-center justify-between">
                  <span style={{ color: "var(--text-muted)" }}>已压缩次数</span>
                  <span className="mono tabular" style={{ color: "var(--text-primary)" }}>
                    {compactions}
                  </span>
                </div>
              )}
            </div>
          )}

          <button
            type="button"
            disabled={!canCompact}
            onClick={() => void handleCompact()}
            className="inline-flex w-full items-center justify-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:cursor-not-allowed disabled:opacity-45"
            style={{
              borderColor: "var(--border-default)",
              background: "var(--bg-elevated)",
              color: "var(--text-primary)",
            }}
            title={
              compactUnsupported
                ? "当前 Agent 未提供 /compact"
                : busy
                  ? "请等待当前回合结束再压缩"
                  : "整理历史上下文以释放窗口空间 (/compact)"
            }
          >
            {compacting ? (
              <Loader2 size={12} className="animate-spin" />
            ) : (
              <Minimize2 size={12} style={{ color: "var(--accent)" }} />
            )}
            <span>{compacting ? "正在压缩..." : "压缩上下文"}</span>
          </button>
        </div>
      )}
    </div>
  );
};
