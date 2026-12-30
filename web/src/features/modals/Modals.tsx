import { sessionTitle } from "../../utils/sessionTitle";
import { renderHighlightedSnippet } from "../../components/SearchSnippet";
import React, { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Command as Cmdk } from "cmdk";
import {
  Activity,
  AlertTriangle,
  AppWindow,
  Archive,
  ArchiveRestore,
  ArrowRight,
  Blocks,
  BookOpen,
  Bot,
  CheckCircle2,
  ChevronsLeftRight,
  Clock,
  Columns2,
  Command,
  Copy,
  Eye,
  Filter,
  GitBranch,
  GitFork,
  KeyRound,
  Keyboard,
  Loader2,
  MessageSquareShare,
  MessageSquareText,
  Palette,
  Pin,
  Play,
  Power,
  RefreshCw,
  RotateCcw,
  Search,
  Server,
  Settings,
  Share2,
  Sparkles,
  Star,
  Terminal as TerminalIcon,
  Trash2,
  Users,
  Wand2,
  Wrench,
  X,
} from "lucide-react";
import { rpc, showConnectedSession, useConnection } from "../../rpc/connection";
import { CopyMessageId } from "../chat/MessageReferenceActions";
import { messageReferences, readMessage } from "../chat/messageReference";
import type {
  McpTool,
  ForumPostSummary,
  MemoryInfo,
  QuotaSnapshot,
  QuotaWindow,
  SearchHit,
  HistoryLink,
  SearchSort,
  SessionsListResult,
} from "../../rpc/types.generated";
import {
  DETAIL_PRESET_META,
  DETAIL_PRESET_ORDER,
  JAPANESE_PALETTES,
  activeChatTab, tabSession,
  parseTabKey,
  useAppStore,
  type StatusModalTab,
} from "../../stores/app";
import { sortByTabOrder } from "../../utils/tabOrder";
import { collectBusyOrWaitingSessionIds, computeVisibleTabs, workspaceDotColor } from "../../components/TabBar";
import { SLASH_COMMANDS } from "../chat/slashCommands";
import { copyText } from "@/utils/clipboard";
import { ModelFingerprint } from "./ModelFingerprint";
import { GlobalDefaults } from "./GlobalDefaults";
import { ConfigSettings, DaemonStatusView } from "./DaemonStatusView";

type AuthActionRpc = {
  call: (
    method: "auth/use" | "auth/logout",
    params: { provider: string; account?: string | null },
  ) => Promise<unknown>;
};

const authActionRpc = rpc as unknown as AuthActionRpc;

function formatResetCountdown(targetMs: number, nowMs: number): string {
  const diffSec = Math.max(0, Math.round((targetMs - nowMs) / 1000));
  if (diffSec <= 0) return "即将重置";
  const mins = Math.floor(diffSec / 60);
  const hours = Math.floor(mins / 60);
  const days = Math.floor(hours / 24);
  if (days > 0) return `${days}d ${hours % 24}h`;
  if (hours > 0) return `${hours}h ${mins % 60}m`;
  if (mins > 0) return `${mins}m`;
  return `${diffSec}s`;
}

function windowPercent(w: QuotaWindow): number | null {
  if (typeof w.used_percent === "number" && Number.isFinite(w.used_percent)) {
    return Math.max(0, Math.min(100, w.used_percent));
  }
  if (
    typeof w.limit === "number" &&
    w.limit > 0 &&
    typeof w.remaining === "number" &&
    Number.isFinite(w.remaining)
  ) {
    return Math.max(0, Math.min(100, ((w.limit - w.remaining) / w.limit) * 100));
  }
  return null;
}

const QuotaBars: React.FC<{ snapshot: QuotaSnapshot }> = ({ snapshot }) => {
  const now = Date.now();
  const cooled = Boolean(snapshot.cooled_until && snapshot.cooled_until > now);
  if (snapshot.windows.length === 0 && !cooled) return null;

  return (
    <div className="mt-1.5 space-y-1">
      {cooled && snapshot.cooled_until && (
        <div
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px]"
          style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
        >
          <AlertTriangle size={10} />
          <span>
            冷却中 · 剩余 {formatResetCountdown(snapshot.cooled_until, now)}
            {snapshot.reason ? ` (${snapshot.reason})` : ""}
          </span>
        </div>
      )}
      {snapshot.windows.map((w, idx) => {
        const pct = windowPercent(w);
        const barColor =
          pct === null
            ? "var(--accent)"
            : pct >= 85
              ? "var(--danger)"
              : pct >= 65
                ? "var(--warn)"
                : "var(--ok)";
        return (
          <div key={`${w.label}-${idx}`} className="space-y-0.5">
            <div className="flex items-center justify-between gap-2 text-[10px]">
              <span className="mono font-medium" style={{ color: "var(--text-secondary)" }}>
                {w.label}
                {pct !== null ? ` ${Math.round(pct)}%` : ""}
                {pct === null && w.remaining != null ? ` 剩 ${w.remaining}` : ""}
              </span>
              {w.resets_at ? (
                <span className="tabular" style={{ color: "var(--text-muted)" }}>
                  重置 {formatResetCountdown(w.resets_at, now)}
                </span>
              ) : null}
            </div>
            {pct !== null && (
              <div
                className="h-1.5 overflow-hidden rounded-full"
                style={{ background: "var(--bg-elevated)" }}
              >
                <div
                  className="h-full transition-all"
                  style={{ width: `${pct}%`, background: barColor }}
                />
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
};

const ExternalSessions = React.lazy(() => import("../sessions/ExternalSessions"));

const ModalShell: React.FC<{
  title: string;
  onClose: () => void;
  wide?: boolean;
  children: React.ReactNode;
}> = ({ title, onClose, wide, children }) => (
  <div
    className="fixed inset-0 z-[60] flex items-start justify-center p-3 pt-3 sm:p-6 sm:pt-14"
    style={{ background: "rgba(10, 12, 16, 0.62)", backdropFilter: "blur(4px)" }}
    onClick={onClose}
  >
    <div
      className={`praxis-animate-in flex max-h-[85dvh] w-full flex-col overflow-hidden rounded-xl border ${wide ? "max-w-4xl" : "max-w-xl"}`}
      style={{
        background: "var(--bg-surface)",
        borderColor: "var(--border-strong)",
        boxShadow: "var(--shadow-popover)",
      }}
      onClick={(e) => e.stopPropagation()}
    >
      <div
        className="flex items-center justify-between border-b px-4 py-2.5 text-sm font-semibold"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <span>{title}</span>
        <button
          type="button"
          onClick={onClose}
          className="rounded p-1 hover:bg-[var(--bg-hover)]"
          aria-label="关闭"
        >
          <X size={15} />
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">{children}</div>
    </div>
  </div>
);

const historyKinds: Record<string, string> = {
  title: "标题", question: "提问", answer: "回复", report: "报告",
  tool: "工具调用", output: "工具结果", error: "错误",
};

function linkLabel({ relation, kind }: HistoryLink) {
  if (relation === "execution") return kind === "execution_started" ? "查看命令" : "查看结果";
  const labels: Record<string, string> = {
    source_seq: "原始消息", replaces: "修改前", replaced_by: "修改后", referenced_by: "引用记录",
    goal_seq: "原目标", from_seq: "摘要起点", to_seq: "摘要终点", through: "折叠边界",
    summarized_by: "压缩摘要", folded_by: "折叠记录", replayed_by: "重放记录", replayed_from: "原执行",
  };
  return labels[relation] || relation;
}

function HistoryEvidence({ hit, jump }: { hit: SearchHit; jump: (seq: number) => void }) {
  const [open, setOpen] = useState(false);
  const { data, error } = useQuery({
    queryKey: ["history-evidence", hit.session_id, hit.seq],
    enabled: open,
    queryFn: () => rpc.call("session/historyAround", {
      session_id: hit.session_id, seq: hit.seq, before: 0, after: 0,
    }),
  });
  const event = data?.events.find(e => e.seq === hit.seq);
  return (
    <details className="px-2.5 pb-1 text-xs text-[var(--text-muted)]" onToggle={e => setOpen(e.currentTarget.open)}>
      <summary className="cursor-pointer py-1">原始事件与关联记录</summary>
      {error ? <p>{String(error)}</p> : !data ? "读取中…" : <>
        <div className="flex flex-wrap gap-2">
          {data.links.map(link => (
            <button type="button" key={`${link.relation}-${link.seq}`} onClick={() => jump(link.seq)}
              className="rounded border px-2 py-1 text-[var(--accent)]" style={{borderColor: "var(--border-subtle)"}}>
              {linkLabel(link)} #{link.seq}
            </button>
          ))}
        </div>
        <pre className="my-2 max-h-60 overflow-auto whitespace-pre-wrap break-all rounded bg-[var(--bg-canvas)] p-2 text-[var(--text-primary)]">
          {event ? JSON.stringify(event.payload, null, 2) : "找不到该事件"}
        </pre>
      </>}
    </details>
  );
}

export const Modals: React.FC<{
  onJumpToSeq: (sessionId: string, seq: number) => void;
  onRunSlashCommand: (cmdText: string) => void;
}> = ({ onJumpToSeq, onRunSlashCommand }) => {
  const queryClient = useQueryClient();
  const conn = useConnection();
  const activeModal = useAppStore((s) => s.activeModal);
  const newAcpWorkspace = useAppStore((s) => s.newAcpWorkspace);
  const setActiveModal = useAppStore((s) => s.setActiveModal);
  const statusTab = useAppStore((s) => s.statusModalTab);
  const setStatusTab = useAppStore((s) => s.setStatusModalTab);
  const activeView = useAppStore(activeChatTab);
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const activeTerminalTabId = useAppStore((s) => s.activeTerminalTabId);
  const tabOrder = useAppStore(s => s.tabOrder);
  const openTerminalTabs = useAppStore((s) => s.openTerminalTabs);
  const tabMru = useAppStore((s) => s.tabMru);
  const pinnedTabs = useAppStore((s) => s.pinnedTabs);
  const workspaceScopedTabs = useAppStore((s) => s.workspaceScopedTabs);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const activeSessionWorkspaceFromStore = useAppStore((s) =>
    s.activeSessionId ? s.sessionWorkspaces[s.activeSessionId] : undefined,
  );
  const allowDaemonStop = useAppStore((s) => s.allowDaemonStop);
  const selectSession = useAppStore((s) => s.selectSession);
  const selectTerminalTab = useAppStore((s) => s.selectTerminalTab);
  const closeTab = useAppStore((s) => s.closeTab);
  const setWorkspaceScopedTabs = useAppStore((s) => s.setWorkspaceScopedTabs);
  const closeIdleSessionTabs = useAppStore((s) => s.closeIdleSessionTabs);
  const setPalette = useAppStore((s) => s.setPalette);
  const setDetailPreset = useAppStore((s) => s.setDetailPreset);
  const chatWide = useAppStore((s) => s.chatWide);
  const toggleChatWide = useAppStore((s) => s.toggleChatWide);
  const openRightTab = useAppStore((s) => s.openRightTab);
  const openForumPost = useAppStore((s) => s.openForumPost);
  const setDraftText = useAppStore((s) => s.setDraftText);
  const pushToast = useAppStore((s) => s.pushToast);

  // Search modal state
  const request = useAppStore(s => s.searchRequest);
  const searchInput = useRef<HTMLInputElement>(null);
  const [searchQuery, setSearchQuery] = useState(request?.query ?? "");
  const [submittedSearchQuery, setSubmittedSearchQuery] = useState("");
  const [searchScope, setSearchScope] = useState<"all" | "project" | "session" | "forum">(request?.target === "session" ? "session" : "all");
  const [searchSort, setSearchSort] = useState<SearchSort>("relevance");
  const [excludeBots, setExcludeBots] = useState(false);
  const [searchKinds, setSearchKinds] = useState<string[]>([]);
  const [reference, setReference] = useState<Awaited<ReturnType<typeof readMessage>>>();
  const [searchHits, setSearchHits] = useState<SearchHit[]>([]);
  const [memoryHits, setMemoryHits] = useState<MemoryInfo[]>([]);
  const [forumHits, setForumHits] = useState<ForumPostSummary[]>([]);
  const [forumTotal, setForumTotal] = useState(0);
  const [searchNextBefore, setSearchNextBefore] = useState<number | null>(null);
  const [searching, setSearching] = useState(false);
  const searchReqIdRef = useRef(0);
  useEffect(() => () => { searchReqIdRef.current += 1; }, []);

  // Outline filter
  const [outlineFilter, setOutlineFilter] = useState("");

  // Log filters
  const [logLevel, setLogLevel] = useState("");
  const [logGrep, setLogGrep] = useState("");
  const [logExclude, setLogExclude] = useState("");
  const [logStderr, setLogStderr] = useState(false);
  const [logLines, setLogLines] = useState(200);
  const [confirmStopDaemon, setConfirmStopDaemon] = useState(false);
  const [authBusyKey, setAuthBusyKey] = useState<string | null>(null);
  const [confirmLogoutKey, setConfirmLogoutKey] = useState<string | null>(null);
  const [acpWorkspace, setAcpWorkspace] = useState("");
  const [useWorktree, setUseWorktree] = useState(false);
  const [worktreeBranch, setWorktreeBranch] = useState("");
  const [creatingAcpProfile, setCreatingAcpProfile] = useState<string | null>(null);

  const { data: sessionsData } = useQuery({
    queryKey: ["sessions"],
    queryFn: () => rpc.call("sessions/list", { all: true }),
    enabled:
      activeModal === "palette" ||
      activeModal === "new-acp" ||
      activeModal === "outline",
  });

  const cachedSessionsWithArchived = queryClient.getQueryData<SessionsListResult>([
    "sessions",
    "with-archived",
  ]);
  const activeSessionSummary = useMemo(() => {
    if (!activeSessionId) return undefined;
    return (
      sessionsData?.sessions?.find((s) => s.session_id === activeSessionId) ??
      cachedSessionsWithArchived?.sessions?.find((s) => s.session_id === activeSessionId)
    );
  }, [activeSessionId, sessionsData, cachedSessionsWithArchived]);
  const activeSessionWorkspace =
    activeSessionSummary?.workspace || activeSessionWorkspaceFromStore || null;
  const effectiveWorkspace =
    activeSessionWorkspace || selectedWorkspace || defaultWorkspace || undefined;

  const { data: profilesData } = useQuery({
    queryKey: ["profiles"],
    queryFn: () => rpc.call("agents/profiles", {}),
    enabled: activeModal === "new-acp",
  });

  const { data: workspacesData } = useQuery({
    queryKey: ["workspaces"],
    queryFn: () => rpc.call("workspace/list", {}),
    enabled: activeModal === "new-acp",
  });

  const { data: outlineData } = useQuery({
    queryKey: ["outline", activeSessionId],
    queryFn: () =>
      rpc.call("session/historyPage", {
        session_id: activeSessionId!,
        outline: true,
        limit: 200,
      }),
    enabled: activeModal === "outline" && Boolean(activeSessionId),
  });

  const {
    data: recapData,
    refetch: refetchRecap,
    isFetching: recapFetching,
  } = useQuery({
    queryKey: ["session-recap", activeSessionId],
    queryFn: () => rpc.call("session/recap", { session_id: activeSessionId! }),
    enabled: (activeModal as string) === "recap" && Boolean(activeSessionId),
  });

  const { data: daemonStatus, refetch: refetchDaemon } = useQuery({
    queryKey: ["daemon-status"],
    queryFn: () => rpc.call("daemon/status", {}),
    enabled: activeModal === "status" && statusTab === "daemon",
  });

  const { data: doctorData, refetch: refetchDoctor } = useQuery({
    queryKey: ["doctor", effectiveWorkspace],
    queryFn: () =>
      rpc.call("doctor/run", {
        workspace: effectiveWorkspace,
        session_id: activeSessionId ?? undefined,
      }),
    enabled: activeModal === "status" && statusTab === "doctor",
  });

  const { data: mcpData } = useQuery({
    queryKey: ["mcp-list", effectiveWorkspace],
    queryFn: () => rpc.call("mcp/list", { workspace: effectiveWorkspace }),
    enabled: activeModal === "status" && statusTab === "mcp",
  });

  const { data: skillsData } = useQuery({
    queryKey: ["skills-list", effectiveWorkspace],
    queryFn: () => rpc.call("skills/list", { workspace: effectiveWorkspace }),
    enabled: activeModal === "status" && statusTab === "skills",
  });

  const { data: configData } = useQuery({
    queryKey: ["config-show", effectiveWorkspace],
    queryFn: () => rpc.call("config/show", { workspace: effectiveWorkspace, sources: true }),
    enabled: activeModal === "status" && (statusTab === "config" || statusTab === "auth"),
  });

  const defaults = useQuery({
    queryKey: ["config-defaults"],
    queryFn: () => rpc.call("config/defaults", {}),
    enabled: activeModal === "status" && (statusTab === "config" || statusTab === "auth"),
  });

  const {
    data: authData,
    refetch: refetchAuth,
    isFetching: authFetching,
  } = useQuery({
    queryKey: ["auth-status"],
    queryFn: () => rpc.call("auth/status", {}),
    enabled: activeModal === "status" && statusTab === "auth",
  });

  const { data: activeSessionShow } = useQuery({
    queryKey: ["session-show", activeSessionId],
    queryFn: () => rpc.call("session/show", { session_id: activeSessionId! }),
    enabled:
      Boolean(activeSessionId) &&
      ((activeModal === "status" && statusTab === "auth") || activeModal === "outline"),
  });
  const isActiveAcp =
    activeSessionSummary?.backend === "acp" ||
    (activeSessionShow as Record<string, unknown> | undefined)?.backend === "acp";

  const { data: logsData, refetch: refetchLogs, isFetching: logsFetching } = useQuery({
    queryKey: ["daemon-logs", logLevel, logGrep, logExclude, logStderr, logLines],
    queryFn: () =>
      rpc.call("daemon/logs", {
        lines: logLines,
        level: logLevel || undefined,
        grep: logGrep.trim() ? [logGrep.trim()] : undefined,
        exclude: logExclude.trim() ? [logExclude.trim()] : undefined,
        stderr: logStderr || undefined,
      }),
    enabled: activeModal === "status" && statusTab === "logs",
  });

  const filteredOutline = useMemo(() => {
    const events = outlineData?.events ?? [];
    const q = outlineFilter.trim().toLowerCase();
    if (!q) return events;
    return events.filter((ev) => {
      const p = (ev.payload ?? {}) as Record<string, unknown>;
      return (
        String(p.text ?? "").toLowerCase().includes(q) ||
        String(ev.seq).includes(q) ||
        ev.turn_id.toLowerCase().includes(q)
      );
    });
  }, [outlineData, outlineFilter]);

  const acpWorkspaces = useMemo(() => {
    const set = new Set<string>(workspacesData?.workspaces ?? []);
    if (newAcpWorkspace) set.add(newAcpWorkspace);
    if (selectedWorkspace) set.add(selectedWorkspace);
    if (defaultWorkspace) set.add(defaultWorkspace);
    for (const s of sessionsData?.sessions ?? []) {
      if (s.project) set.add(s.project);
    }
    return Array.from(set);
  }, [workspacesData, newAcpWorkspace, selectedWorkspace, defaultWorkspace, sessionsData]);

  const activeSessionProject = useMemo(() => {
    if (!activeSessionId) return null;
    return (
      activeSessionSummary?.project ||
      activeSessionSummary?.workspace ||
      activeSessionWorkspaceFromStore ||
      null
    );
  }, [activeSessionId, activeSessionSummary, activeSessionWorkspaceFromStore]);

  useEffect(() => {
    if (activeModal !== "new-acp") {
      setAcpWorkspace("");
      setUseWorktree(false);
      setWorktreeBranch("");
      setCreatingAcpProfile(null);
      return;
    }
    const initial =
      newAcpWorkspace ||
      selectedWorkspace ||
      activeSessionProject ||
      defaultWorkspace ||
      acpWorkspaces[0] ||
      "";
    setAcpWorkspace((cur) => (cur && acpWorkspaces.includes(cur) ? cur : initial));
  }, [
    activeModal,
    newAcpWorkspace,
    selectedWorkspace,
    activeSessionProject,
    defaultWorkspace,
    acpWorkspaces,
  ]);

  const resetSearchResults = () => {
    searchReqIdRef.current += 1;
    setSearching(false);
    setSubmittedSearchQuery("");
    setSearchHits([]);
    setReference(undefined);
    setMemoryHits([]);
    setForumHits([]);
    setForumTotal(0);
    setSearchNextBefore(null);
  };
  const unavailable = (scope: typeof searchScope) =>
    (scope === "session" && !activeSessionId) || (scope === "project" && !effectiveWorkspace);

  const runSearch = async (
    append = false,
    overrideScope?: "all" | "project" | "session" | "forum",
  ) => {
    const q = append ? submittedSearchQuery.trim() : searchQuery.trim();
    const scopeMode = overrideScope ?? searchScope;
    if (!q && (scopeMode === "forum" || (!searchKinds.length && scopeMode === "all"))) return;
    if (unavailable(scopeMode)) return;
    if (!append) resetSearchResults();
    const reqId = ++searchReqIdRef.current;

    setSearching(true);
    try {
      const [ref] = messageReferences(q);
      if (ref?.id === q) {
        const message = await readMessage(conn, ref);
        if (reqId !== searchReqIdRef.current) return;
        setReference(message);
        return;
      }
      if (scopeMode === "forum") {
        const offset = append ? forumHits.length : 0;
        const forumRes = await rpc.call("forum/list", {
          search: q,
          status: "all",
          offset,
          limit: 40,
        });
        if (reqId !== searchReqIdRef.current) return;
        if (!append) setSubmittedSearchQuery(q);
        setForumTotal(forumRes.total);
        setForumHits((prev) => {
          if (!append) return forumRes.posts;
          const seen = new Set(prev.map((p) => p.id));
          const merged = [...prev];
          for (const post of forumRes.posts) {
            if (!seen.has(post.id)) {
              seen.add(post.id);
              merged.push(post);
            }
          }
          return merged;
        });
        setSearchHits([]);
        setSearchNextBefore(null);
        return;
      }

      const scope =
        scopeMode === "session" && activeSessionId
          ? { session_id: activeSessionId }
          : scopeMode === "project" && effectiveWorkspace
            ? { project: effectiveWorkspace, include_bots: excludeBots ? false : undefined }
            : undefined;

      const sessionPromise = rpc.call("session/search", {
        query: q,
        scope,
        sort: searchSort,
        kinds: searchKinds.length > 0 ? searchKinds : undefined,
        before: append ? (searchNextBefore ?? undefined) : undefined,
        limit: 30,
      });

      if (!append && q && !searchKinds.length && (scopeMode === "all" || scopeMode === "project")) {
        const topic = q.replace(/^contains:([^ ]+)$/, "$1");
        const forumPromise = rpc.call("forum/list", {
          search: topic,
          workspace:
            scopeMode === "project"
              ? (activeSessionProject || effectiveWorkspace)
              : undefined,
          status: "all",
          limit: 10,
        });
        const memoryPromise = rpc.call("memory/search", { query: topic, workspace: effectiveWorkspace, limit: 5 });
        const [res, forumRes, memoryRes] = await Promise.allSettled([sessionPromise, forumPromise, memoryPromise]);
        if (reqId !== searchReqIdRef.current) return;
        for (const result of [res, forumRes, memoryRes]) {
          if (result.status === "rejected") pushToast("error", String(result.reason));
        }
        if (memoryRes.status === "fulfilled") setMemoryHits(memoryRes.value.hits.map(hit => hit.memory));
        setSubmittedSearchQuery(q);
        if (res.status === "fulfilled") {
          setSearchHits(res.value.items);
          setSearchNextBefore(res.value.next_before ?? null);
        }
        if (forumRes.status === "fulfilled") {
          setForumHits(forumRes.value.posts);
          setForumTotal(forumRes.value.total);
        }
      } else {
        const res = await sessionPromise;
        if (reqId !== searchReqIdRef.current) return;
        if (!append) setSubmittedSearchQuery(q);
        setSearchHits((prev) => (append ? [...prev, ...res.items] : res.items));
        setSearchNextBefore(res.next_before ?? null);
        if (!append) {
          setForumHits([]);
          setForumTotal(0);
        }
      }
    } catch (err) {
      if (reqId !== searchReqIdRef.current) return;
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      if (reqId === searchReqIdRef.current) {
        setSearching(false);
      }
    }
  };

  useEffect(() => {
    if (activeModal !== "search" || !request) return;
    searchInput.current?.focus();
    if (!request.query) searchInput.current?.select();
    const frame = requestAnimationFrame(() => {
      conn.store.setState({ searchRequest: null });
      if (request.query) void runSearch();
    });
    return () => cancelAnimationFrame(frame);
  }, [activeModal, conn, request]);

  if (!activeModal) return null;
  const close = () => {
    searchReqIdRef.current += 1;
    setSearching(false);
    setReference(undefined);
    setConfirmStopDaemon(false);
    setActiveModal(null);
  };

  // ============================================================================
  // 1. Raycast/Linear-grade Command Palette powered by `cmdk`
  // ============================================================================
  if (activeModal === "fingerprint") {
    return (
      <ModalShell title="模型指纹" onClose={close}>
        <ModelFingerprint workspace={effectiveWorkspace} initialProfile={activeSessionSummary?.backend_profile} />
      </ModalShell>
    );
  }

  if (activeModal === "external") {
    return (
      <ModalShell title="外部会话 · 当前网关主机" onClose={close} wide>
        <React.Suspense fallback={<div className="p-4">加载中…</div>}>
          <ExternalSessions />
        </React.Suspense>
      </ModalShell>
    );
  }

  if (activeModal === "palette") {
    const sessions = sessionsData?.sessions ?? [];
    const cachedWithArchived = queryClient.getQueryData<SessionsListResult>([
      "sessions",
      "with-archived",
    ]);
    const sessionMap = new Map(
      (cachedWithArchived?.sessions ?? sessions).map((s) => [s.session_id, s]),
    );
    for (const s of sessions) {
      sessionMap.set(s.session_id, s);
    }
    const terminalMap = new Map(openTerminalTabs.map((t) => [t.id, t]));
    const pinnedSet = new Set(pinnedTabs);
    const mruOrderedKeys = sortByTabOrder(tabOrder.slice(), tabMru, key => key);

    const activeSessionSummary = activeSessionId ? sessionMap.get(activeSessionId) : undefined;
    const isActiveArchived = activeSessionSummary?.archived_at != null;
    return (
      <div
        className="fixed inset-0 z-[60] flex items-start justify-center p-3 pt-3 sm:p-4 sm:pt-16"
        style={{ background: "rgba(10, 12, 16, 0.62)", backdropFilter: "blur(4px)" }}
        onClick={close}
      >
        <div
          className="praxis-animate-in flex max-h-[85dvh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-strong)",
            boxShadow: "var(--shadow-popover)",
          }}
          onClick={(e) => e.stopPropagation()}
        >
          <Cmdk label="Praxis 命令面板" className="flex min-h-0 flex-1 flex-col overflow-hidden">
            <div
              className="flex shrink-0 items-center gap-2 border-b px-3.5 py-2.5"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <Command size={15} className="shrink-0" style={{ color: "var(--signal)" }} />
              <Cmdk.Input
                onKeyDown={e => {
                  const text = e.currentTarget.value.trim();
                  if (e.key === "Enter" && !e.nativeEvent.isComposing && /^\/(sessions|resume|find|search|name)(?:\s+.+)?$/i.test(text) && text !== "/name") {
                    e.preventDefault();
                    e.stopPropagation();
                    close();
                    onRunSlashCommand(text);
                  }
                }}
                autoFocus
                placeholder="输入命令、会话名、和色主题或详细层次..."
                className="min-w-0 flex-1 border-0 bg-transparent text-base outline-none sm:text-sm"
              />
              <kbd
                className="mono hidden rounded border px-1.5 py-0.5 text-[10px] sm:inline-block"
                style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
              >
                ESC
              </kbd>
              <button
                type="button"
                onClick={close}
                className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:hidden"
                style={{ color: "var(--text-muted)" }}
                aria-label="关闭命令面板"
              >
                <X size={16} />
              </button>
            </div>
            <Cmdk.List className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-2">
              <Cmdk.Empty>没有匹配项，试试输入 /help 或会话名</Cmdk.Empty>

              {mruOrderedKeys.length > 0 && (
                <Cmdk.Group heading="已打开标签 (MRU)">
                  {mruOrderedKeys.map((key) => {
                    const parsed = parseTabKey(key);
                    if (!parsed) return null;
                    const pinned = pinnedSet.has(key);
                    if (parsed.kind === "terminal") {
                      const term = terminalMap.get(parsed.id);
                      if (!term) return null;
                      const isActive = activeTerminalTabId === term.id;
                      const wsShort = term.workspace.replace(/\/+$/, "").split("/").pop() || term.workspace;
                      return (
                        <Cmdk.Item
                          key={key}
                          value={`mru tab terminal ${term.title} ${term.workspace} ${term.id}`}
                          onSelect={() => {
                            selectTerminalTab(term.id);
                            close();
                          }}
                        >
                          <span className="inline-flex min-w-0 flex-1 items-center gap-2">
                            <span
                              className="h-2 w-2 shrink-0 rounded-full"
                              style={{ background: workspaceDotColor(term.workspace) }}
                            />
                            <TerminalIcon size={12} className="shrink-0" style={{ color: "var(--accent)" }} />
                            {pinned && <Pin size={10} className="shrink-0" style={{ color: "var(--signal)" }} />}
                            <span className="mono truncate font-medium">{term.title}</span>
                          </span>
                          <span className="mono shrink-0 text-[11px]" style={{ color: "var(--text-muted)" }}>
                            {isActive ? "当前 · " : ""}终端 · {wsShort}
                          </span>
                        </Cmdk.Item>
                      );
                    }
                    const s = sessionMap.get(tabSession(parsed.id));
                    const isActive = activeTerminalTabId === null && activeView === parsed.id;
                    const title = s ? sessionTitle(s) : parsed.id.slice(0, 8);
                    const ws = s?.workspace || "";
                    const wsShort = ws ? ws.replace(/\/+$/, "").split("/").pop() || ws : "";
                    return (
                      <Cmdk.Item
                        key={key}
                        value={`mru tab session ${s?.name ?? ""} ${s?.title ?? ""} ${ws} ${parsed.id}`}
                        onSelect={() => {
                          selectSession(tabSession(parsed.id), { workspace: s?.workspace, view: parsed.id });
                          close();
                        }}
                      >
                        <span className="inline-flex min-w-0 flex-1 items-center gap-2">
                          <span
                            className="h-2 w-2 shrink-0 rounded-full"
                            style={{ background: workspaceDotColor(ws) }}
                          />
                          {pinned && <Pin size={10} className="shrink-0" style={{ color: "var(--signal)" }} />}
                          <span className="truncate font-medium" title={s?.name || undefined}>{title}</span>
                        </span>
                        <span className="mono shrink-0 text-[11px]" style={{ color: "var(--text-muted)" }}>
                          {isActive ? "当前 · " : ""}
                          {s?.backend === "acp" ? s.backend_profile || "acp" : "会话"}
                          {wsShort ? ` · ${wsShort}` : ""}
                        </span>
                      </Cmdk.Item>
                    );
                  })}
                </Cmdk.Group>
              )}

              <Cmdk.Group heading="标签管理">
                <Cmdk.Item
                  value="close idle tabs 清理空闲标签 批量关闭空闲会话"
                  onSelect={() => {
                    const st = useAppStore.getState();
                    const liveMetaEncoded: Record<string, string> = {};
                    for (const sid of st.openTabs.map(tabSession)) {
                      const ls = st.sessions[sid];
                      if (ls) liveMetaEncoded[sid] = `${ls.busy ? 1 : 0}|${ls.blocked ? 1 : 0}|${ls.model ?? ""}`;
                    }
                    const busyOrWaiting = collectBusyOrWaitingSessionIds(
                      sessionMap,
                      liveMetaEncoded,
                      st.decisions,
                    );
                    const before = st.openTabs.length;
                    const { visible } = computeVisibleTabs({ ...st, activeView: activeChatTab(st), sessionsById: sessionMap });
                    closeIdleSessionTabs(busyOrWaiting, new Set(visible.map(tab => tab.key)));
                    const closed = before - useAppStore.getState().openTabs.length;
                    pushToast("info", closed > 0 ? `已清理 ${closed} 个空闲标签` : "没有可清理的空闲标签");
                    close();
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Trash2 size={12} style={{ color: "var(--signal)" }} />
                    <span className="font-medium">清理空闲标签</span>
                  </span>
                  <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                    保留已置顶、运行中、待审批与当前标签
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="workspace scoped tabs 切换仅看当前工作区标签 filter tabs"
                  onSelect={() => {
                    const next = !workspaceScopedTabs;
                    setWorkspaceScopedTabs(next);
                    pushToast("info", next ? "顶栏已开启「仅当前工作区标签」" : "顶栏已恢复显示全部工作区标签");
                    close();
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Filter size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">切换仅看当前工作区标签</span>
                  </span>
                  <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                    {workspaceScopedTabs ? "当前：已开启" : "当前：已关闭"}
                  </span>
                </Cmdk.Item>
              </Cmdk.Group>

              {activeSessionId && (
                <Cmdk.Group heading="当前会话">
                  <Cmdk.Item
                    value={
                      isActiveArchived
                        ? "unarchive 取消归档当前会话 restore session"
                        : "archive 归档当前会话 session"
                    }
                    onSelect={() => {
                      const targetSessionId = activeSessionId;
                      const nextArchived = !isActiveArchived;
                      close();
                      void rpc
                        .call("session/archive", {
                          session_id: targetSessionId,
                          archived: nextArchived,
                        })
                        .then(async () => {
                          await queryClient.invalidateQueries({ queryKey: ["sessions"] });
                          if (nextArchived) {
                            closeTab(targetSessionId);
                            pushToast("ok", "已归档当前会话");
                          } else {
                            pushToast("ok", "已取消归档");
                          }
                        })
                        .catch((err) => {
                          pushToast("error", err instanceof Error ? err.message : String(err));
                        });
                    }}
                  >
                    <span className="inline-flex items-center gap-2">
                      {isActiveArchived ? (
                        <ArchiveRestore size={12} style={{ color: "var(--accent)" }} />
                      ) : (
                        <Archive size={12} style={{ color: "var(--accent)" }} />
                      )}
                      <span className="font-medium">
                        {isActiveArchived ? "取消归档当前会话" : "归档当前会话"}
                      </span>
                    </span>
                    <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {isActiveArchived ? "/unarchive" : "/archive"}
                    </span>
                  </Cmdk.Item>
                </Cmdk.Group>
              )}

              <Cmdk.Group heading="斜杠命令">
                {SLASH_COMMANDS.map((c) => (
                  <Cmdk.Item
                    key={c.name}
                    value={`${c.name} ${c.usage} ${c.desc}`}
                    className="flex-col items-start gap-0.5 sm:flex-row sm:items-center sm:gap-2"
                    onSelect={() => {
                      close();
                      if (c.needsArg && activeSessionId) {
                        useAppStore.getState().setViewMode("chat");
                        setDraftText(activeSessionId, `${c.name} `);
                      } else {
                        onRunSlashCommand(c.name);
                      }
                    }}
                  >
                    <span className="mono max-w-full break-all font-medium" style={{ color: "var(--accent)" }}>
                      {c.usage}
                    </span>
                    <span className="w-full truncate text-left text-[11px] sm:w-auto sm:text-right sm:text-xs" style={{ color: "var(--text-secondary)" }}>
                      {c.desc}
                    </span>
                  </Cmdk.Item>
                ))}
              </Cmdk.Group>

              {sessions.length > 0 && (
                <Cmdk.Group heading="切换会话">
                  {sessions.slice(0, 20).map((s) => (
                    <Cmdk.Item
                      key={s.session_id}
                      value={`session ${s.name ?? ""} ${s.title} ${s.session_id} ${s.workspace}`}
                      onSelect={() => {
                        selectSession(s.session_id, { workspace: s.workspace });
                        close();
                      }}
                    >
                      <span className="min-w-0 flex-1 truncate font-medium" title={s.name || undefined}>
                        {sessionTitle(s)}
                      </span>
                      <span className="mono shrink-0 text-[11px]" style={{ color: "var(--text-muted)" }}>
                        {s.state} · #{s.last_seq}
                      </span>
                    </Cmdk.Item>
                  ))}
                </Cmdk.Group>
              )}

              <Cmdk.Group heading="和色主题 · Japanese Palettes">
                {JAPANESE_PALETTES.map((p) => (
                  <Cmdk.Item
                    key={p.id}
                    value={`theme palette ${p.id} ${p.name} ${p.jp} ${p.desc}`}
                    onSelect={() => {
                      setPalette(p.id);
                      close();
                      pushToast("ok", `已切换至「${p.name}」`);
                    }}
                  >
                    <span className="inline-flex items-center gap-2">
                      <Palette size={12} style={{ color: "var(--signal)" }} />
                      <span className="font-medium">{p.name}</span>
                      <span className="inline-flex items-center gap-0.5">
                        {p.swatches.map((hex, i) => (
                          <span
                            key={i}
                            className="inline-block h-2.5 w-3.5 rounded-sm border"
                            style={{ background: hex, borderColor: "var(--border-default)" }}
                          />
                        ))}
                      </span>
                    </span>
                    <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {p.desc}
                    </span>
                  </Cmdk.Item>
                ))}
              </Cmdk.Group>

              <Cmdk.Group heading="时间线详细层次">
                {DETAIL_PRESET_ORDER.map((id) => (
                  <Cmdk.Item
                    key={id}
                    value={`detail level ${id} ${DETAIL_PRESET_META[id].label} ${DETAIL_PRESET_META[id].desc}`}
                    onSelect={() => {
                      setDetailPreset(id);
                      close();
                    }}
                  >
                    <span className="inline-flex items-center gap-2">
                      <Eye size={12} style={{ color: "var(--accent)" }} />
                      <span className="font-medium">{DETAIL_PRESET_META[id].label}</span>
                    </span>
                    <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {DETAIL_PRESET_META[id].desc}
                    </span>
                  </Cmdk.Item>
                ))}
              </Cmdk.Group>

              <Cmdk.Group heading="导航">
                <Cmdk.Item
                  value="forum 论坛 agent discussion 打开全局 Agent 论坛 /forum"
                  onSelect={() => {
                    useAppStore.getState().setViewMode("forum");
                    close();
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <MessageSquareText size={12} style={{ color: "var(--signal)" }} />
                    <span className="font-medium">打开全局 Agent 论坛</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /forum
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="terminal 终端 pty shell 新建独立终端标签页 /terminal"
                  onSelect={() => {
                    close();
                    onRunSlashCommand("/terminal");
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <TerminalIcon size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">新建独立终端标签页</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /terminal
                  </span>
                </Cmdk.Item>
              </Cmdk.Group>

              <Cmdk.Group heading="工作台面板">
                {(
                  [
                    ["overview", "概览 · 模型 / 目标 / 待办"],
                    ["decisions", "审批中心 · 待决定队列"],
                    ["files", "文件工作台 · 多标签 / CSV 表格 / 图表"],
                    ["diff", "Diff 对比 · Unified & Split"],
                    ["jobs", "后台作业 / 产物预览 / 定时任务"],
                    ["web", "交接 Handoff / 网络抓取与引用"],
                    ["memory", "打开记忆面板 (Memory)"],
                    ["ports", "打开端口转发 (Ports)"],
                    ...(typeof window !== "undefined" && window.praxisDesktop?.supportsNativeBrowser
                      ? ([["browser", "内置浏览器 (Native Browser)"]] as const)
                      : []),
                    ["trace", "打开执行轨迹 (Trace)"],
                    ["scripts", "项目脚本与角色包 (Scripts)"],
                  ] as const
                ).map(([tab, label]) => (
                  <Cmdk.Item
                    key={tab}
                    value={`panel workbench ${tab} ${label}`}
                    onSelect={() => {
                      openRightTab(tab);
                      close();
                    }}
                  >
                    <span>{label}</span>
                    <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {tab}
                    </span>
                  </Cmdk.Item>
                ))}
              </Cmdk.Group>

              <Cmdk.Group heading="效率工作流与工具">
                <Cmdk.Item
                  value="advisor committee 请顾问 专家会诊 second opinion /advisor /committee"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-advisor"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Users size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">请顾问 / 专家会诊 (Advisor / Committee)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /advisor
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="handoff 交接并直开新会话 启动新 agent /handoff-open"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-handoff"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Share2 size={12} style={{ color: "var(--signal)" }} />
                    <span className="font-medium">交接并直开新会话 (Handoff)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /handoff-open
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="distill wizard 沉淀为技能 模板 skill prompt app /distill-wizard"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-distill"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Wand2 size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">沉淀为技能 / 模板 (Distill Wizard)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /distill-wizard
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="push send im feishu lark webhook forum 推送到飞书 IM"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-send-im"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <MessageSquareShare size={12} style={{ color: "var(--signal)" }} />
                    <span className="font-medium">推送到飞书 / IM</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    send-im
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="scripts profiles 项目脚本 角色包 /scripts"
                  onSelect={() => {
                    openRightTab("scripts");
                    close();
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Play size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">项目脚本与角色包 (Scripts)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /scripts
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="split pane 切换双栏分屏 工作台分屏 /split"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:toggle-split"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Columns2 size={12} style={{ color: "var(--signal)" }} />
                    <span className="font-medium">切换双栏分屏 (Split Pane)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /split
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="prompt apps 模板 参数化工作流 /prompts"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-prompts"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Blocks size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">打开 Prompt 模板 (Prompt Apps)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /prompts
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="arena 双模型并排对比 split compare model"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-arena"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Columns2 size={12} style={{ color: "var(--signal)" }} />
                    <span className="font-medium">双模型并排对比 (Arena)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    arena
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="pinned apps 微应用中心 micro apps"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-pinned-apps"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <AppWindow size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">微应用中心 (Pinned Apps)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    apps
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="automations schedule cron 定时 自动化 周期任务"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-automations"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Clock size={12} style={{ color: "var(--signal)" }} />
                    <span className="font-medium">打开定时与自动化中心 (Automations / 周期任务)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    automations
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="digest memory 提取当前会话记忆 /digest"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:trigger-memory-digest"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <BookOpen size={12} style={{ color: "var(--signal)" }} />
                    <span className="font-medium">提取当前会话记忆 (Digest)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /digest
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="shortcuts cheatsheet 快捷键速查 ?"
                  onSelect={() => {
                    close();
                    window.dispatchEvent(new CustomEvent("praxis:open-shortcuts"));
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Keyboard size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">快捷键速查 (?)</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    ?
                  </span>
                </Cmdk.Item>
              </Cmdk.Group>

              <Cmdk.Group heading="系统与设置">
                <Cmdk.Item
                  value="chat wide width standard 切换对话宽体模式 标准宽度"
                  onSelect={() => {
                    const next = !chatWide;
                    toggleChatWide();
                    pushToast("info", next ? "已切换为宽体模式" : "已切换为标准宽度");
                    close();
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <ChevronsLeftRight size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">
                      {chatWide ? "切换为标准宽度" : "切换为宽体模式"}
                    </span>
                  </span>
                  <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                    {chatWide ? "当前：宽体模式" : "当前：标准宽度"}
                  </span>
                </Cmdk.Item>
                <Cmdk.Item
                  value="settings provider account auth quota failover model"
                  onSelect={() => {
                    useAppStore.getState().openStatusTab("auth");
                  }}
                >
                  <span className="inline-flex items-center gap-2">
                    <Settings size={12} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">Provider、账户与配额设置</span>
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    /auth
                  </span>
                </Cmdk.Item>
              </Cmdk.Group>
            </Cmdk.List>
          </Cmdk>
        </div>
      </div>
    );
  }

  // ============================================================================
  // 2. Full FTS5 History & Forum Search Modal (Scope, Sort, Match Highlight, Pagination)
  // ============================================================================
  if (activeModal === "search") {
    const shortWorkspaceName = (ws: string) => {
      const parts = ws.replace(/\/+$/, "").split("/");
      return parts[parts.length - 1] || ws;
    };

    const visibleForumHits = searchScope === "session" ? [] : forumHits;
    const visibleSessionHits = searchScope === "forum" ? [] : searchHits;

    return (
      <ModalShell title="搜索历史、记忆与论坛" onClose={close} wide>
        <div className="space-y-2 border-b p-3" style={{ borderColor: "var(--border-subtle)" }}>
          <div className="flex gap-2">
            <div className="relative flex-1">
              <Search
                size={14}
                className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                autoFocus
                ref={searchInput}
                value={searchQuery}
                onChange={(e) => {
                  setSearchQuery(e.target.value);
                  resetSearchResults();
                }}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing) return;
                  if (e.key === "Escape" && searchQuery) {
                    e.preventDefault();
                    e.stopPropagation();
                    setSearchQuery("");
                    resetSearchResults();
                  }
                  if (e.key === "Enter") void runSearch(false);
                }}
                placeholder={searchScope === "all" ? "关键词或全局消息 ID" : '关键词、"短语"、-排除词、contains:子串、since:7d'}
                className="w-full rounded-md border py-1.5 pl-8 pr-3 text-sm"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
            </div>
            <button
              type="button"
              disabled={searching}
              onClick={() => void runSearch(false)}
              className="inline-flex items-center gap-1 rounded-md px-3.5 py-1.5 text-xs font-medium"
              style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
            >
              {searching && <Loader2 size={12} className="animate-spin" />}
              <span>搜索</span>
            </button>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <div className="flex flex-wrap items-center gap-1">
              {(
                [
                  ["all", "全部"],
                  ["project", "当前项目"],
                  ["session", "当前会话"],
                  ["forum", "论坛 / 收藏"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  disabled={unavailable(id)}
                  onClick={() => {
                    resetSearchResults();
                    setSearchScope(id);
                    if (searchQuery.trim()) {
                      void runSearch(false, id);
                    }
                  }}
                  className="rounded border px-2 py-0.5 text-[11px] disabled:opacity-50"
                  style={{
                    borderColor: searchScope === id ? "var(--signal)" : "var(--border-subtle)",
                    background: searchScope === id ? "var(--signal-soft)" : "transparent",
                    color: searchScope === id ? "var(--signal)" : "var(--text-secondary)",
                  }}
                >
                  {label}
                </button>
              ))}
              {searchScope === "project" && <label className="inline-flex items-center gap-1 text-xs">
                <input type="checkbox" checked={excludeBots} onChange={e => { setExcludeBots(e.target.checked); resetSearchResults(); }} />排除 Bot 对话
              </label>}
              {searchScope !== "forum" && (
                <>
                  <span className="mx-1" style={{ color: "var(--border-strong)" }}>
                    |
                  </span>
                  {Object.entries(historyKinds).map(([k,label]) => {
                    const active = searchKinds.includes(k);
                    return (
                      <button
                        key={k}
                        type="button"
                        onClick={() => {
                          setSearchKinds((prev) =>
                            active ? prev.filter((x) => x !== k) : [...prev, k],
                          );
                          resetSearchResults();
                        }}
                        className="rounded border px-2 py-0.5 text-[11px]"
                        style={{
                          borderColor: active ? "var(--accent)" : "var(--border-subtle)",
                          background: active ? "var(--accent-soft)" : "transparent",
                          color: active ? "var(--accent)" : "var(--text-secondary)",
                        }}
                      >
                        {label}
                      </button>
                    );
                  })}
                </>
              )}
            </div>

            {searchScope !== "forum" && (
              <div className="flex items-center gap-1 text-[11px]">
                <span style={{ color: "var(--text-muted)" }}>排序:</span>
                {(
                  [
                    ["relevance", "相关性"],
                    ["recent", "最新"],
                  ] as const
                ).map(([id, label]) => (
                  <button
                    key={id}
                    type="button"
                    onClick={() => {
                      if (id === searchSort) return;
                      setSearchSort(id);
                      resetSearchResults();
                    }}
                    className="rounded px-2 py-0.5"
                    style={{
                      background: searchSort === id ? "var(--bg-active)" : "transparent",
                      color: searchSort === id ? "var(--text-primary)" : "var(--text-secondary)",
                    }}
                  >
                    {label}
                  </button>
                ))}
              </div>
            )}
          </div>
        </div>

        <div className="divide-y p-2 text-xs" style={{ borderColor: "var(--border-subtle)" }}>
          {reference ? (
            <div className="space-y-2 p-2">
              <p className="break-all text-[var(--text-muted)]">{reference.source.label} · {reference.event.at} · #{reference.event.seq}</p>
              <div className="max-h-[45vh] overflow-y-auto whitespace-pre-wrap break-words text-sm">{reference.text || "此消息没有文字"}</div>
              <button type="button" className="rounded bg-[var(--accent-soft)] px-3 py-2 text-[var(--accent)]" onClick={() => {
                if (reference.source.client.getInitInfo() !== reference.auth ||
                    !showConnectedSession(reference.source, reference.session_id)) {
                  pushToast("error", "来源主机已断开");
                  return;
                }
                close();
                void reference.source.sync.jumpWithinSession(reference.session_id, reference.event.seq);
              }}>打开原消息</button>
            </div>
          ) : !memoryHits.length && visibleForumHits.length === 0 && visibleSessionHits.length === 0 ? (
            <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
              {searching ? "正在搜索…" : submittedSearchQuery ? "没有找到匹配内容" : "输入关键词搜索历史、当前工作区与全局记忆、论坛和收藏。选择事件类型后可直接搜索。"}
            </div>
          ) : (
            <>
              {memoryHits.length > 0 && <section className="space-y-1 pb-2">
                <h3 className="px-2 py-1 text-[11px] font-semibold text-[var(--text-muted)]">相关记忆 · {memoryHits.length}</h3>
                {memoryHits.map(m => <details key={m.id} className="rounded px-2 py-1.5 open:bg-[var(--bg-hover)]">
                  <summary className="cursor-pointer break-words font-medium text-[var(--accent)]">
                    {m.title} <span className="text-[var(--text-muted)]">· {m.scope === "project" ? "项目" : "全局"}</span>
                  </summary>
                  <p className="my-2 whitespace-pre-wrap break-words leading-relaxed">{m.content}</p>
                  {m.source_session_id && <button type="button" className="mr-4 text-[var(--signal)]" onClick={() => {
                    close(); selectSession(m.source_session_id!);
                  }}>打开来源会话</button>}
                  <button type="button" className="text-[var(--signal)]" onClick={() => { close(); openRightTab("memory"); }}>管理记忆</button>
                </details>)}
              </section>}
              {visibleForumHits.length > 0 && (
                <div className="space-y-1 pb-2">
                  <div
                    className="flex items-center justify-between px-2 py-1 text-[11px] font-semibold"
                    style={{ color: "var(--text-muted)" }}
                  >
                    <span>
                      论坛与收藏命中 (
                      {forumTotal > visibleForumHits.length
                        ? `${visibleForumHits.length} / ${forumTotal}`
                        : visibleForumHits.length}
                      )
                    </span>
                  </div>
                  {visibleForumHits.map((post) => {
                    const isFavorite = post.category === "favorites";
                    const snippet = post.matched_reply_excerpt || post.excerpt;
                    const tags = post.tags ?? [];
                    return (
                      <button
                        key={`forum-${post.id}`}
                        type="button"
                        onClick={() => {
                          close();
                          openForumPost(post.id, post.matched_reply_id ?? undefined);
                        }}
                        className="block w-full rounded p-2.5 text-left hover:bg-[var(--bg-hover)]"
                      >
                        <div className="mb-1 flex flex-wrap items-center gap-1.5 text-[11px]">
                          {isFavorite ? (
                            <span
                              className="inline-flex shrink-0 items-center gap-0.5 rounded px-1.5 py-0.2 text-[10px] font-medium"
                              style={{
                                background: "var(--signal-soft)",
                                color: "var(--signal)",
                              }}
                            >
                              <Star size={9} fill="currentColor" />
                              <span>收藏</span>
                            </span>
                          ) : (
                            <span
                              className="inline-flex shrink-0 items-center gap-0.5 rounded px-1.5 py-0.2 text-[10px] font-medium"
                              style={{
                                background: "var(--accent-soft)",
                                color: "var(--accent)",
                              }}
                            >
                              <MessageSquareText size={9} />
                              <span>论坛</span>
                            </span>
                          )}
                          <span
                            className="min-w-0 flex-1 truncate font-semibold"
                            style={{ color: "var(--text-primary)" }}
                          >
                            {post.title}
                          </span>
                          {post.workspace && (
                            <span
                              className="mono shrink-0 rounded px-1.5 py-0.2 text-[10px]"
                              style={{
                                background: "var(--bg-elevated)",
                                color: "var(--text-muted)",
                              }}
                              title={post.workspace}
                            >
                              {shortWorkspaceName(post.workspace)}
                            </span>
                          )}
                        </div>
                        {tags.length > 0 && (
                          <div className="mb-1 flex flex-wrap gap-1">
                            {tags.slice(0, 4).map((t) => (
                              <span
                                key={t}
                                className="rounded px-1.5 py-0.2 text-[10px]"
                                style={{
                                  background: "var(--bg-elevated)",
                                  color: "var(--text-muted)",
                                }}
                              >
                                #{t}
                              </span>
                            ))}
                          </div>
                        )}
                        {snippet && (
                          <div
                            className="line-clamp-2 whitespace-pre-wrap break-words leading-relaxed"
                            style={{ color: "var(--text-secondary)" }}
                          >
                            {post.matched_reply_excerpt && (
                              <span
                                className="mr-1.5 inline-block rounded px-1 py-0.2 text-[10px] font-medium"
                                style={{
                                  background: "var(--accent-soft)",
                                  color: "var(--accent)",
                                }}
                              >
                                命中回复
                              </span>
                            )}
                            {snippet}
                          </div>
                        )}
                      </button>
                    );
                  })}
                  {searchScope === "forum" &&
                    forumTotal > visibleForumHits.length &&
                    submittedSearchQuery.length > 0 &&
                    searchQuery.trim() === submittedSearchQuery && (
                    <div className="p-2 text-center">
                      <button
                        type="button"
                        disabled={searching}
                        onClick={() => void runSearch(true)}
                        className="rounded border px-3 py-1 text-xs hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                      >
                        {searching ? "加载中..." : "加载更多论坛结果"}
                      </button>
                    </div>
                  )}
                </div>
              )}

              {visibleSessionHits.length > 0 && (
                <div className={visibleForumHits.length > 0 ? "pt-2" : ""}>
                  {(visibleForumHits.length > 0 || memoryHits.length > 0) && (
                    <div
                      className="px-2 py-1 text-[11px] font-semibold"
                      style={{ color: "var(--text-muted)" }}
                    >
                      会话历史命中 ({visibleSessionHits.length})
                    </div>
                  )}
                  {visibleSessionHits.map((hit) => (
                    <div key={`${hit.session_id}-${hit.seq}-${hit.cursor}`}>
                    <button
                      type="button"
                      onClick={() => {
                        close();
                        onJumpToSeq(hit.session_id, hit.seq);
                      }}
                      className="block w-full rounded p-2.5 text-left hover:bg-[var(--bg-hover)]"
                    >
                      <div className="mb-1 flex items-center justify-between gap-2 text-[11px]">
                        <span
                          className="min-w-0 flex-1 truncate font-semibold"
                          style={{ color: "var(--accent)" }}
                        >
                          {hit.name || hit.session_id.slice(0, 8)} · {historyKinds[hit.kind] || hit.kind}
                        </span>
                        <span
                          className="mono tabular shrink-0 text-[10px] sm:text-[11px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          #{hit.seq} · {hit.at.slice(0, 19).replace("T", " ")}
                        </span>
                      </div>
                      <div
                        className="line-clamp-3 whitespace-pre-wrap break-words leading-relaxed"
                        style={{ color: "var(--text-primary)" }}
                      >
                        {renderHighlightedSnippet(hit.snippet, hit.match_ranges)}
                      </div>
                    </button>
                    {hit.kind !== "title" && <CopyMessageId sessionId={hit.session_id} seq={hit.seq}
                      className="float-right px-2 py-1 text-xs text-[var(--accent)] hover:underline" />}
                    <HistoryEvidence hit={hit} jump={seq => {
                      close();
                      onJumpToSeq(hit.session_id, seq);
                    }} />
                    </div>
                  ))}
                  {searchNextBefore !== null && searchQuery.trim() === submittedSearchQuery && (
                    <div className="p-2 text-center">
                      <button
                        type="button"
                        disabled={searching}
                        onClick={() => void runSearch(true)}
                        className="rounded border px-3 py-1 text-xs hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                      >
                        {searching ? "加载中..." : "加载更多结果"}
                      </button>
                    </div>
                  )}
                </div>
              )}
            </>
          )}
        </div>
      </ModalShell>
    );
  }

  // ============================================================================
  // 3. New ACP Session Modal
  // ============================================================================
  if (activeModal === "new-acp") {
    const profiles = profilesData?.profiles ?? [];
    const targetWs = acpWorkspace || acpWorkspaces[0] || "";
    const shortDir = (path: string) => {
      const parts = path.replace(/\/+$/, "").split("/");
      return parts[parts.length - 1] || path;
    };
    const createAcp = async (profileName: string) => {
      if (creatingAcpProfile !== null) return;
      if (!targetWs) {
        pushToast("warn", "没有可用工作区");
        return;
      }
      setCreatingAcpProfile(profileName);
      try {
        const branch = useWorktree && worktreeBranch.trim() ? worktreeBranch.trim() : undefined;
        const res = await rpc.call("session/create", {
          workspace: targetWs,
          backend: "acp",
          profile: profileName,
          worktree: useWorktree || undefined,
          branch,
        });
        selectSession(res.session_id, {
          workspace: res.workspace || targetWs,
        });
        void queryClient.invalidateQueries({ queryKey: ["sessions"] });
        if (useWorktree) {
          void queryClient.invalidateQueries({ queryKey: ["workspaces"] });
        }
        close();
        pushToast(
          "ok",
          useWorktree
            ? `已创建隔离 Worktree ACP 会话 [${profileName}]${branch ? ` (${branch})` : ""}`
            : `已创建 ACP 会话 [${profileName}]`,
        );
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        setCreatingAcpProfile(null);
      }
    };

    return (
      <ModalShell title="新建外部 ACP Agent 会话" onClose={close}>
        <div className="space-y-2.5 p-3 text-xs">
          <div className="space-y-1">
            <label className="block text-[11px] font-medium" style={{ color: "var(--text-secondary)" }}>
              目标工作区
            </label>
            {acpWorkspaces.length > 0 ? (
              <select
                value={targetWs}
                onChange={(e) => setAcpWorkspace(e.target.value)}
                className="w-full rounded-md border px-2 py-1.5 text-xs"
                style={{
                  background: "var(--bg-input)",
                  borderColor: "var(--border-default)",
                  color: "var(--text-primary)",
                }}
              >
                {acpWorkspaces.map((ws) => (
                  <option key={ws} value={ws}>
                    {shortDir(ws)} — {ws}
                  </option>
                ))}
              </select>
            ) : (
              <div className="mono break-all text-[11px]" style={{ color: "var(--text-muted)" }}>
                未找到可用工作区
              </div>
            )}
          </div>
          <div
            className="space-y-1.5 rounded-md border p-2"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
          >
            <label className="inline-flex cursor-pointer items-center gap-1.5 font-medium">
              <input
                type="checkbox"
                checked={useWorktree}
                onChange={(e) => setUseWorktree(e.target.checked)}
              />
              <GitBranch size={12} style={{ color: "var(--accent)" }} />
              <span>隔离 Worktree 分支</span>
            </label>
            {useWorktree && (
              <input
                value={worktreeBranch}
                onChange={(e) => setWorktreeBranch(e.target.value)}
                placeholder="分支名（可选，留空自动生成 praxis/...）"
                className="mono w-full rounded border px-2 py-1 text-xs"
                style={{
                  background: "var(--bg-input)",
                  borderColor: "var(--border-default)",
                  color: "var(--text-primary)",
                }}
              />
            )}
          </div>
          {profiles.length === 0 ? (
            <div className="rounded border p-4 text-center" style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}>
              尚未在 <code className="mono">config.toml</code> 中配置{" "}
              <code className="mono">[agents.profiles.&lt;name&gt;]</code>。
            </div>
          ) : (
            profiles.map((p) => {
              const isBusy = creatingAcpProfile !== null;
              const isCreatingThis = creatingAcpProfile === p.id;
              return (
                <button
                  key={p.id}
                  type="button"
                  disabled={isBusy}
                  onClick={() => void createAcp(p.id)}
                  className="flex w-full items-center justify-between gap-2 rounded-md border p-3 text-left hover:bg-[var(--bg-hover)] disabled:cursor-not-allowed disabled:opacity-50"
                  style={{ borderColor: "var(--border-default)" }}
                >
                  <div className="flex min-w-0 flex-1 items-center gap-2">
                    <Bot size={16} className="shrink-0" style={{ color: "var(--accent)" }} />
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-semibold">{p.name || p.id}</div>
                      <div className="mono truncate text-[11px]" style={{ color: "var(--text-muted)" }}>
                        {p.id} · {p.command}
                      </div>
                    </div>
                  </div>
                  <span
                    className="inline-flex shrink-0 items-center gap-1 rounded px-2 py-0.5 text-[11px]"
                    style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                  >
                    {isCreatingThis && <Loader2 size={11} className="animate-spin" />}
                    <span>{isCreatingThis ? "创建中..." : "启动"}</span>
                  </span>
                </button>
              );
            })
          )}
        </div>
      </ModalShell>
    );
  }

  // ============================================================================
  // 4. Outline & Rewind Modal (Filter + Fork Before/After + Rewind to Composer)
  // ============================================================================
  if (activeModal === "outline") {
    if (!activeSessionId) {
      return (
        <ModalShell title="会话回复大纲与回溯 (/outline · /rewind)" onClose={close}>
          <div className="p-6 text-center text-xs" style={{ color: "var(--text-muted)" }}>
            当前未选中会话，请先选择一个会话再查看回复大纲。
          </div>
        </ModalShell>
      );
    }

    const forkAtTurn = async (turnId: string, boundary: "before" | "after", rewind = false) => {
      if (isActiveAcp) {
        pushToast("warn", "ACP 会话不支持从历史位置分叉");
        return;
      }
      const sourceWorkspace =
        activeSessionWorkspace || selectedWorkspace || defaultWorkspace || undefined;
      try {
        const res = await rpc.call("session/fork", {
          session_id: activeSessionId,
          workspace: sourceWorkspace,
          turn_id: turnId,
          boundary,
        });
        selectSession(res.session_id, {
          workspace: res.workspace || sourceWorkspace,
        });
        void queryClient.invalidateQueries({ queryKey: ["sessions"] });
        if (rewind) {
          const backendDraft = res.draft?.content;
          if (backendDraft) {
            setDraftText(res.session_id, backendDraft);
          } else {
            // Fallback to local events if backend returned no draft
            const evs = useAppStore.getState().sessions[activeSessionId]?.events ?? [];
            const userEv = evs.find((e) => e.turn_id === turnId && e.kind === "user_message");
            const p = (userEv?.payload ?? {}) as Record<string, unknown>;
            const promptText = String(p.content ?? p.text ?? "");
            if (promptText) setDraftText(res.session_id, promptText);
          }
        }
        close();
        pushToast(
          "ok",
          rewind
            ? `已回溯到回合 ${turnId} 之前，原提问已填入输入框`
            : `已从回合 ${turnId} ${boundary === "before" ? "之前" : "之后"}分叉新会话`,
        );
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      }
    };

    return (
      <ModalShell title="会话回复大纲与回溯 (/outline · /rewind)" onClose={close} wide>
        <div className="space-y-2 border-b p-2.5" style={{ borderColor: "var(--border-subtle)" }}>
          <input
            autoFocus
            value={outlineFilter}
            onChange={(e) => setOutlineFilter(e.target.value)}
            placeholder="过滤回复内容、回合 ID 或事件序号..."
            className="w-full rounded-md border px-2.5 py-1.5 text-xs"
            style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
          />
          {isActiveAcp && (
            <div
              className="rounded-md border px-2.5 py-1.5 text-[11px]"
              style={{
                borderColor: "var(--warn)",
                background: "var(--warn-soft)",
                color: "var(--warn)",
              }}
            >
              ACP 不支持从历史位置分叉或回溯。支持分叉的 Agent 可用 /fork 从当前进度继续。
            </div>
          )}
        </div>
        <div className="divide-y p-2 text-xs" style={{ borderColor: "var(--border-subtle)" }}>
          {filteredOutline.length === 0 ? (
            <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
              本会话暂无匹配的已完成回复。
            </div>
          ) : (
            filteredOutline.map((ev) => {
              const p = (ev.payload ?? {}) as Record<string, unknown>;
              const text = String(p.text ?? "").trim();
              return (
                <div
                  key={ev.seq}
                  className="flex items-start justify-between gap-2 rounded p-2.5 hover:bg-[var(--bg-hover)]"
                >
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onJumpToSeq(activeSessionId, ev.seq);
                    }}
                    className="min-w-0 flex-1 text-left"
                  >
                    <div className="mono mb-0.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
                      #{ev.seq} · turn {ev.turn_id}
                    </div>
                    <div className="line-clamp-2 whitespace-pre-wrap">{text || "(空回复)"}</div>
                  </button>
                  {!isActiveAcp && (
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        onClick={() => void forkAtTurn(ev.turn_id, "before", true)}
                        className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-elevated)]"
                        style={{ borderColor: "var(--border-default)", color: "var(--signal)" }}
                        title="回溯到该回合前并还原原提问"
                      >
                        <RotateCcw size={11} />
                        回溯
                      </button>
                      <button
                        type="button"
                        onClick={() => void forkAtTurn(ev.turn_id, "after", false)}
                        className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-elevated)]"
                        style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                        title="在此回复之后分叉新会话"
                      >
                        <GitFork size={11} />
                        分叉
                      </button>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      </ModalShell>
    );
  }

  // ============================================================================
  // 4b. Session Recap Modal (/recap)
  // ============================================================================
  if ((activeModal as string) === "recap") {
    const entries: string[] = Array.isArray(recapData)
      ? recapData
          .map((item) => {
            if (typeof item === "string") return item;
            if (item && typeof item === "object" && typeof (item as Record<string, unknown>).text === "string") {
              return String((item as Record<string, unknown>).text);
            }
            return "";
          })
          .filter(Boolean)
      : recapData && typeof recapData === "object" && typeof (recapData as Record<string, unknown>).summary === "string"
        ? [String((recapData as Record<string, unknown>).summary)]
        : [];
    const joinedRecap = entries.join("\n\n");

    return (
      <ModalShell title="会话阶段回顾 (/recap)" onClose={close} wide>
        {!activeSessionId ? (
          <div className="p-6 text-center text-xs" style={{ color: "var(--text-muted)" }}>
            当前未选中会话，无法生成阶段回顾。
          </div>
        ) : (
          <div className="space-y-3 p-3.5 text-xs">
            <div className="flex items-center justify-end gap-1.5">
              <button
                type="button"
                onClick={() => void refetchRecap()}
                className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)" }}
              >
                <RefreshCw size={11} className={recapFetching ? "animate-spin" : ""} />
                刷新
              </button>
              {joinedRecap && (
                <button
                  type="button"
                  onClick={() => {
                    void copyText(joinedRecap).then((ok) => {
                      if (ok) pushToast("ok", "已复制回顾内容");
                      else pushToast("warn", "无法写入剪贴板");
                    });
                  }}
                  className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                >
                  <Copy size={11} />
                  复制
                </button>
              )}
            </div>
            {recapFetching && entries.length === 0 ? (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                正在生成阶段回顾...
              </div>
            ) : entries.length === 0 ? (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                暂无可回顾的阶段记录。
              </div>
            ) : (
              <div className="space-y-2.5">
                {entries.map((entryText, idx) => (
                  <div
                    key={idx}
                    className="space-y-1.5 rounded-md border p-3"
                    style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                  >
                    {entryText.split("\n").map((line, li) => {
                      const trimmed = line.trim();
                      if (!trimmed) return null;
                      const sepIdx = trimmed.indexOf(" · ");
                      if (sepIdx > 0) {
                        const head = trimmed.slice(0, sepIdx);
                        const body = trimmed.slice(sepIdx + 3);
                        return (
                          <div key={li} className="flex items-start gap-2 leading-relaxed">
                            <span
                              className="mono shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium"
                              style={{ background: "var(--bg-elevated)", color: "var(--accent)" }}
                            >
                              {head}
                            </span>
                            <span className="min-w-0 flex-1 whitespace-pre-wrap break-words">
                              {body}
                            </span>
                          </div>
                        );
                      }
                      return (
                        <div
                          key={li}
                          className={li === 0 ? "mono font-semibold" : "whitespace-pre-wrap break-words"}
                          style={{ color: li === 0 ? "var(--text-primary)" : "var(--text-secondary)" }}
                        >
                          {trimmed}
                        </div>
                      );
                    })}
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </ModalShell>
    );
  }

  // ============================================================================
  // 5. Structured Observability Modal (Daemon / Doctor / MCP / Skills / Config / Auth / Logs)
  // ============================================================================
  if (activeModal === "status") {
    const statusTabs: Array<{ id: StatusModalTab; label: string }> = [
      { id: "daemon", label: "Daemon" },
      { id: "doctor", label: "Doctor" },
      { id: "mcp", label: "MCP" },
      { id: "skills", label: "Skills" },
      { id: "config", label: "配置" },
      { id: "auth", label: "Provider & 账户" },
      { id: "logs", label: "日志" },
    ];

    const stopDaemon = async () => {
      setConfirmStopDaemon(false);
      try {
        await rpc.call("daemon/stop", {});
        pushToast("warn", "已发送 Daemon 停止请求");
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      }
    };

    const ds = daemonStatus;
    const doctorChecks = (doctorData as { checks?: Array<Record<string, unknown>> } | undefined)?.checks;
    const mcpServers = (mcpData as { servers?: Array<Record<string, unknown>> } | undefined)?.servers;
    const skillsList = (skillsData as { skills?: Array<Record<string, unknown>> } | undefined)?.skills;

    return (
      <ModalShell title="系统状态、诊断、配置与日志" onClose={close} wide>
        <div
          className="flex flex-wrap items-center justify-between gap-2 border-b px-3 py-2 text-xs"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex flex-wrap gap-1">
            {statusTabs.map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => {
                  setConfirmStopDaemon(false);
                  setStatusTab(t.id);
                }}
                className="rounded px-2.5 py-1 font-medium"
                style={{
                  background: statusTab === t.id ? "var(--accent-soft)" : "transparent",
                  color: statusTab === t.id ? "var(--accent)" : "var(--text-secondary)",
                }}
              >
                {t.label}
              </button>
            ))}
          </div>
          {statusTab === "daemon" && (
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => void refetchDaemon()}
                className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)" }}
              >
                <RefreshCw size={11} />
                刷新
              </button>
              {allowDaemonStop &&
                (confirmStopDaemon ? (
                  <>
                    <button
                      type="button"
                      onClick={() => void stopDaemon()}
                      className="inline-flex items-center gap-1 rounded px-2 py-1 font-medium"
                      style={{ background: "var(--danger)", color: "var(--text-inverse)" }}
                    >
                      <Power size={11} />
                      确认停止 Daemon?
                    </button>
                    <button
                      type="button"
                      onClick={() => setConfirmStopDaemon(false)}
                      className="rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                    >
                      取消
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    onClick={() => setConfirmStopDaemon(true)}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--danger-soft)]"
                    style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
                  >
                    <Power size={11} />
                    停止 Daemon
                  </button>
                ))}
            </div>
          )}
        </div>

        <div className="p-3.5 text-xs">
          {statusTab === "daemon" && (
            <div>
              {ds ? (
                <DaemonStatusView ds={ds} onNotify={pushToast} />
              ) : (
                <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                  加载 Daemon 状态中...
                </div>
              )}
            </div>
          )}

          {statusTab === "doctor" && (
            <div className="space-y-2">
              <div className="flex justify-end">
                <button
                  type="button"
                  onClick={() => void refetchDoctor()}
                  className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)" }}
                >
                  <RefreshCw size={11} />
                  重新诊断
                </button>
              </div>
              {Array.isArray(doctorChecks) ? (
                <div className="space-y-1.5">
                  {doctorChecks.map((c, idx) => {
                    const status = String(c.status ?? c.level ?? "ok").toLowerCase();
                    const isErr = status === "error" || status === "fail";
                    const isWarn = status === "warn" || status === "warning";
                    return (
                      <div
                        key={idx}
                        className="flex items-start gap-2 rounded-md border p-2.5"
                        style={{
                          borderColor: isErr
                            ? "var(--danger)"
                            : isWarn
                              ? "var(--warn)"
                              : "var(--border-subtle)",
                          background: "var(--bg-canvas)",
                        }}
                      >
                        {isErr || isWarn ? (
                          <AlertTriangle
                            size={14}
                            className="mt-0.5 shrink-0"
                            style={{ color: isErr ? "var(--danger)" : "var(--warn)" }}
                          />
                        ) : (
                          <CheckCircle2
                            size={14}
                            className="mt-0.5 shrink-0"
                            style={{ color: "var(--ok)" }}
                          />
                        )}
                        <div className="min-w-0 flex-1">
                          <div className="font-medium">{String(c.name ?? c.check ?? `Check #${idx + 1}`)}</div>
                          {Boolean(c.message || c.detail) && (
                            <div className="mt-0.5 whitespace-pre-wrap" style={{ color: "var(--text-secondary)" }}>
                              {String(c.message ?? c.detail)}
                            </div>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              ) : (
                <pre
                  className="mono max-h-[55dvh] overflow-auto whitespace-pre-wrap rounded border p-3 text-[11px]"
                  style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
                >
                  {JSON.stringify(doctorData, null, 2) ?? "运行诊断中..."}
                </pre>
              )}
            </div>
          )}

          {statusTab === "mcp" && (
            <div className="space-y-2">
              {Array.isArray(mcpServers) && mcpServers.length > 0 ? (
                <McpBrowser
                  key={effectiveWorkspace}
                  workspace={effectiveWorkspace}
                  servers={mcpServers}
                />
              ) : (
                <pre
                  className="mono max-h-[55dvh] overflow-auto whitespace-pre-wrap rounded border p-3 text-[11px]"
                  style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
                >
                  {JSON.stringify(mcpData, null, 2) ?? "加载中..."}
                </pre>
              )}
            </div>
          )}

          {statusTab === "skills" && (
            <div className="space-y-2">
              {Array.isArray(skillsList) && skillsList.length > 0 ? (
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  {skillsList.map((sk, idx) => (
                    <div
                      key={idx}
                      className="rounded-md border p-2.5"
                      style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="inline-flex items-center gap-1.5 font-semibold" style={{ color: "var(--accent)" }}>
                          <Sparkles size={12} />
                          {String(sk.name ?? `skill-${idx}`)}
                        </span>
                        {Boolean(sk.source || sk.scope) && (
                          <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                            {String(sk.source ?? sk.scope)}
                          </span>
                        )}
                      </div>
                      {Boolean(sk.description) && (
                        <div className="mt-1 line-clamp-3 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                          {String(sk.description)}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              ) : (
                <pre
                  className="mono max-h-[55dvh] overflow-auto whitespace-pre-wrap rounded border p-3 text-[11px]"
                  style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
                >
                  {JSON.stringify(skillsData, null, 2) ?? "加载中..."}
                </pre>
              )}
            </div>
          )}

          {statusTab === "config" && (
            <div className="max-h-[58dvh] overflow-auto">
              {defaults.data ? <GlobalDefaults workspace={effectiveWorkspace} defaults={defaults.data} />
                : <p role="status">{defaults.error?.message ?? "正在读取全局配置…"}</p>}
              <details className="mt-4 border-t border-[var(--border-subtle)] pt-3">
                <summary className="mb-2 cursor-pointer text-sm font-medium">查看生效配置与来源</summary>
                <ConfigSettings config={configData} />
              </details>
              <details className="mt-3">
                <summary className="mb-2 cursor-pointer text-sm font-medium">查看配置 JSON</summary>
                <pre
                  className="mono m-0 whitespace-pre-wrap rounded border p-3 text-[11px] leading-relaxed"
                  style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
                >
                  {JSON.stringify(configData, null, 2) ?? "加载配置中..."}
                </pre>
              </details>
            </div>
          )}

          {statusTab === "auth" && (() => {
            const rawConfig = configData as Record<string, unknown> | undefined;
            const fields = rawConfig?.fields as
              | Record<string, { value?: unknown; source?: string }>
              | undefined;
            const defaultModelName = String(fields?.["model.name"]?.value ?? "");
            const defaultProvider = String(fields?.["model.provider"]?.value ?? "");
            const defaultEffort = String(fields?.["model.effort"]?.value ?? "");
            const sessionModel = String(
              (activeSessionShow as Record<string, unknown> | undefined)?.model ?? "",
            );
            const displayModel = sessionModel || defaultModelName;
            const failoverModels = defaults.data?.fallback ?? [];
            const quotas = authData?.quotas ?? [];

            const switchActiveAccount = async (providerId: string, accountName: string) => {
              const key = `use:${providerId}:${accountName}`;
              setAuthBusyKey(key);
              try {
                await authActionRpc.call("auth/use", {
                  provider: providerId,
                  account: accountName,
                });
                await refetchAuth();
                pushToast("ok", `已切换 ${providerId} 活跃账户为 ${accountName}`);
              } catch (err) {
                pushToast(
                  "error",
                  `切换账户失败: ${err instanceof Error ? err.message : String(err)}`,
                );
              } finally {
                setAuthBusyKey(null);
              }
            };

            const logoutAccount = async (providerId: string, accountName?: string | null) => {
              const key = `logout:${providerId}:${accountName ?? ""}`;
              setConfirmLogoutKey(null);
              setAuthBusyKey(key);
              try {
                await authActionRpc.call("auth/logout", {
                  provider: providerId,
                  account: accountName ?? undefined,
                });
                await refetchAuth();
                pushToast(
                  "ok",
                  accountName
                    ? `已登出 ${providerId} (${accountName})`
                    : `已登出 ${providerId}`,
                );
              } catch (err) {
                pushToast(
                  "error",
                  `登出失败: ${err instanceof Error ? err.message : String(err)}`,
                );
              } finally {
                setAuthBusyKey(null);
              }
            };

            return (
              <div className="space-y-3">
                {/* Model & Failover Chain */}
                <div
                  className="space-y-2 rounded-md border p-3"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="flex-1 font-semibold">模型与容灾链</span>
                    <button type="button" className="text-[var(--accent)]" onClick={() => setStatusTab("config")}>编辑默认模型</button>
                    <button
                      type="button"
                      onClick={() => void refetchAuth()}
                      className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-default)" }}
                    >
                      <RefreshCw size={11} className={authFetching ? "animate-spin" : ""} />
                      刷新
                    </button>
                  </div>
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    <div
                      className="rounded border p-2"
                      style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
                    >
                      <div className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                        {sessionModel ? "当前会话模型" : "全局默认模型"}
                      </div>
                      <div className="mono mt-0.5 truncate font-semibold" style={{ color: "var(--accent)" }}>
                        {displayModel || "未指定"}
                      </div>
                      {(defaultProvider || defaultEffort) && (
                        <div className="mono mt-0.5 text-[10px]" style={{ color: "var(--text-muted)" }}>
                          {[defaultProvider, defaultEffort].filter(Boolean).join(" · ")}
                        </div>
                      )}
                      {sessionModel && defaultModelName && sessionModel !== defaultModelName && (
                        <div className="mono mt-0.5 text-[10px]" style={{ color: "var(--text-muted)" }}>
                          全局默认: {defaultModelName}
                        </div>
                      )}
                    </div>
                    <div
                      className="rounded border p-2"
                      style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
                    >
                      <div className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                        备用模型顺序
                      </div>
                      {failoverModels.length > 0 ? (
                        <div className="mt-1 flex flex-wrap items-center gap-1">
                          {failoverModels.map((m, idx) => (
                            <React.Fragment key={`${m}-${idx}`}>
                              {idx > 0 && (
                                <ArrowRight size={10} style={{ color: "var(--text-muted)" }} />
                              )}
                              <span
                                className="mono rounded border px-1.5 py-0.5 text-[10px]"
                                style={{
                                  borderColor: "var(--border-default)",
                                  color: "var(--text-primary)",
                                }}
                              >
                                {m}
                              </span>
                            </React.Fragment>
                          ))}
                        </div>
                      ) : (
                        <div className="mt-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
                          未配置备用模型
                        </div>
                      )}
                    </div>
                  </div>
                </div>

                {/* Providers, Named Accounts & Quotas */}
                {(authData?.providers ?? []).length > 0 ? (
                  <div className="space-y-2">
                    {authData!.providers.map((p) => {
                      const accounts = p.accounts ?? [];
                      const providerQuotas = quotas.filter(
                        (q) => q.provider === p.id && !q.account,
                      );
                      const logoutProviderKey = `logout:${p.id}:`;

                      return (
                        <div
                          key={p.id}
                          className="space-y-2 rounded-md border p-3"
                          style={{
                            borderColor: p.logged_in ? "var(--border-default)" : "var(--border-subtle)",
                            background: "var(--bg-canvas)",
                          }}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex min-w-0 items-center gap-2">
                              <KeyRound
                                size={14}
                                className="shrink-0"
                                style={{ color: p.logged_in ? "var(--ok)" : "var(--text-muted)" }}
                              />
                              <div className="min-w-0">
                                <div className="flex items-center gap-1.5 font-semibold">
                                  <span>{p.label || p.id}</span>
                                  <span
                                    className="mono rounded px-1 py-0.2 text-[10px] font-normal"
                                    style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                                  >
                                    {p.id}
                                  </span>
                                </div>
                                {accounts.length === 0 && p.account_id && (
                                  <div className="mono truncate text-[11px]" style={{ color: "var(--text-muted)" }}>
                                    {p.account_id}
                                  </div>
                                )}
                              </div>
                            </div>
                            <div className="flex shrink-0 items-center gap-1.5">
                              <span
                                className="rounded px-2 py-0.5 text-[11px] font-medium"
                                style={{
                                  background: p.logged_in ? "var(--ok-soft)" : "var(--bg-elevated)",
                                  color: p.logged_in ? "var(--ok)" : "var(--text-muted)",
                                }}
                              >
                                {p.logged_in ? "已登录" : "未登录"}
                              </span>
                              {p.logged_in && accounts.length === 0 && (
                                confirmLogoutKey === logoutProviderKey ? (
                                  <>
                                    <button
                                      type="button"
                                      disabled={authBusyKey === logoutProviderKey}
                                      onClick={() => void logoutAccount(p.id, null)}
                                      className="rounded px-2 py-0.5 text-[11px] font-medium"
                                      style={{ background: "var(--danger)", color: "var(--text-inverse)" }}
                                    >
                                      确认登出?
                                    </button>
                                    <button
                                      type="button"
                                      onClick={() => setConfirmLogoutKey(null)}
                                      className="rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                                    >
                                      取消
                                    </button>
                                  </>
                                ) : (
                                  <button
                                    type="button"
                                    onClick={() => setConfirmLogoutKey(logoutProviderKey)}
                                    className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--danger-soft)]"
                                    style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
                                  >
                                    登出
                                  </button>
                                )
                              )}
                            </div>
                          </div>

                          {providerQuotas.map((q, qi) => (
                            <QuotaBars key={`pq-${qi}`} snapshot={q} />
                          ))}

                          {accounts.length > 0 && (
                            <div
                              className="space-y-1.5 border-t pt-2"
                              style={{ borderColor: "var(--border-subtle)" }}
                            >
                              {accounts.map((acct, ai) => {
                                const acctName = acct.name || "default";
                                const useKey = `use:${p.id}:${acctName}`;
                                const logoutKey = `logout:${p.id}:${acctName}`;
                                const acctQuotas = quotas.filter(
                                  (q) =>
                                    q.provider === p.id &&
                                    (q.account === acct.name ||
                                      (!q.account && acct.active && providerQuotas.length === 0)),
                                );

                                return (
                                  <div
                                    key={`${acctName}-${ai}`}
                                    className="rounded border p-2"
                                    style={{
                                      borderColor: acct.active
                                        ? "var(--accent-border)"
                                        : "var(--border-subtle)",
                                      background: "var(--bg-surface)",
                                    }}
                                  >
                                    <div className="flex items-center justify-between gap-2">
                                      <div className="min-w-0">
                                        <div className="flex items-center gap-1.5">
                                          <span className="mono font-medium">{acctName}</span>
                                          {acct.active && (
                                            <span
                                              className="rounded px-1.5 py-0.2 text-[10px] font-medium"
                                              style={{
                                                background: "var(--accent-soft)",
                                                color: "var(--accent)",
                                              }}
                                            >
                                              当前活跃
                                            </span>
                                          )}
                                        </div>
                                        {acct.account_id && (
                                          <div
                                            className="mono truncate text-[10px]"
                                            style={{ color: "var(--text-muted)" }}
                                          >
                                            {acct.account_id}
                                          </div>
                                        )}
                                      </div>
                                      <div className="flex shrink-0 items-center gap-1">
                                        {!acct.active && acct.name && (
                                          <button
                                            type="button"
                                            disabled={authBusyKey === useKey}
                                            onClick={() => void switchActiveAccount(p.id, acct.name!)}
                                            className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                                            style={{
                                              borderColor: "var(--accent-border)",
                                              color: "var(--accent)",
                                            }}
                                          >
                                            {authBusyKey === useKey ? "切换中..." : "设为活跃"}
                                          </button>
                                        )}
                                        {confirmLogoutKey === logoutKey ? (
                                          <>
                                            <button
                                              type="button"
                                              disabled={authBusyKey === logoutKey}
                                              onClick={() => void logoutAccount(p.id, acct.name)}
                                              className="rounded px-2 py-0.5 text-[11px] font-medium"
                                              style={{
                                                background: "var(--danger)",
                                                color: "var(--text-inverse)",
                                              }}
                                            >
                                              确认登出?
                                            </button>
                                            <button
                                              type="button"
                                              onClick={() => setConfirmLogoutKey(null)}
                                              className="rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                                              style={{
                                                borderColor: "var(--border-subtle)",
                                                color: "var(--text-muted)",
                                              }}
                                            >
                                              取消
                                            </button>
                                          </>
                                        ) : (
                                          <button
                                            type="button"
                                            onClick={() => setConfirmLogoutKey(logoutKey)}
                                            className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--danger-soft)]"
                                            style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
                                          >
                                            登出
                                          </button>
                                        )}
                                      </div>
                                    </div>
                                    {acctQuotas.map((q, qi) => (
                                      <QuotaBars key={`aq-${qi}`} snapshot={q} />
                                    ))}
                                  </div>
                                );
                              })}
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                ) : (
                  <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                    加载认证状态中...
                  </div>
                )}
              </div>
            );
          })()}

          {statusTab === "logs" && (
            <div className="space-y-2">
              <div className="flex flex-wrap items-center gap-1.5">
                <select
                  value={logLevel}
                  onChange={(e) => setLogLevel(e.target.value)}
                  className="rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                >
                  <option value="">全部级别</option>
                  <option value="error">ERROR</option>
                  <option value="warn">WARN</option>
                  <option value="info">INFO</option>
                  <option value="debug">DEBUG</option>
                </select>
                <input
                  value={logGrep}
                  onChange={(e) => setLogGrep(e.target.value)}
                  placeholder="包含关键词 (grep)..."
                  className="min-w-[140px] flex-1 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
                <input
                  value={logExclude}
                  onChange={(e) => setLogExclude(e.target.value)}
                  placeholder="排除关键词..."
                  className="min-w-[120px] flex-1 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
                <select
                  value={logLines}
                  onChange={(e) => setLogLines(Number(e.target.value))}
                  className="tabular rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                >
                  <option value={100}>100 行</option>
                  <option value={200}>200 行</option>
                  <option value={500}>500 行</option>
                  <option value={1000}>1000 行</option>
                </select>
                <label className="inline-flex cursor-pointer items-center gap-1 text-[11px]">
                  <input
                    type="checkbox"
                    checked={logStderr}
                    onChange={(e) => setLogStderr(e.target.checked)}
                  />
                  <span>stderr</span>
                </label>
                <button
                  type="button"
                  onClick={() => void refetchLogs()}
                  className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)" }}
                >
                  <RefreshCw size={11} className={logsFetching ? "animate-spin" : ""} />
                  刷新
                </button>
              </div>
              <div
                className="mono max-h-[54dvh] overflow-auto rounded border p-2.5 text-[11px] leading-5"
                style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
              >
                {(logsData?.lines ?? []).length === 0 ? (
                  <div style={{ color: "var(--text-muted)" }}>暂无匹配日志</div>
                ) : (
                  (logsData?.lines ?? []).map((line, i) => {
                    const color = /\bERROR\b/.test(line)
                      ? "var(--danger)"
                      : /\bWARN\b/.test(line)
                        ? "var(--warn)"
                        : /\bDEBUG\b|\bTRACE\b/.test(line)
                          ? "var(--text-muted)"
                          : "var(--text-primary)";
                    return (
                      <div key={i} className="whitespace-pre-wrap break-all" style={{ color }}>
                        {line}
                      </div>
                    );
                  })
                )}
              </div>
            </div>
          )}
        </div>
      </ModalShell>
    );
  }

  // ============================================================================
  // 6. Help Modal
  // ============================================================================
  return (
    <ModalShell title="快捷键与命令帮助" onClose={close} wide>
      <div className="space-y-4 p-4 text-xs">
        <div>
          <div className="mb-1.5 flex items-center gap-1.5 font-semibold">
            <Wrench size={13} style={{ color: "var(--signal)" }} />
            <span>全局快捷键</span>
          </div>
          <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
            {[
              ["Cmd/Ctrl + K", "命令面板（命令 / 会话 / 和色主题 / 详细层次）"],
              ["Cmd/Ctrl + Shift + F", "全局历史搜索 (/search)"],
              ["Cmd/Ctrl + B", "收起/展开左侧会话栏"],
              ["Cmd/Ctrl + \\", "收起/展开右侧工作台"],
              ["Ctrl + O", "循环切换时间线详细层次（5 档预设）"],
              ["Ctrl + G", "切换多会话看板 (/board)"],
              ["Alt + 1..9", "快速切换顶部会话标签页"],
              ["↑ / ↓ (空输入框)", "翻阅历史发送记录"],
              ["Escape", "关闭当前弹窗"],
            ].map(([k, desc]) => (
              <div
                key={k}
                className="flex items-center justify-between gap-2 rounded border px-2.5 py-1.5"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
              >
                <span className="mono shrink-0 font-medium" style={{ color: "var(--accent)" }}>
                  {k}
                </span>
                <span className="text-right" style={{ color: "var(--text-secondary)" }}>
                  {desc}
                </span>
              </div>
            ))}
          </div>
        </div>
        <div>
          <div className="mb-1.5 flex items-center gap-1.5 font-semibold">
            <Activity size={13} style={{ color: "var(--accent)" }} />
            <span>全部斜杠命令（与 TUI 对齐）</span>
          </div>
          <div className="grid max-h-[45dvh] grid-cols-1 gap-x-4 gap-y-1 overflow-y-auto overscroll-contain sm:grid-cols-2">
            {SLASH_COMMANDS.map((c) => (
              <div
                key={c.name}
                className="flex flex-col gap-0.5 border-b py-1.5 sm:flex-row sm:items-center sm:justify-between sm:gap-2 sm:py-1"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <span className="mono break-all" style={{ color: "var(--accent)" }}>
                  {c.usage}
                </span>
                <span className="text-[11px] sm:truncate sm:text-right sm:text-xs" style={{ color: "var(--text-secondary)" }}>
                  {c.desc}
                </span>
              </div>
            ))}
          </div>
        </div>
      </div>
    </ModalShell>
  );
};

function McpBrowser({ workspace, servers }: {
  workspace?: string;
  servers: Array<Record<string, unknown>>;
}) {
  const [filter, setFilter] = useState("");
  const query = filter.trim().toLowerCase();
  return (
    <div className="space-y-2">
      <input
        className="w-full rounded border bg-transparent p-2"
        placeholder="筛选服务、工具名或描述"
        value={filter}
        onChange={(event) => setFilter(event.target.value)}
      />
      {servers.map((server) => (
        <McpServerTools
          key={String(server.name)}
          name={String(server.name)}
          state={server.enabled === false ? "已禁用" : String(server.transport ?? server.state ?? "configured")}
          workspace={workspace}
          query={query}
        />
      ))}
    </div>
  );
}

function McpServerTools({ name, state, workspace, query }: {
  name: string;
  state: string;
  workspace?: string;
  query: string;
}) {
  const pushToast = useAppStore((s) => s.pushToast);
  const tools = useQuery({
    queryKey: ["mcp-tools", workspace, name],
    queryFn: () => rpc.call("mcp/tools", { workspace: workspace!, server: name }) as Promise<McpTool[]>,
    enabled: false,
    retry: false,
  });
  const matches = tools.data?.filter((tool) =>
    name.toLowerCase().includes(query) ||
    tool.name.toLowerCase().includes(query) ||
    tool.description?.toLowerCase().includes(query)
  );


  return (
    <div className="rounded-md border p-2.5" style={{ borderColor: "var(--border-subtle)" }}>
      <div className="flex items-center gap-2">
        <Server size={13} />
        <strong>{name}</strong>
        <span className="mono text-[10px]">{state}</span>
        <button
          className="ml-auto rounded border px-2 py-1"
          disabled={!workspace || state === "已禁用" || tools.isFetching}
          onClick={() => void tools.refetch()}
        >
          {tools.isFetching ? "加载中…" : tools.data ? "刷新工具" : "加载工具"}
        </button>
      </div>
      {tools.error && <p role="alert">{String(tools.error)}</p>}
      {matches?.length === 0 && <p>{query ? "无匹配工具" : "暂无工具"}</p>}
      {matches?.map((tool) => {
        const schema = tool.inputSchema as { required?: string[]; properties?: Record<string, { type?: string; minimum?: number; enum?: unknown[]; default?: unknown }> };
        const args = Object.fromEntries((schema.required ?? []).map((key) => {
          const p = schema.properties?.[key];
          const value = p?.default ?? p?.enum?.[0] ?? (
            p?.type === "integer" || p?.type === "number" ? p.minimum ?? 1 :
            p?.type === "boolean" ? false : p?.type === "array" ? [] : p?.type === "object" ? {} : "..."
          );
          return [key, value];
        }));
        const example = `import json\nawait praxis.mcp.call(${JSON.stringify(name)}, ${JSON.stringify(tool.name)}, **json.loads(${JSON.stringify(JSON.stringify(args))}))`;
        return (
          <details key={tool.name} className="mt-2">
            <summary className="cursor-pointer mono">{tool.name}</summary>
            <p className="whitespace-pre-wrap">{tool.description}</p>
            <pre className="mono overflow-auto text-[11px]">{JSON.stringify(schema, null, 2)}</pre>
            <code className="break-all">{example}</code>
            <button
              className="ml-2 rounded border px-2"
              onClick={async () => {
                if (await copyText(example)) pushToast("ok", "已复制调用示例");
                else pushToast("warn", "无法写入剪贴板");
              }}
            >
              复制
            </button>
          </details>
        );
      })}
    </div>
  );
}
