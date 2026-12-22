import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useQueryClient } from "@tanstack/react-query";
import { useShallow } from "zustand/react/shallow";
import {
  AlertTriangle,
  ArrowUpRight,
  BellDot,
  Check,
  CheckCheck,
  CheckCircle2,
  Inbox,
  ShieldAlert,
  XCircle,
} from "lucide-react";
import { rpc } from "../rpc/client";
import type { SessionSummary } from "../rpc/types.generated";
import { useAppStore, useSuspendNativeBrowser, type PendingDecisionItem } from "../stores/app";
import { workspaceDotColor } from "./TabBar";

export interface AttentionPopoverProps {
  sessions: SessionSummary[];
  openTabs: string[];
  decisions: Record<string, PendingDecisionItem>;
  unreadDone?: Record<string, boolean | number> | Set<string> | string[];
  activeSessionId: string | null;
  onJumpToSession: (sessionId: string, openDecisionsTab?: boolean) => void;
}

function shortWorkspaceName(path: string | undefined): string {
  if (!path) return "默认工作区";
  const parts = path.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] || path;
}

function hasUnreadDoneEntry(
  unreadDone: AttentionPopoverProps["unreadDone"],
  sessionId: string,
): boolean {
  if (!unreadDone) return false;
  if (unreadDone instanceof Set) return unreadDone.has(sessionId);
  if (Array.isArray(unreadDone)) return unreadDone.includes(sessionId);
  return Boolean(unreadDone[sessionId]);
}

const DECISION_KIND_LABEL: Record<string, string> = {
  write: "写入审批",
  undo: "撤销确认",
  auto: "自主运行",
  escalate: "越权执行",
  question: "需要回答",
  acp_permission: "ACP 权限",
};

interface DecisionGroupItem {
  sessionId: string;
  title: string;
  workspace: string;
  count: number;
  kindLabel: string;
  snippet: string;
  isOpenTab: boolean;
  isBackground: boolean;
  isAcp: boolean;
  urgent: boolean;
}

interface BlockedErrorItem {
  sessionId: string;
  title: string;
  workspace: string;
  reason: string;
  kind: "error" | "blocked" | "limited";
  isOpenTab: boolean;
  isBackground: boolean;
  isAcp: boolean;
}

interface UnreadDoneItem {
  sessionId: string;
  title: string;
  workspace: string;
  unreadCount: number;
  lastSeq: number;
  isOpenTab: boolean;
  isBackground: boolean;
  isAcp: boolean;
}

export const AttentionPopover: React.FC<AttentionPopoverProps> = ({
  sessions,
  openTabs,
  decisions,
  unreadDone,
  activeSessionId,
  onJumpToSession,
}) => {
  const liveBlockedReasons = useAppStore(
    useShallow((s) => {
      const out: Record<string, string> = {};
      for (const [sid, ls] of Object.entries(s.sessions)) {
        if (ls.blocked !== undefined) {
          out[sid] = ls.blocked ? ls.blocked.reason || "目标已阻塞" : "";
        }
      }
      return out;
    }),
  );

  const queryClient = useQueryClient();
  const [open, setOpen] = useState(false);
  useSuspendNativeBrowser(open);
  const [markingAllRead, setMarkingAllRead] = useState(false);
  const inFlightCountRef = useRef(0);
  const [dismissedSeqBySession, setDismissedSeqBySession] = useState<Record<string, number>>({});
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<React.CSSProperties | null>(null);

  const openTabSet = useMemo(() => new Set(openTabs), [openTabs]);
  const sessionMap = useMemo(() => {
    const map = new Map<string, SessionSummary>();
    for (const s of sessions) {
      map.set(s.session_id, s);
    }
    return map;
  }, [sessions]);

  const { decisionGroups, errorBlockedItems, unreadDoneItems, totalCount } = useMemo(() => {
    // 1. Pending decisions (high priority)
    const groupedDecisions = new Map<string, PendingDecisionItem[]>();
    for (const item of Object.values(decisions)) {
      if (!item?.session_id) continue;
      const list = groupedDecisions.get(item.session_id) ?? [];
      list.push(item);
      groupedDecisions.set(item.session_id, list);
    }

    const decisionGroupsList: DecisionGroupItem[] = [];
    for (const [sid, items] of groupedDecisions.entries()) {
      const sorted = [...items].sort((a, b) => (b.seq ?? 0) - (a.seq ?? 0));
      const top = sorted[0];
      const summary = sessionMap.get(sid);
      const questionSnippet =
        top.kind === "question" && top.questions?.[0]?.question
          ? top.questions[0].question
          : top.summary || top.program || "等待确认";
      decisionGroupsList.push({
        sessionId: sid,
        title: summary?.title || summary?.name || `会话 ${sid.slice(0, 8)}`,
        workspace: summary?.workspace || top.workspace || "",
        count: sorted.length,
        kindLabel: DECISION_KIND_LABEL[top.kind] ?? top.kind,
        snippet: questionSnippet,
        isOpenTab: openTabSet.has(sid),
        isBackground: Boolean(summary?.parent) || !openTabSet.has(sid),
        isAcp: summary?.backend === "acp",
        urgent: sorted.some((d) => d.kind === "escalate"),
      });
    }
    decisionGroupsList.sort((a, b) => Number(b.urgent) - Number(a.urgent) || b.count - a.count);

    // 2. Errors / blocked sessions
    const errorBlockedList: BlockedErrorItem[] = [];
    const seenErrorOrBlocked = new Set<string>();
    for (const s of sessions) {
      if (s.archived_at) continue;
      const hasLiveBlocked = Object.prototype.hasOwnProperty.call(
        liveBlockedReasons,
        s.session_id,
      );
      const blockedReason = hasLiveBlocked
        ? liveBlockedReasons[s.session_id] || null
        : (s.blocked?.reason ?? null);
      if (s.failed || blockedReason || s.limited) {
        seenErrorOrBlocked.add(s.session_id);
        const kind: BlockedErrorItem["kind"] = s.failed
          ? "error"
          : blockedReason
            ? "blocked"
            : "limited";
        const reason = s.failed
          ? "上一回合执行出错"
          : blockedReason
            ? blockedReason
            : "已达无人值守步数上限，等待介入";
        errorBlockedList.push({
          sessionId: s.session_id,
          title: s.title || s.name || `会话 ${s.session_id.slice(0, 8)}`,
          workspace: s.workspace,
          reason,
          kind,
          isOpenTab: openTabSet.has(s.session_id),
          isBackground: Boolean(s.parent) || !openTabSet.has(s.session_id),
          isAcp: s.backend === "acp",
        });
      }
    }

    // 3. Unread finished background/other-tab turns
    const unreadList: UnreadDoneItem[] = [];
    for (const s of sessions) {
      if (s.archived_at) continue;
      if (s.session_id === activeSessionId) continue;
      if (s.state === "running") continue;
      const dismissedSeq = dismissedSeqBySession[s.session_id];
      if (dismissedSeq !== undefined && s.last_seq <= dismissedSeq) continue;
      const explicitlyUnread = hasUnreadDoneEntry(unreadDone, s.session_id);
      if (!explicitlyUnread && s.unread_count <= 0) continue;
      if (groupedDecisions.has(s.session_id) || seenErrorOrBlocked.has(s.session_id)) continue;
      unreadList.push({
        sessionId: s.session_id,
        title: s.title || s.name || `会话 ${s.session_id.slice(0, 8)}`,
        workspace: s.workspace,
        unreadCount: Math.max(1, s.unread_count),
        lastSeq: s.last_seq,
        isOpenTab: openTabSet.has(s.session_id),
        isBackground: Boolean(s.parent) || !openTabSet.has(s.session_id),
        isAcp: s.backend === "acp",
      });
    }

    const total =
      decisionGroupsList.reduce((acc, g) => acc + g.count, 0) +
      errorBlockedList.length +
      unreadList.length;

    return {
      decisionGroups: decisionGroupsList,
      errorBlockedItems: errorBlockedList,
      unreadDoneItems: unreadList,
      totalCount: total,
    };
  }, [
    decisions,
    sessions,
    liveBlockedReasons,
    openTabSet,
    unreadDone,
    activeSessionId,
    sessionMap,
    dismissedSeqBySession,
  ]);

  const markUnreadSessionsRead = useCallback(
    async (items: UnreadDoneItem[]) => {
      if (items.length === 0) return;
      inFlightCountRef.current += 1;
      setMarkingAllRead(true);
      setDismissedSeqBySession((prev) => {
        const next = { ...prev };
        for (const item of items) {
          next[item.sessionId] = Math.max(next[item.sessionId] ?? 0, item.lastSeq);
        }
        return next;
      });
      try {
        const results = await Promise.allSettled(
          items.map((item) =>
            rpc.call("session/markRead", {
              session_id: item.sessionId,
              through_seq: item.lastSeq > 0 ? item.lastSeq : Number.MAX_SAFE_INTEGER,
            }),
          ),
        );
        const fulfilledIds = new Set<string>();
        const rejectedItems: UnreadDoneItem[] = [];
        results.forEach((res, idx) => {
          const item = items[idx];
          if (res.status === "fulfilled") {
            fulfilledIds.add(item.sessionId);
          } else {
            rejectedItems.push(item);
          }
        });
        if (fulfilledIds.size > 0) {
          const store = useAppStore.getState();
          for (const n of store.appNotifications) {
            if (!n.read && n.kind === "done" && n.sessionId && fulfilledIds.has(n.sessionId)) {
              store.markNotificationRead(n.id);
            }
          }
        }
        if (rejectedItems.length > 0) {
          setDismissedSeqBySession((prev) => {
            const next = { ...prev };
            for (const item of rejectedItems) {
              if (next[item.sessionId] === item.lastSeq) {
                delete next[item.sessionId];
              }
            }
            return next;
          });
          useAppStore
            .getState()
            .pushToast(
              "error",
              rejectedItems.length === 1
                ? `标记「${rejectedItems[0].title}」已读失败，请重试`
                : `${rejectedItems.length} 个会话标记已读失败，已回滚状态`,
            );
        }
        if (fulfilledIds.size > 0) {
          await queryClient.invalidateQueries({ queryKey: ["sessions"] });
        }
      } finally {
        inFlightCountRef.current = Math.max(0, inFlightCountRef.current - 1);
        if (inFlightCountRef.current === 0) {
          setMarkingAllRead(false);
        }
      }
    },
    [queryClient],
  );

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
      const width = Math.min(360, vw - 16);
      const left = Math.max(8, Math.min(rect.right - width, vw - width - 8));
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

  const hasHighPriority = decisionGroups.length > 0 || errorBlockedItems.length > 0;
  const badgeColor =
    decisionGroups.length > 0
      ? "var(--signal)"
      : errorBlockedItems.length > 0
        ? "var(--danger)"
        : "var(--ok)";

  const jump = (sessionId: string, openDecisionsTab = false) => {
    setOpen(false);
    onJumpToSession(sessionId, openDecisionsTab);
  };

  return (
    <div className="relative inline-flex items-center">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="relative inline-flex h-7 items-center gap-1.5 rounded-md border px-2 text-xs hover:bg-[var(--bg-hover)] sm:h-6"
        style={{
          borderColor: open
            ? "var(--accent-border)"
            : totalCount > 0 && hasHighPriority
              ? "var(--signal-border)"
              : "var(--border-subtle)",
          background: open
            ? "var(--accent-soft)"
            : totalCount > 0 && hasHighPriority
              ? "var(--signal-soft)"
              : "var(--bg-elevated)",
          color:
            totalCount > 0
              ? hasHighPriority
                ? "var(--text-primary)"
                : "var(--ok)"
              : "var(--text-muted)",
        }}
        title={
          totalCount > 0
            ? `有 ${totalCount} 项待处理或未读通知`
            : "需要你处理的事项 (暂无待办)"
        }
        aria-expanded={open}
        aria-label="需要你处理的收件箱"
      >
        {totalCount > 0 ? <BellDot size={14} style={{ color: badgeColor }} /> : <Inbox size={14} />}
        <span className="hidden sm:inline">待办</span>
        {totalCount > 0 && (
          <span className="relative inline-flex items-center gap-1">
            <span
              className="relative flex h-2 w-2"
              aria-hidden="true"
            >
              <span
                className="absolute inline-flex h-full w-full animate-ping rounded-full opacity-75"
                style={{ background: badgeColor }}
              />
              <span
                className="relative inline-flex h-2 w-2 rounded-full"
                style={{ background: badgeColor }}
              />
            </span>
            <span
              className="mono tabular rounded-full px-1.5 text-[10px] font-semibold leading-4"
              style={{
                background: badgeColor,
                color: "var(--text-inverse)",
              }}
            >
              {totalCount > 99 ? "99+" : totalCount}
            </span>
          </span>
        )}
      </button>

      {open &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={panelRef}
            role="dialog"
            aria-label="需要你处理的收件箱"
            className="praxis-animate-in z-[105] flex max-h-[75dvh] flex-col overflow-hidden rounded-xl border shadow-2xl"
            style={{
              ...(pos ?? { position: "fixed", top: "48px", right: "12px", width: "340px" }),
              background: "var(--bg-surface)",
              borderColor: "var(--border-default)",
              boxShadow: "var(--shadow-popover, 0 16px 40px rgba(0,0,0,0.42))",
            }}
          >
            <div
              className="flex shrink-0 items-center justify-between border-b px-3 py-2 text-xs"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <div className="flex items-center gap-1.5 font-semibold" style={{ color: "var(--text-primary)" }}>
                <Inbox size={14} style={{ color: "var(--accent)" }} />
                <span>需要你处理</span>
                {totalCount > 0 && (
                  <span
                    className="mono tabular rounded-full px-1.5 py-0.5 text-[10px]"
                    style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                  >
                    {totalCount}
                  </span>
                )}
              </div>
              <div className="flex items-center gap-2">
                {unreadDoneItems.length > 0 && (
                  <button
                    type="button"
                    disabled={markingAllRead}
                    onClick={() => void markUnreadSessionsRead(unreadDoneItems)}
                    className="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-medium transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
                    style={{
                      borderColor: "var(--border-default)",
                      background: "var(--bg-elevated)",
                      color: "var(--ok)",
                    }}
                    title="将全部刚完成未读会话标为已读"
                  >
                    <CheckCheck size={12} />
                    <span>一键已读</span>
                  </button>
                )}
                <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                  跨工作区聚合
                </span>
              </div>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto p-2 text-xs">
              {totalCount === 0 ? (
                <div className="flex flex-col items-center justify-center py-8 text-center">
                  <CheckCircle2 size={24} className="mb-2 opacity-60" style={{ color: "var(--ok)" }} />
                  <div className="font-medium" style={{ color: "var(--text-secondary)" }}>
                    全部工作区暂无待你处理的事项
                  </div>
                  <div className="mt-0.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
                    待批复决策、阻塞报错与后台完成消息会汇聚于此
                  </div>
                </div>
              ) : (
                <div className="space-y-3">
                  {decisionGroups.length > 0 && (
                    <section>
                      <div
                        className="mb-1 flex items-center justify-between px-1 text-[10px] font-semibold uppercase tracking-wider"
                        style={{ color: "var(--signal)" }}
                      >
                        <span>待批复 / 提问（高优先）</span>
                        <span className="mono tabular">{decisionGroups.length}</span>
                      </div>
                      <div className="space-y-1">
                        {decisionGroups.map((g) => (
                          <button
                            key={g.sessionId}
                            type="button"
                            onClick={() => jump(g.sessionId, true)}
                            className="group flex w-full flex-col gap-1 rounded-lg border p-2 text-left transition-colors hover:bg-[var(--bg-hover)]"
                            style={{
                              borderColor: g.urgent ? "var(--danger)" : "var(--signal-border)",
                              background: "var(--bg-elevated)",
                            }}
                          >
                            <div className="flex items-center justify-between gap-2">
                              <div className="flex min-w-0 items-center gap-1.5">
                                {g.urgent ? (
                                  <ShieldAlert size={13} className="shrink-0" style={{ color: "var(--danger)" }} />
                                ) : (
                                  <AlertTriangle size={13} className="shrink-0" style={{ color: "var(--warn)" }} />
                                )}
                                <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
                                  {g.title}
                                </span>
                              </div>
                              <div className="flex shrink-0 items-center gap-1">
                                <span
                                  className="rounded px-1.5 py-0.5 text-[10px] font-medium"
                                  style={{
                                    background: g.urgent ? "var(--danger-soft)" : "var(--warn-soft)",
                                    color: g.urgent ? "var(--danger)" : "var(--warn)",
                                  }}
                                >
                                  {g.kindLabel}
                                  {g.count > 1 ? ` ×${g.count}` : ""}
                                </span>
                                <ArrowUpRight
                                  size={12}
                                  className="opacity-50 group-hover:opacity-100"
                                  style={{ color: "var(--text-secondary)" }}
                                />
                              </div>
                            </div>
                            <div className="line-clamp-2 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                              {g.snippet}
                            </div>
                            <div className="flex flex-wrap items-center gap-1.5 text-[10px]" style={{ color: "var(--text-muted)" }}>
                              <span
                                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5"
                                style={{ background: "var(--bg-surface)" }}
                              >
                                <span
                                  className="h-1.5 w-1.5 rounded-full"
                                  style={{ background: workspaceDotColor(g.workspace) }}
                                />
                                {shortWorkspaceName(g.workspace)}
                              </span>
                              {g.isAcp && (
                                <span className="rounded px-1 py-0.5" style={{ background: "var(--accent-soft)", color: "var(--accent)" }}>
                                  ACP
                                </span>
                              )}
                              {g.isBackground && (
                                <span className="rounded px-1 py-0.5" style={{ background: "var(--bg-surface)" }}>
                                  后台会话
                                </span>
                              )}
                            </div>
                          </button>
                        ))}
                      </div>
                    </section>
                  )}

                  {errorBlockedItems.length > 0 && (
                    <section>
                      <div
                        className="mb-1 flex items-center justify-between px-1 text-[10px] font-semibold uppercase tracking-wider"
                        style={{ color: "var(--danger)" }}
                      >
                        <span>出错 / 阻塞</span>
                        <span className="mono tabular">{errorBlockedItems.length}</span>
                      </div>
                      <div className="space-y-1">
                        {errorBlockedItems.map((item) => (
                          <button
                            key={item.sessionId}
                            type="button"
                            onClick={() => jump(item.sessionId, false)}
                            className="group flex w-full flex-col gap-1 rounded-lg border p-2 text-left transition-colors hover:bg-[var(--bg-hover)]"
                            style={{
                              borderColor:
                                item.kind === "error" ? "var(--danger)" : "var(--warn)",
                              background: "var(--bg-elevated)",
                            }}
                          >
                            <div className="flex items-center justify-between gap-2">
                              <div className="flex min-w-0 items-center gap-1.5">
                                {item.kind === "error" ? (
                                  <XCircle size={13} className="shrink-0" style={{ color: "var(--danger)" }} />
                                ) : (
                                  <AlertTriangle size={13} className="shrink-0" style={{ color: "var(--warn)" }} />
                                )}
                                <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
                                  {item.title}
                                </span>
                              </div>
                              <ArrowUpRight
                                size={12}
                                className="shrink-0 opacity-50 group-hover:opacity-100"
                                style={{ color: "var(--text-secondary)" }}
                              />
                            </div>
                            <div className="line-clamp-2 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                              {item.reason}
                            </div>
                            <div className="flex flex-wrap items-center gap-1.5 text-[10px]" style={{ color: "var(--text-muted)" }}>
                              <span
                                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5"
                                style={{ background: "var(--bg-surface)" }}
                              >
                                <span
                                  className="h-1.5 w-1.5 rounded-full"
                                  style={{ background: workspaceDotColor(item.workspace) }}
                                />
                                {shortWorkspaceName(item.workspace)}
                              </span>
                              {item.isAcp && (
                                <span className="rounded px-1 py-0.5" style={{ background: "var(--accent-soft)", color: "var(--accent)" }}>
                                  ACP
                                </span>
                              )}
                              {item.isBackground && (
                                <span className="rounded px-1 py-0.5" style={{ background: "var(--bg-surface)" }}>
                                  后台会话
                                </span>
                              )}
                            </div>
                          </button>
                        ))}
                      </div>
                    </section>
                  )}

                  {unreadDoneItems.length > 0 && (
                    <section>
                      <div
                        className="mb-1 flex items-center justify-between px-1 text-[10px] font-semibold uppercase tracking-wider"
                        style={{ color: "var(--ok)" }}
                      >
                        <div className="flex items-center gap-1.5">
                          <span>刚完成未读</span>
                          <span className="mono tabular">{unreadDoneItems.length}</span>
                        </div>
                        <button
                          type="button"
                          disabled={markingAllRead}
                          onClick={() => void markUnreadSessionsRead(unreadDoneItems)}
                          className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] font-medium normal-case tracking-normal transition-colors hover:bg-[var(--ok-soft)] disabled:opacity-50"
                          style={{ color: "var(--ok)" }}
                        >
                          <CheckCheck size={11} />
                          <span>全部完成</span>
                        </button>
                      </div>
                      <div className="space-y-1">
                        {unreadDoneItems.map((item) => (
                          <div
                            key={item.sessionId}
                            role="button"
                            tabIndex={0}
                            onClick={() => jump(item.sessionId, false)}
                            onKeyDown={(e) => {
                              if (e.key === "Enter" || e.key === " ") {
                                e.preventDefault();
                                jump(item.sessionId, false);
                              }
                            }}
                            className="group flex w-full cursor-pointer flex-col gap-1 rounded-lg border p-2 text-left transition-colors hover:bg-[var(--bg-hover)]"
                            style={{
                              borderColor: "var(--border-subtle)",
                              background: "var(--bg-elevated)",
                            }}
                          >
                            <div className="flex items-center justify-between gap-2">
                              <div className="flex min-w-0 items-center gap-1.5">
                                <CheckCircle2 size={13} className="shrink-0" style={{ color: "var(--ok)" }} />
                                <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
                                  {item.title}
                                </span>
                              </div>
                              <div className="flex shrink-0 items-center gap-1">
                                <span
                                  className="mono tabular rounded px-1.5 py-0.5 text-[10px]"
                                  style={{ background: "var(--ok-soft)", color: "var(--ok)" }}
                                >
                                  {item.unreadCount} 条未读
                                </span>
                                <button
                                  type="button"
                                  disabled={markingAllRead}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    void markUnreadSessionsRead([item]);
                                  }}
                                  className="inline-flex h-5 w-5 items-center justify-center rounded transition-colors hover:bg-[var(--ok-soft)] disabled:opacity-40"
                                  style={{ color: "var(--ok)" }}
                                  title="标为已读"
                                  aria-label={`将 ${item.title} 标为已读`}
                                >
                                  <Check size={12} />
                                </button>
                                <ArrowUpRight
                                  size={12}
                                  className="opacity-50 group-hover:opacity-100"
                                  style={{ color: "var(--text-secondary)" }}
                                />
                              </div>
                            </div>
                            <div className="flex flex-wrap items-center gap-1.5 text-[10px]" style={{ color: "var(--text-muted)" }}>
                              <span
                                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5"
                                style={{ background: "var(--bg-surface)" }}
                              >
                                <span
                                  className="h-1.5 w-1.5 rounded-full"
                                  style={{ background: workspaceDotColor(item.workspace) }}
                                />
                                {shortWorkspaceName(item.workspace)}
                              </span>
                              {item.isAcp && (
                                <span className="rounded px-1 py-0.5" style={{ background: "var(--accent-soft)", color: "var(--accent)" }}>
                                  ACP
                                </span>
                              )}
                              {item.isBackground && (
                                <span className="rounded px-1 py-0.5" style={{ background: "var(--bg-surface)" }}>
                                  后台会话
                                </span>
                              )}
                            </div>
                          </div>
                        ))}
                      </div>
                    </section>
                  )}
                </div>
              )}
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
};
