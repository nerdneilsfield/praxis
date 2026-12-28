import React, { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useShallow } from "zustand/react/shallow";
import {
  ArrowUpRight,
  ChevronDown,
  ChevronRight,
  GitBranch,
  Users,
  Loader2,
  Send,
  ShieldAlert,
  Square,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import { newClientMsgId } from "../rpc/client";
import { activityText } from "../utils/activity";
import type { SessionSummary } from "../rpc/types.generated";
import { useAppStore, type PendingDecisionItem } from "../stores/app";

export interface SubagentTrackProps {
  parentSessionId: string;
  sessions: SessionSummary[];
  decisions: Record<string, PendingDecisionItem>;
  onOpenAsTab: (sessionId: string) => void;
  onJumpToDecision?: (sessionId: string) => void;
  collapsed?: boolean;
  onCollapsedChange?: (collapsed: boolean) => void;
  hideWhenCollapsed?: boolean;
}

export interface SubagentTrackPillProps {
  parentSessionId: string;
  sessions: SessionSummary[];
  decisions: Record<string, PendingDecisionItem>;
  expanded: boolean;
  onToggle: () => void;
}

interface TrackNode {
  session: SessionSummary;
  depth: number;
}

function collectDescendantNodes(
  parentSessionId: string,
  sessions: SessionSummary[],
): TrackNode[] {
  const byParent = new Map<string, SessionSummary[]>();
  for (const s of sessions) {
    if (!s.parent || s.archived_at) continue;
    const list = byParent.get(s.parent);
    if (list) {
      list.push(s);
    } else {
      byParent.set(s.parent, [s]);
    }
  }

  const out: TrackNode[] = [];
  const visited = new Set<string>([parentSessionId]);

  const walk = (pid: string, depth: number) => {
    const children = byParent.get(pid);
    if (!children) return;
    for (const child of children) {
      if (visited.has(child.session_id)) continue;
      visited.add(child.session_id);
      out.push({ session: child, depth });
      walk(child.session_id, depth + 1);
    }
  };

  walk(parentSessionId, 0);
  return out;
}

function useSubagentNodesAndCounts(
  parentSessionId: string,
  sessions: SessionSummary[],
  decisions: Record<string, PendingDecisionItem>,
) {
  const nodes = useMemo(
    () => collectDescendantNodes(parentSessionId, sessions),
    [parentSessionId, sessions],
  );
  const childIds = useMemo(() => nodes.map((n) => n.session.session_id), [nodes]);
  const liveMetaEncoded = useAppStore(
    useShallow((s) => {
      const out: Record<string, string> = {};
      for (const sid of childIds) {
        const ls = s.sessions[sid];
        if (ls) {
          out[sid] = `${ls.busy ? 1 : 0}|${ls.model ?? ""}`;
        }
      }
      return out;
    }),
  );

  const decisionBySession = useMemo(() => {
    const map = new Map<string, PendingDecisionItem>();
    for (const item of Object.values(decisions)) {
      if (!map.has(item.session_id)) {
        map.set(item.session_id, item);
      }
    }
    return map;
  }, [decisions]);

  const counts = useMemo(() => {
    let running = 0;
    let waitingDecision = 0;
    for (const { session } of nodes) {
      const encoded = liveMetaEncoded[session.session_id];
      const liveBusy = encoded ? encoded.startsWith("1|") : false;
      const isBusy = session.state === "running" || liveBusy;
      const hasDecision = decisionBySession.has(session.session_id) || session.waiting;
      if (isBusy) running += 1;
      if (hasDecision) waitingDecision += 1;
    }
    return {
      total: nodes.length,
      running,
      waitingDecision,
    };
  }, [nodes, liveMetaEncoded, decisionBySession]);

  return { nodes, liveMetaEncoded, decisionBySession, counts };
}

export const SubagentTrackPill: React.FC<SubagentTrackPillProps> = ({
  parentSessionId,
  sessions,
  decisions,
  expanded,
  onToggle,
}) => {
  const { nodes, counts } = useSubagentNodesAndCounts(parentSessionId, sessions, decisions);
  if (nodes.length === 0) return null;

  const hasWarn = counts.waitingDecision > 0;
  const hasRunning = counts.running > 0;

  return (
    <button
      type="button"
      onClick={onToggle}
      className="agent-status inline-flex shrink-0 items-center gap-1 rounded px-1.5 text-xs hover:bg-[var(--bg-hover)]"
      aria-label={`子代理 ${counts.total}，${counts.running} 个运行中，${counts.waitingDecision} 个待批复`}
      style={{
        background: expanded ? "var(--accent-soft)" : undefined,
        color: expanded
          ? "var(--accent)"
          : hasWarn
            ? "var(--warn)"
            : "var(--text-secondary)",
      }}
      title={expanded ? "收起子代理轨道" : "展开子代理轨道"}
      aria-expanded={expanded}
    >
      <Users
        size={14}
        className="shrink-0"
        style={{ color: hasWarn ? "var(--warn)" : "var(--accent)" }}
      />
      <span className="hidden sm:inline lg:hidden xl:inline">子代理</span>
      <span className="mono tabular">{counts.total}</span>
      {hasRunning && (
        <span
          className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full"
          style={{ background: "var(--accent)" }}
          title={`${counts.running} 个运行中`}
        />
      )}
      {hasWarn && (
        <span className="tabular text-[10px]" style={{ color: "var(--warn)" }}>
          · <span className="hidden xl:inline">待批复 </span>{counts.waitingDecision}
        </span>
      )}
      <ChevronDown
        size={10}
        className={`shrink-0 opacity-70 transition-transform ${expanded ? "rotate-180" : ""}`}
      />
    </button>
  );
};

export const SubagentTrack: React.FC<SubagentTrackProps> = ({
  parentSessionId,
  sessions,
  decisions,
  onOpenAsTab,
  onJumpToDecision,
  collapsed: collapsedProp,
  onCollapsedChange,
  hideWhenCollapsed = false,
}) => {
  const { nodes, liveMetaEncoded, decisionBySession, counts } = useSubagentNodesAndCounts(
    parentSessionId,
    sessions,
    decisions,
  );
  const [internalCollapsed, setInternalCollapsed] = useState(false);
  const collapsed = collapsedProp ?? internalCollapsed;

  if (nodes.length === 0) {
    return null;
  }
  if (hideWhenCollapsed && collapsed) {
    return null;
  }

  const toggleCollapsed = () => {
    const next = !collapsed;
    if (onCollapsedChange) {
      onCollapsedChange(next);
    } else {
      setInternalCollapsed(next);
    }
  };

  return (
    <SubagentTrackInner
      nodes={nodes}
      liveMetaEncoded={liveMetaEncoded}
      decisionBySession={decisionBySession}
      counts={counts}
      collapsed={collapsed}
      onToggleCollapsed={toggleCollapsed}
      onOpenAsTab={onOpenAsTab}
      onJumpToDecision={onJumpToDecision}
    />
  );
};

const SubagentTrackInner: React.FC<{
  nodes: TrackNode[];
  liveMetaEncoded: Record<string, string>;
  decisionBySession: Map<string, PendingDecisionItem>;
  counts: { total: number; running: number; waitingDecision: number };
  collapsed: boolean;
  onToggleCollapsed: () => void;
  onOpenAsTab: (sessionId: string) => void;
  onJumpToDecision?: (sessionId: string) => void;
}> = ({
  nodes,
  liveMetaEncoded,
  decisionBySession,
  counts,
  collapsed,
  onToggleCollapsed,
  onOpenAsTab,
  onJumpToDecision,
}) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);

  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [sendingId, setSendingId] = useState<string | null>(null);
  const [cancellingId, setCancellingId] = useState<string | null>(null);

  const handleSend = async (session: SessionSummary, isBusy: boolean) => {
    const sid = session.session_id;
    const sentDraft = drafts[sid] ?? "";
    const text = sentDraft.trim();
    if (!text) return;

    const queueOnly = session.backend === "acp" && !session.acp_steer;
    setSendingId(sid);
    try {
      if (isBusy) {
        if (queueOnly) {
          await rpc.call("inbox/queue", {
            session_id: sid,
            workspace: session.workspace,
            text,
            client_msg_id: newClientMsgId(),
          });
        } else {
          await rpc.call("inbox/steer", {
            session_id: sid,
            text,
            turn_id: session.turn_id ?? undefined,
            client_msg_id: newClientMsgId(),
          });
        }
      } else {
        await rpc.call("turn/start", {
          workspace: session.workspace,
          session_id: sid,
          turn: { message: text },
          client_msg_id: newClientMsgId(),
        });
      }
      setDrafts((prev) => ((prev[sid] ?? "") === sentDraft ? { ...prev, [sid]: "" } : prev));
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast(
        "ok",
        isBusy ? (queueOnly ? "已加入子代理发送队列" : "已向子代理插话") : "已向子代理发送指令",
      );
    } catch (err) {
      pushToast("error", `发送失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setSendingId(null);
    }
  };

  const handleCancel = async (session: SessionSummary) => {
    const sid = session.session_id;
    setCancellingId(sid);
    try {
      await rpc.call("turn/cancel", {
        session_id: sid,
        turn_id: session.turn_id ?? undefined,
      });
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast("info", "已请求停止子代理");
    } catch (err) {
      pushToast("error", `取消失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setCancellingId(null);
    }
  };

  return (
    <section
      aria-label="子代理轨道"
      className="mx-3 mt-2 overflow-hidden rounded-lg border text-xs sm:mx-4"
      style={{
        borderColor: counts.waitingDecision > 0 ? "var(--warn)" : "var(--border-subtle)",
        background: "var(--bg-surface)",
      }}
    >
      {/* Header */}
      <div
        className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5"
        style={{
          borderBottom: collapsed ? "none" : "1px solid var(--border-subtle)",
          background: "var(--bg-elevated)",
        }}
      >
        <button
          type="button"
          onClick={onToggleCollapsed}
          className="flex min-w-0 items-center gap-1.5 text-left font-medium hover:opacity-85"
          style={{ color: "var(--text-primary)" }}
        >
          {collapsed ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
          <GitBranch size={12} style={{ color: "var(--accent)" }} />
          <span>子代理轨道</span>
          <span
            className="mono rounded px-1.5 py-0.5 text-[10px]"
            style={{ background: "var(--bg-surface)", color: "var(--text-secondary)" }}
          >
            {counts.total}
          </span>
          {counts.running > 0 && (
            <span
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px]"
              style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
            >
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-current" />
              运行中 {counts.running}
            </span>
          )}
          {counts.waitingDecision > 0 && (
            <span
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium"
              style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
            >
              <ShieldAlert size={10} />
              待批复 {counts.waitingDecision}
            </span>
          )}
        </button>

        <button
          type="button"
          onClick={onToggleCollapsed}
          className="rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
          style={{ color: "var(--text-muted)" }}
        >
          {collapsed ? "展开" : "收起"}
        </button>
      </div>

      {/* Child rows */}
      {!collapsed && (
        <div className="divide-y" style={{ borderColor: "var(--border-subtle)" }}>
          {nodes.map(({ session, depth }) => {
            const sid = session.session_id;
            const encoded = liveMetaEncoded[sid];
            const sep = encoded ? encoded.indexOf("|") : -1;
            const liveBusy = sep >= 0 ? encoded.slice(0, sep) === "1" : false;
            const liveModel = sep >= 0 ? encoded.slice(sep + 1) : "";
            const isBusy = session.state === "running" || liveBusy;
            const isAcp = session.backend === "acp";
            const queueOnly = isAcp && !session.acp_steer;
            const decision = decisionBySession.get(sid);
            const needsDecision = Boolean(decision) || session.waiting;
            const isError = session.failed || Boolean(session.blocked);

            const dotColor = needsDecision
              ? "var(--warn)"
              : isBusy
                ? "var(--accent)"
                : isError
                  ? "var(--danger)"
                  : "var(--ok)";

            const label = session.name || session.title || sid.slice(0, 8);
            const modelOrProfile = isAcp
              ? `acp:${session.backend_profile || "agent"}`
              : liveModel || null;

            const snippet =
              decision?.summary ||
              session.blocked?.reason ||
              (session.title && session.title !== label ? session.title : "") ||
              (isBusy ? "执行中…" : isError ? "执行异常" : `已完成 · #${session.last_seq}`);

            const draftVal = drafts[sid] ?? "";
            const isSending = sendingId === sid;
            const isCancelling = cancellingId === sid;

            return (
              <div
                key={sid}
                className="flex flex-col gap-1.5 px-3 py-2 xl:flex-row xl:items-center xl:justify-between"
                style={{
                  paddingLeft: `${12 + Math.min(depth, 4) * 14}px`,
                  borderColor: "var(--border-subtle)",
                }}
              >
                {/* Left: Status + Name + Model + Snippet */}
                <div className="flex min-w-0 flex-1 items-center gap-1.5">
                  <span
                    className={`h-2 w-2 shrink-0 rounded-full ${isBusy && !needsDecision ? "animate-pulse" : ""}`}
                    style={{ background: dotColor }}
                    title={
                      needsDecision
                        ? "等待批复"
                        : isBusy
                          ? "运行中"
                          : isError
                            ? "失败或阻塞"
                            : "已完成"
                    }
                  />
                  {depth > 0 && (
                    <span className="mono shrink-0 text-[10px]" style={{ color: "var(--text-muted)" }}>
                      └
                    </span>
                  )}
                  <span
                    className="max-w-[25%] shrink-0 truncate font-medium"
                    style={{ color: "var(--text-primary)" }}
                    title={label}
                  >
                    {label}
                  </span>
                  {modelOrProfile && (
                    <span
                      className="mono hidden max-w-[120px] shrink-0 truncate xl:inline rounded px-1.5 py-0.5 text-[10px]"
                      style={{
                        background: "var(--bg-elevated)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      {modelOrProfile}
                    </span>
                  )}
                  <span
                    className="min-w-0 flex-1 truncate text-[11px]"
                    style={{
                      color: needsDecision
                        ? "var(--warn)"
                        : isError
                          ? "var(--danger)"
                          : "var(--text-muted)",
                    }}
                    title={snippet}
                  >
                    {snippet}
                  </span>
                  <span aria-hidden="true" className="text-[var(--text-muted)]">｜</span>
                  <span className="mono min-w-0 flex-1 truncate text-[11px]" title={session.activity ?? undefined}>
                    {needsDecision ? "等待批复" : isBusy ? activityText(session.activity || "waiting") : isError ? "已停止" : "空闲"}
                  </span>
                </div>

                {/* Right: Inline steer + actions (compact for narrow SplitPane) */}
                <div className="flex min-w-0 flex-wrap items-center gap-1 xl:shrink-0">
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      void handleSend(session, isBusy);
                    }}
                    className="flex min-w-0 flex-1 items-center gap-1 sm:flex-initial"
                  >
                    <input
                      value={draftVal}
                      onChange={(e) =>
                        setDrafts((prev) => ({ ...prev, [sid]: e.target.value }))
                      }
                      placeholder={isBusy ? (queueOnly ? "排队指令…" : "插话微调…") : "继续发指令…"}
                      className="min-w-0 flex-1 rounded border px-2 py-0.5 text-[11px] sm:w-32 sm:flex-none"
                      style={{
                        borderColor: "var(--border-default)",
                        background: "var(--bg-input)",
                        color: "var(--text-primary)",
                      }}
                    />
                    <button
                      type="submit"
                      disabled={!draftVal.trim() || isSending}
                      className="inline-flex shrink-0 items-center gap-0.5 rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                      title={
                        isBusy
                          ? queueOnly
                            ? "加入发送队列 (inbox/queue)"
                            : "发送插话 (inbox/steer)"
                          : "发送下一轮指令 (turn/start)"
                      }
                    >
                      {isSending ? (
                        <Loader2 size={10} className="animate-spin" />
                      ) : (
                        <Send size={10} />
                      )}
                      <span>{isBusy ? (queueOnly ? "排队" : "插话") : "发送"}</span>
                    </button>
                  </form>

                  {isBusy && (
                    <button
                      type="button"
                      disabled={isCancelling}
                      onClick={() => void handleCancel(session)}
                      className="inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--danger-soft)] disabled:opacity-45"
                      style={{
                        borderColor: "var(--danger)",
                        color: "var(--danger)",
                      }}
                      title="取消当前回合"
                    >
                      {isCancelling ? (
                        <Loader2 size={10} className="animate-spin" />
                      ) : (
                        <Square size={10} />
                      )}
                      <span>取消</span>
                    </button>
                  )}

                  {needsDecision && (
                    <button
                      type="button"
                      onClick={() => {
                        if (onJumpToDecision) {
                          onJumpToDecision(sid);
                        } else {
                          onOpenAsTab(sid);
                        }
                      }}
                      className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-medium"
                      style={{
                        background: "var(--warn-soft)",
                        color: "var(--warn)",
                      }}
                      title="前往批复子代理请求"
                    >
                      <ShieldAlert size={11} />
                      <span>批复</span>
                    </button>
                  )}

                  <button
                    type="button"
                    onClick={() => onOpenAsTab(sid)}
                    className="inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: "var(--accent-border)",
                      background: "var(--accent-soft)",
                      color: "var(--accent)",
                    }}
                    title="拆出为独立主标签页 (Detach)"
                  >
                    <ArrowUpRight size={11} />
                    <span>标签</span>
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
};

export default SubagentTrack;
