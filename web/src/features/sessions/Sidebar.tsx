import React, { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useShallow } from "zustand/react/shallow";
import {
  Archive,
  ArchiveRestore,
  Bot,
  ChevronDown,
  ChevronRight,
  FolderGit2,
  FolderOpen,
  GitBranch,
  GitFork,
  LayoutGrid,
  MessageSquareText,
  PanelLeftClose,
  Pencil,
  Pin,
  Plus,
  Search,
  Terminal as TerminalIcon,
  Trash2,
} from "lucide-react";
import { rpc } from "../../rpc/client";
import type { SessionSummary } from "../../rpc/types.generated";
import { useAppStore, type SidebarSessionFilter } from "../../stores/app";
import { HankoMark } from "../../components/HankoMark";

function shortDir(path: string): string {
  const parts = path.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] || path;
}

function sessionLabel(s: SessionSummary): string {
  return s.name || s.title || "（空会话）";
}

function formatCost(cost: number | null | undefined): string {
  if (cost === null || cost === undefined || cost <= 0) return "";
  return cost < 0.01 ? `$${cost.toFixed(4)}` : `$${cost.toFixed(2)}`;
}

function parseLiveMeta(encoded: string | undefined): {
  busy: boolean;
  blocked: { reason: string; category: string | null } | null | undefined;
} {
  if (!encoded) return { busy: false, blocked: undefined };
  const sep1 = encoded.indexOf("|");
  const sep2 = sep1 >= 0 ? encoded.indexOf("|", sep1 + 1) : -1;
  if (sep1 < 0 || sep2 < 0) return { busy: false, blocked: undefined };
  const busy = encoded.slice(0, sep1) === "1";
  const blkPart = encoded.slice(sep2 + 1);
  if (blkPart === "n") return { busy, blocked: null };
  if (blkPart.startsWith("b:")) {
    const rest = blkPart.slice(2);
    const nul = rest.indexOf("\0");
    if (nul >= 0) {
      const category = rest.slice(0, nul) || null;
      const reason = rest.slice(nul + 1);
      return { busy, blocked: { reason, category } };
    }
    return { busy, blocked: { reason: rest, category: null } };
  }
  return { busy, blocked: undefined };
}

export const Sidebar: React.FC = () => {
  const queryClient = useQueryClient();
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const sidebarFilter = useAppStore((s) => s.sidebarFilter);
  const pinnedSessions = useAppStore((s) => s.pinnedSessions);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const remoteHost = useAppStore((s) => s.remoteHost);
  const decisions = useAppStore((s) => s.decisions);
  // Subscribe only to primitive busy|model|blocked strings so 60Hz streaming deltas never re-render Sidebar.
  const liveMetaEncoded = useAppStore(
    useShallow((s) => {
      const out: Record<string, string> = {};
      for (const [sid, ls] of Object.entries(s.sessions)) {
        const blk =
          ls.blocked === undefined
            ? "u"
            : ls.blocked === null
              ? "n"
              : `b:${ls.blocked.category ?? ""}\0${ls.blocked.reason}`;
        out[sid] = `${ls.busy ? 1 : 0}|${ls.model ?? ""}|${blk}`;
      }
      return out;
    }),
  );
  const selectSession = useAppStore((s) => s.selectSession);
  const openTerminalTab = useAppStore((s) => s.openTerminalTab);
  const setSelectedWorkspace = useAppStore((s) => s.setSelectedWorkspace);
  const setSidebarFilter = useAppStore((s) => s.setSidebarFilter);
  const togglePinnedSession = useAppStore((s) => s.togglePinnedSession);
  const setActiveModal = useAppStore((s) => s.setActiveModal);
  const openNewAcpModal = useAppStore((s) => s.openNewAcpModal);
  const viewMode = useAppStore((s) => s.viewMode);
  const forumUnreadCount = useAppStore((s) => s.forumUnreadCount);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const setSidebarOpen = useAppStore((s) => s.setSidebarOpen);
  const pushToast = useAppStore((s) => s.pushToast);
  const localDesktop =
    typeof window !== "undefined" && window.praxisDesktop?.profileKind === "local"
      ? window.praxisDesktop
      : undefined;

  const [filter, setFilter] = useState("");
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({});
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameText, setRenameText] = useState("");
  const [creating, setCreating] = useState(false);
  const [newMenuOpen, setNewMenuOpen] = useState(false);
  const [createWorkspace, setCreateWorkspace] = useState("");
  const [worktreeOpen, setWorktreeOpen] = useState(false);
  const [worktreeBranch, setWorktreeBranch] = useState("");
  const newMenuRef = useRef<HTMLDivElement | null>(null);
  const worktreeInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!worktreeOpen) return;
    if (typeof window !== "undefined" && window.matchMedia("(pointer: coarse)").matches) return;
    requestAnimationFrame(() => worktreeInputRef.current?.focus());
  }, [worktreeOpen]);

  useEffect(() => {
    if (!newMenuOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (newMenuRef.current && !newMenuRef.current.contains(e.target as Node)) {
        setNewMenuOpen(false);
        setWorktreeOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setNewMenuOpen(false);
        setWorktreeOpen(false);
      }
    };
    window.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [newMenuOpen]);

  const { data: workspacesData } = useQuery({
    queryKey: ["workspaces"],
    queryFn: () => rpc.call("workspace/list", {}),
  });

  const { data: sessionsData, isLoading } = useQuery({
    queryKey: ["sessions", "with-archived"],
    queryFn: () => rpc.call("sessions/list", { all: true, include_archived: true }),
  });

  const { data: profilesData } = useQuery({
    queryKey: ["profiles"],
    queryFn: () => rpc.call("agents/profiles", {}),
  });

  const allSessions = sessionsData?.sessions ?? [];
  const workspaces = useMemo(() => {
    const set = new Set<string>(workspacesData?.workspaces ?? []);
    if (defaultWorkspace) set.add(defaultWorkspace);
    if (selectedWorkspace) set.add(selectedWorkspace);
    for (const s of allSessions) {
      if (s.project) set.add(s.project);
    }
    return Array.from(set);
  }, [workspacesData, defaultWorkspace, selectedWorkspace, allSessions]);

  const activeSessionSummary = useMemo(
    () => (activeSessionId ? allSessions.find((s) => s.session_id === activeSessionId) : undefined),
    [allSessions, activeSessionId],
  );
  const defaultTargetWorkspace =
    selectedWorkspace ||
    activeSessionSummary?.project ||
    activeSessionSummary?.workspace ||
    defaultWorkspace ||
    workspaces[0] ||
    "";

  useEffect(() => {
    if (!newMenuOpen) {
      setCreateWorkspace("");
      return;
    }
    setCreateWorkspace((cur) =>
      cur && workspaces.includes(cur) ? cur : defaultTargetWorkspace,
    );
  }, [newMenuOpen, defaultTargetWorkspace, workspaces]);

  const waitingBySession = useMemo(() => {
    const map = new Map<string, number>();
    for (const d of Object.values(decisions)) {
      map.set(d.session_id, (map.get(d.session_id) ?? 0) + 1);
    }
    return map;
  }, [decisions]);

  const pinnedSet = useMemo(() => new Set(pinnedSessions), [pinnedSessions]);

  const {
    pinnedRoots,
    pinnedChildrenByParent,
    grouped,
    activeCount,
    pinnedCount,
    archivedCount,
    totalBaseCount,
  } = useMemo(() => {
    const q = filter.trim().toLowerCase();
    const baseFiltered = allSessions.filter((s) => {
      if (selectedWorkspace && s.project !== selectedWorkspace && s.workspace !== selectedWorkspace) {
        return false;
      }
      if (!q) return true;
      return (
        sessionLabel(s).toLowerCase().includes(q) ||
        s.session_id.toLowerCase().includes(q) ||
        s.workspace.toLowerCase().includes(q) ||
        (s.backend_profile ?? "").toLowerCase().includes(q)
      );
    });

    const unarchivedBase = baseFiltered.filter((s) => !s.archived_at);
    const archivedBase = baseFiltered.filter((s) => Boolean(s.archived_at));

    const isActiveSession = (s: SessionSummary): boolean => {
      const live = parseLiveMeta(liveMetaEncoded[s.session_id]);
      const blocked = live.blocked !== undefined ? live.blocked : (s.blocked ?? null);
      return (
        s.state !== "idle" ||
        live.busy ||
        s.waiting ||
        (waitingBySession.get(s.session_id) ?? 0) > 0 ||
        s.pending > 0 ||
        s.unread_count > 0 ||
        Boolean(blocked)
      );
    };

    const byId = new Map<string, SessionSummary>();
    for (const s of unarchivedBase) byId.set(s.session_id, s);

    const activeIds = new Set<string>();
    let activeDirectCount = 0;
    let pinnedDirectCount = 0;
    for (const s of unarchivedBase) {
      if (pinnedSet.has(s.session_id)) pinnedDirectCount += 1;
      if (isActiveSession(s)) {
        activeDirectCount += 1;
        activeIds.add(s.session_id);
        let parentId = s.parent;
        while (parentId && byId.has(parentId) && !activeIds.has(parentId)) {
          activeIds.add(parentId);
          parentId = byId.get(parentId)?.parent;
        }
      }
    }

    const visible =
      sidebarFilter === "archived"
        ? archivedBase
        : sidebarFilter === "active"
          ? unarchivedBase.filter((s) => activeIds.has(s.session_id))
          : sidebarFilter === "pinned"
            ? unarchivedBase.filter((s) => pinnedSet.has(s.session_id))
            : unarchivedBase;

    const visibleIds = new Set(visible.map((s) => s.session_id));
    const pinnedRootsList: SessionSummary[] = [];
    const pinnedChildren = new Map<string, SessionSummary[]>();
    const pinnedHandled = new Set<string>();

    if (sidebarFilter !== "archived") {
      const pinnedVisible = visible
        .filter((s) => pinnedSet.has(s.session_id))
        .sort((a, b) => pinnedSessions.indexOf(a.session_id) - pinnedSessions.indexOf(b.session_id));

      for (const s of pinnedVisible) {
        pinnedRootsList.push(s);
        pinnedHandled.add(s.session_id);
      }

      // Attach descendants of pinned roots into the pinned tree so they stay nested and non-duplicated.
      const attachChildren = (parentId: string) => {
        for (const s of visible) {
          if (s.parent === parentId && !pinnedHandled.has(s.session_id)) {
            pinnedHandled.add(s.session_id);
            const list = pinnedChildren.get(parentId) ?? [];
            list.push(s);
            pinnedChildren.set(parentId, list);
            attachChildren(s.session_id);
          }
        }
      };
      for (const root of pinnedRootsList) {
        attachChildren(root.session_id);
      }
    }

    const byProject = new Map<
      string,
      { roots: SessionSummary[]; childrenByParent: Map<string, SessionSummary[]> }
    >();

    for (const s of visible) {
      if (pinnedHandled.has(s.session_id)) continue;
      const proj = s.project || s.workspace;
      let bucket = byProject.get(proj);
      if (!bucket) {
        bucket = { roots: [], childrenByParent: new Map() };
        byProject.set(proj, bucket);
      }
      if (
        sidebarFilter !== "archived" &&
        s.parent &&
        visibleIds.has(s.parent) &&
        !pinnedHandled.has(s.parent)
      ) {
        const list = bucket.childrenByParent.get(s.parent) ?? [];
        list.push(s);
        bucket.childrenByParent.set(s.parent, list);
      } else {
        bucket.roots.push(s);
      }
    }

    return {
      pinnedRoots: pinnedRootsList,
      pinnedChildrenByParent: pinnedChildren,
      grouped: Array.from(byProject.entries()),
      activeCount: activeDirectCount,
      pinnedCount: pinnedDirectCount,
      archivedCount: archivedBase.length,
      totalBaseCount: unarchivedBase.length,
    };
  }, [
    allSessions,
    selectedWorkspace,
    filter,
    sidebarFilter,
    liveMetaEncoded,
    waitingBySession,
    pinnedSet,
    pinnedSessions,
  ]);

  const handlePickLocalDirectory = async () => {
    if (!localDesktop) return;
    try {
      const dir = await localDesktop.pickDirectory();
      if (!dir) return;
      const trustRes = await rpc.call("workspace/trust", { workspace: dir });
      if (trustRes.trust !== "trusted") {
        const msg =
          trustRes.trust === "changed"
            ? `工作区配置已变更，是否重新信任该项目目录？\n${dir}`
            : `是否信任该项目目录以加载项目级配置与工具？\n${dir}`;
        if (window.confirm(msg)) {
          await rpc.call("workspace/trust", { workspace: dir, set: true });
        }
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["workspaces"] }),
        queryClient.invalidateQueries({ queryKey: ["trust"] }),
      ]);
      setSelectedWorkspace(dir);
    } catch (err) {
      pushToast("error", `选择目录失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const createNewSession = async (opts?: {
    workspace?: string;
    worktree?: boolean;
    branch?: string;
  }) => {
    const ws = opts?.workspace || defaultTargetWorkspace;
    if (!ws) {
      pushToast(
        "warn",
        remoteHost
          ? "没有可用工作区，可在启动时传入 --workspace <远程路径>，或在远端执行 praxis trust allow"
          : "没有可用工作区，请先用 praxis trust allow 信任目录",
      );
      return;
    }
    setCreating(true);
    try {
      const isWorktree = Boolean(opts?.worktree);
      const trimmedBranch = opts?.branch?.trim() || undefined;
      const created = await (
        rpc as unknown as {
          call: (
            method: "session/create",
            params: { workspace: string; worktree?: boolean; branch?: string },
          ) => Promise<{
            session_id: string;
            model: string;
            effort: string;
            name: string;
            backend: string;
            backend_profile?: string | null;
            workspace?: string;
            branch?: string;
          }>;
        }
      ).call(
        "session/create",
        isWorktree
          ? { workspace: ws, worktree: true, branch: trimmedBranch }
          : { workspace: ws },
      );
      selectSession(created.session_id);
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      if (isWorktree) {
        void queryClient.invalidateQueries({ queryKey: ["workspaces"] });
        pushToast(
          "ok",
          created.branch
            ? `已创建 Git Worktree 会话 (${created.branch})`
            : "已创建 Git Worktree 会话",
        );
      }
      setNewMenuOpen(false);
      setWorktreeOpen(false);
      setWorktreeBranch("");
      if (window.innerWidth < 768) setSidebarOpen(false);
    } catch (err) {
      pushToast("error", `创建会话失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setCreating(false);
    }
  };

  const createStandaloneTerminal = async (wsOverride?: string) => {
    const ws = wsOverride || defaultTargetWorkspace;
    if (!ws) {
      pushToast(
        "warn",
        remoteHost
          ? "没有可用工作区，可在启动时传入 --workspace <远程路径>，或在远端执行 praxis trust allow"
          : "没有可用工作区，请先用 praxis trust allow 信任目录",
      );
      return;
    }
    setCreating(true);
    try {
      const info = await rpc.call("terminal/create", {
        workspace: ws,
        cols: 120,
        rows: 32,
      });
      const cleanShell = info.shell.replace(/\/+$/, "").split("/").pop() || info.shell || "shell";
      openTerminalTab({
        id: info.terminal_id,
        title: info.title || cleanShell,
        workspace: info.workspace,
      });
      setNewMenuOpen(false);
      setWorktreeOpen(false);
      if (window.innerWidth < 768) setSidebarOpen(false);
    } catch (err) {
      pushToast("error", `创建终端失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setCreating(false);
    }
  };

  const commitRename = async (sessionId: string) => {
    const trimmed = renameText.trim();
    setRenamingId(null);
    if (!trimmed) return;
    try {
      await rpc.call("session/name", { session_id: sessionId, name: trimmed });
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
    } catch (err) {
      pushToast("error", `重命名失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const discardSession = async (sessionId: string) => {
    try {
      const res = await rpc.call("session/discard", { session_id: sessionId });
      if (res.discarded) {
        useAppStore.getState().closeTab(sessionId);
        void queryClient.invalidateQueries({ queryKey: ["sessions"] });
        pushToast("ok", "已清理空会话");
      } else {
        pushToast("info", "该会话已有记录或正在运行，无法丢弃");
      }
    } catch (err) {
      pushToast("error", `清理失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const forkSession = async (sessionId: string) => {
    try {
      const res = await rpc.call("session/fork", { session_id: sessionId });
      selectSession(res.session_id);
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast("ok", "已分叉出新会话");
    } catch (err) {
      pushToast("error", `分叉失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const archiveSession = async (sessionId: string, archived: boolean) => {
    try {
      await rpc.call("session/archive", { session_id: sessionId, archived });
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      if (archived) {
        const state = useAppStore.getState();
        if (state.activeSessionId === sessionId || state.openTabs.includes(sessionId)) {
          state.closeTab(sessionId);
        }
      }
      pushToast("info", archived ? "已归档会话" : "已取消归档");
    } catch (err) {
      pushToast(
        "error",
        `${archived ? "归档" : "取消归档"}失败: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  };

  const renderSessionRow = (
    s: SessionSummary,
    depth: number,
    childrenByParent: Map<string, SessionSummary[]>,
    showWorkspaceBadge = false,
  ) => {
    const kids = childrenByParent.get(s.session_id) ?? [];
    const hasWaitingDescendant = kids.some(
      (k) => k.waiting || (waitingBySession.get(k.session_id) ?? 0) > 0,
    );
    const expanded = Boolean(expandedParents[s.session_id]) || hasWaitingDescendant;
    const isActive = s.session_id === activeSessionId;
    const isPinned = pinnedSet.has(s.session_id);
    const isArchived = Boolean(s.archived_at);
    const isAcp = s.backend === "acp";
    const isWaiting = s.waiting || (waitingBySession.get(s.session_id) ?? 0) > 0;
    const live = parseLiveMeta(liveMetaEncoded[s.session_id]);
    const blocked = live.blocked !== undefined ? live.blocked : (s.blocked ?? null);
    const isRunning = s.state !== "idle" || live.busy;
    const cost = formatCost(s.own_cost_usd);

    return (
      <div key={s.session_id}>
        <div
          className="group flex items-center gap-1.5 rounded-md px-2 py-1.5 text-left text-xs"
          style={{
            paddingLeft: `${8 + depth * 14}px`,
            background: isActive ? "var(--bg-active)" : "transparent",
            color: isActive ? "var(--text-primary)" : "var(--text-secondary)",
            opacity: isArchived && !isActive ? 0.82 : 1,
          }}
        >
          {kids.length > 0 ? (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                setExpandedParents((m) => ({ ...m, [s.session_id]: !expanded }));
              }}
              className="inline-flex min-h-8 min-w-8 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
              aria-label="展开子会话"
            >
              {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
            </button>
          ) : (
            <span className="inline-block w-4 shrink-0" />
          )}

          {renamingId === s.session_id ? (
            <input
              autoFocus
              value={renameText}
              onChange={(e) => setRenameText(e.target.value)}
              onBlur={() => void commitRename(s.session_id)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void commitRename(s.session_id);
                if (e.key === "Escape") {
                  e.preventDefault();
                  e.stopPropagation();
                  setRenamingId(null);
                }
              }}
              className="w-full rounded border px-1.5 py-0.5 text-xs"
              style={{
                background: "var(--bg-input)",
                borderColor: "var(--accent)",
                color: "var(--text-primary)",
              }}
            />
          ) : (
            <button
              type="button"
              onClick={() => {
                selectSession(s.session_id);
                if (window.innerWidth < 768) setSidebarOpen(false);
              }}
              className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
            >
              <span
                className="inline-block h-1.5 w-1.5 shrink-0 rounded-full"
                style={{
                  background: isArchived
                    ? "var(--text-muted)"
                    : blocked
                      ? "var(--danger)"
                      : isWaiting
                        ? "var(--warn)"
                        : s.failed
                          ? "var(--danger)"
                          : isRunning
                            ? "var(--accent)"
                            : "var(--border-strong)",
                }}
              />
              <span
                className="truncate font-medium"
                style={{ color: isArchived && !isActive ? "var(--text-secondary)" : "var(--text-primary)" }}
              >
                {sessionLabel(s)}
              </span>
              {showWorkspaceBadge && !selectedWorkspace && (s.project || s.workspace) && (
                <span
                  className="shrink-0 rounded px-1 text-[10px]"
                  style={{
                    background: "var(--bg-elevated)",
                    color: "var(--text-muted)",
                  }}
                  title={s.project || s.workspace}
                >
                  {shortDir(s.project || s.workspace)}
                </span>
              )}
              {isAcp && (
                <span
                  className="mono shrink-0 rounded px-1 py-0.2 text-[10px]"
                  style={{
                    background: "var(--accent-soft)",
                    color: "var(--accent)",
                  }}
                >
                  acp:{s.backend_profile || "agent"}
                </span>
              )}
              {s.workspace !== s.project && (
                <GitBranch size={11} className="shrink-0" style={{ color: "var(--text-muted)" }} />
              )}
            </button>
          )}

          <div className="flex shrink-0 items-center gap-1">
            {blocked && (
              <span
                className="rounded px-1 text-[10px] font-medium"
                style={{ background: "var(--danger-soft)", color: "var(--danger)" }}
                title={blocked.category ? `[${blocked.category}] ${blocked.reason}` : blocked.reason}
              >
                阻塞
              </span>
            )}
            {isWaiting && (
              <span
                className="rounded px-1 text-[10px] font-medium"
                style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
              >
                审批
              </span>
            )}
            {s.pending > 0 && (
              <span
                className="tabular rounded px-1 text-[10px]"
                style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                title={`${s.pending} 条待交付`}
              >
                Q{s.pending}
              </span>
            )}
            {s.unread_count > 0 && !isActive && (
              <span
                className="tabular rounded-full px-1.5 text-[10px] font-medium"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                {s.unread_count}
              </span>
            )}
            {cost && (
              <span
                className={`tabular text-[10px] ${
                  isActive
                    ? "hidden"
                    : "hidden group-hover:hidden [@media(hover:none)]:hidden sm:inline"
                }`}
                style={{ color: "var(--text-muted)" }}
              >
                {cost}
              </span>
            )}
            <div
              className={`${
                isActive
                  ? "flex"
                  : "hidden group-hover:flex group-focus-within:flex [@media(hover:none)]:flex"
              } items-center gap-0.5`}
            >
              {!isArchived && (
                <>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      togglePinnedSession(s.session_id);
                    }}
                    className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                    style={{ color: isPinned ? "var(--signal)" : undefined }}
                    title={isPinned ? "取消置顶" : "置顶对话"}
                    aria-label={isPinned ? "取消置顶对话" : "置顶对话"}
                  >
                    <Pin size={11} />
                  </button>
                  {s.last_seq > 0 && (
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        void forkSession(s.session_id);
                      }}
                      className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                      title="从该会话分叉新会话"
                      aria-label="从该会话分叉新会话"
                    >
                      <GitFork size={11} />
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      setRenamingId(s.session_id);
                      setRenameText(s.name || "");
                    }}
                    className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                    title="重命名"
                    aria-label="重命名会话"
                  >
                    <Pencil size={11} />
                  </button>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      void archiveSession(s.session_id, true);
                    }}
                    className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                    title="归档会话"
                    aria-label="归档会话"
                  >
                    <Archive size={11} />
                  </button>
                </>
              )}
              {isArchived && (
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    void archiveSession(s.session_id, false);
                  }}
                  className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                  title="取消归档"
                  aria-label="取消归档"
                >
                  <ArchiveRestore size={11} />
                </button>
              )}
              {s.last_seq === 0 && (
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    void discardSession(s.session_id);
                  }}
                  className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                  title="清理空会话"
                  aria-label="清理空会话"
                >
                  <Trash2 size={11} />
                </button>
              )}
            </div>
          </div>
        </div>
        {blocked && (
          <div
            className="truncate pb-1 text-[10px]"
            style={{ paddingLeft: `${28 + depth * 14}px`, color: "var(--danger)" }}
            title={blocked.category ? `[${blocked.category}] ${blocked.reason}` : blocked.reason}
          >
            {blocked.category ? `${blocked.category}: ` : ""}
            {blocked.reason}
          </div>
        )}
        {expanded &&
          kids.map((k) => renderSessionRow(k, depth + 1, childrenByParent, false))}
      </div>
    );
  };

  return (
    <aside
      className="flex h-full w-full flex-col"
      style={{
        background: "var(--bg-shell)",
      }}
    >
      {/* Top header */}
      <div
        className="flex h-11 items-center justify-between px-3"
      >
        <div className="flex items-center gap-2">
          <HankoMark size={20} />
          <span className="text-sm font-semibold tracking-tight">Praxis</span>
          <span
            className="mono rounded px-1.5 py-0.5 text-[10px]"
            style={{ background: "var(--bg-surface)", color: "var(--text-muted)" }}
          >
            web
          </span>
        </div>
        <div className="flex items-center gap-1">
          {/* Split New-Session Button + Worktree / ACP Popover */}
          <div ref={newMenuRef} className="relative flex items-center">
            <div
              className="inline-flex min-h-9 items-stretch overflow-hidden rounded-md border sm:h-7 sm:min-h-0"
              style={{
                background: "var(--accent-soft)",
                borderColor: "var(--accent-border)",
                color: "var(--accent)",
              }}
            >
              <button
                type="button"
                onClick={() => void createNewSession()}
                disabled={creating}
                className="inline-flex items-center gap-1 px-2.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:px-2"
                title="在本地目录快速新建会话"
              >
                <Plus size={13} />
                <span>新会话</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setNewMenuOpen((v) => !v);
                  if (newMenuOpen) setWorktreeOpen(false);
                }}
                disabled={creating}
                className="inline-flex min-h-9 items-center justify-center border-l px-2.5 hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:min-h-0 sm:px-1.5"
                style={{ borderColor: "var(--accent-border)" }}
                title="更多新建选项（Git Worktree / ACP Agent）"
                aria-label="展开新建会话选项"
                aria-expanded={newMenuOpen}
              >
                <ChevronDown size={12} />
              </button>
            </div>

            {newMenuOpen && (
              <div
                className="praxis-animate-in absolute -right-8 top-full z-40 mt-1.5 w-64 rounded-lg border p-1.5 text-xs md:left-0 md:right-auto md:w-72"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-default)",
                  boxShadow: "var(--shadow-popover)",
                }}
              >
                {workspaces.length > 0 && (
                  <div
                    className="mb-1.5 rounded-md border p-1.5"
                    style={{
                      background: "var(--bg-canvas)",
                      borderColor: "var(--border-subtle)",
                    }}
                  >
                    <label
                      className="mb-1 block text-[10px] font-medium"
                      style={{ color: "var(--text-muted)" }}
                    >
                      目标工作区
                    </label>
                    <select
                      value={createWorkspace || defaultTargetWorkspace}
                      onChange={(e) => setCreateWorkspace(e.target.value)}
                      className="w-full rounded border px-1.5 py-1 text-[11px]"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                    >
                      {workspaces.map((ws) => (
                        <option key={ws} value={ws}>
                          {shortDir(ws)} — {ws}
                        </option>
                      ))}
                    </select>
                  </div>
                )}

                <button
                  type="button"
                  disabled={creating}
                  onClick={() =>
                    void createNewSession({
                      workspace: createWorkspace || defaultTargetWorkspace,
                      worktree: false,
                    })
                  }
                  className="flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                >
                  <FolderGit2
                    size={13}
                    className="mt-0.5 shrink-0"
                    style={{ color: "var(--accent)" }}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="font-medium" style={{ color: "var(--text-primary)" }}>
                      本地目录新建 (Local)
                    </div>
                    <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      在所选工作区直接开始对话
                    </div>
                  </div>
                </button>

                <button
                  type="button"
                  disabled={creating}
                  onClick={() => setWorktreeOpen((v) => !v)}
                  className="mt-0.5 flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                  style={{
                    background: worktreeOpen ? "var(--bg-active)" : "transparent",
                  }}
                >
                  <GitBranch
                    size={13}
                    className="mt-0.5 shrink-0"
                    style={{ color: "var(--signal)" }}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="font-medium" style={{ color: "var(--text-primary)" }}>
                      新建 Git Worktree (隔离分支)
                    </div>
                    <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      检出独立工作树与分支，互不干扰
                    </div>
                  </div>
                </button>

                {worktreeOpen && (
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      void createNewSession({
                        workspace: createWorkspace || defaultTargetWorkspace,
                        worktree: true,
                        branch: worktreeBranch,
                      });
                    }}
                    className="mt-1 space-y-1.5 rounded-md border p-2"
                    style={{
                      background: "var(--bg-canvas)",
                      borderColor: "var(--border-subtle)",
                    }}
                  >
                    <label className="block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      分支名（可选）
                    </label>
                    <input
                      ref={worktreeInputRef}
                      value={worktreeBranch}
                      onChange={(e) => setWorktreeBranch(e.target.value)}
                      placeholder="praxis/feat-xxx，留空自动生成"
                      className="mono w-full rounded border px-2 py-1 text-[11px]"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                    />
                    <button
                      type="submit"
                      disabled={creating}
                      className="inline-flex w-full items-center justify-center gap-1 rounded-md border px-2 py-1 text-[11px] font-medium hover:opacity-90 disabled:opacity-50"
                      style={{
                        background: "var(--signal-soft)",
                        borderColor: "var(--signal-border)",
                        color: "var(--signal)",
                      }}
                    >
                      <GitBranch size={11} />
                      <span>{creating ? "创建中..." : "创建 Worktree 会话"}</span>
                    </button>
                  </form>
                )}

                <div
                  className="my-1 border-t"
                  style={{ borderColor: "var(--border-subtle)" }}
                />

                <button
                  type="button"
                  onClick={() => {
                    setNewMenuOpen(false);
                    setWorktreeOpen(false);
                    openNewAcpModal(createWorkspace || defaultTargetWorkspace || null);
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <Bot size={13} className="shrink-0" style={{ color: "var(--accent)" }} />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-1 font-medium" style={{ color: "var(--text-primary)" }}>
                      <span>ACP 外部 Agent</span>
                      {(profilesData?.profiles?.length ?? 0) > 0 && (
                        <span
                          className="tabular rounded px-1 text-[10px]"
                          style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                        >
                          {profilesData?.profiles?.length}
                        </span>
                      )}
                    </div>
                  </div>
                </button>

                <div
                  className="my-1 border-t"
                  style={{ borderColor: "var(--border-subtle)" }}
                />

                <button
                  type="button"
                  disabled={creating}
                  onClick={() =>
                    void createStandaloneTerminal(createWorkspace || defaultTargetWorkspace)
                  }
                  className="flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                >
                  <TerminalIcon
                    size={13}
                    className="mt-0.5 shrink-0"
                    style={{ color: "var(--accent)" }}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="font-medium" style={{ color: "var(--text-primary)" }}>
                      新建独立终端标签页
                    </div>
                    <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      在顶栏打开跨会话 PTY 终端
                    </div>
                  </div>
                </button>
              </div>
            )}
          </div>
          <button
            type="button"
            onClick={() => setSidebarOpen(false)}
            className="inline-flex h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-secondary)" }}
            title="收起左侧栏 (Cmd/Ctrl+B)"
            aria-label="收起侧栏"
          >
            <PanelLeftClose size={14} />
          </button>
        </div>
      </div>

      {/* Workspace selector & filter */}
      <div
        className="space-y-2 border-b p-2.5"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div className={localDesktop ? "flex items-center gap-1.5" : undefined}>
          <select
            value={selectedWorkspace ?? ""}
            onChange={(e) => setSelectedWorkspace(e.target.value || null)}
            className={`${localDesktop ? "min-w-0 flex-1" : "w-full"} rounded-md border px-2 py-1.5 text-xs`}
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-default)",
            }}
          >
            <option value="">全部工作区 ({workspaces.length})</option>
            {workspaces.map((ws) => (
              <option key={ws} value={ws}>
                {shortDir(ws)} — {ws}
              </option>
            ))}
          </select>
          {localDesktop && (
            <button
              type="button"
              onClick={() => void handlePickLocalDirectory()}
              className="inline-flex h-[30px] w-[30px] shrink-0 items-center justify-center rounded-md border hover:bg-[var(--bg-hover)]"
              style={{
                background: "var(--bg-input)",
                borderColor: "var(--border-default)",
                color: "var(--text-secondary)",
              }}
              title="选择本地文件夹作为工作区"
              aria-label="选择本地文件夹作为工作区"
            >
              <FolderOpen size={13} />
            </button>
          )}
        </div>

        <div className="relative">
          <Search
            size={13}
            className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
            style={{ color: "var(--text-muted)" }}
          />
          <input
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder="过滤会话..."
            className="w-full rounded-md border py-1.5 pl-8 pr-2 text-xs"
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-default)",
            }}
          />
        </div>

        <div
          className="grid grid-cols-4 gap-0.5 rounded-md border p-0.5 text-[11px]"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
          role="tablist"
          aria-label="会话状态过滤"
        >
          {(
            [
              ["all", "全部", totalBaseCount],
              ["active", "活跃", activeCount],
              ["pinned", "置顶", pinnedCount],
              ["archived", "归档", archivedCount],
            ] as Array<[SidebarSessionFilter, string, number]>
          ).map(([mode, label, count]) => {
            const selected = sidebarFilter === mode;
            return (
              <button
                key={mode}
                type="button"
                role="tab"
                aria-selected={selected}
                onClick={() => setSidebarFilter(mode)}
                className="flex min-w-0 items-center justify-center gap-1 whitespace-nowrap rounded px-1 py-1 font-medium transition-colors"
                style={{
                  background: selected ? "var(--bg-active)" : "transparent",
                  color: selected
                    ? mode === "pinned"
                      ? "var(--signal)"
                      : "var(--text-primary)"
                    : "var(--text-muted)",
                }}
              >
                <span className="truncate">{label}</span>
                {count > 0 && (
                  <span
                    className="tabular shrink-0 rounded px-1 text-[10px]"
                    style={{
                      background:
                        mode === "active" && count > 0
                          ? "var(--accent-soft)"
                          : mode === "pinned" && count > 0
                            ? "var(--signal-soft)"
                            : "var(--bg-elevated)",
                      color:
                        mode === "active" && count > 0
                          ? "var(--accent)"
                          : mode === "pinned" && count > 0
                            ? "var(--signal)"
                            : "var(--text-muted)",
                    }}
                  >
                    {count}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        <div className="grid grid-cols-3 gap-1.5">
          <button
            type="button"
            onClick={() => {
              setViewMode("forum");
              if (window.innerWidth < 768) setSidebarOpen(false);
            }}
            className="flex min-w-0 items-center justify-center gap-1 rounded-md border px-1.5 py-1 text-xs hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: viewMode === "forum" ? "var(--signal)" : "var(--border-subtle)",
              background: viewMode === "forum" ? "var(--signal-soft)" : "transparent",
              color: viewMode === "forum" ? "var(--signal)" : "var(--text-secondary)",
            }}
          >
            <MessageSquareText size={13} className="shrink-0" />
            <span className="truncate">论坛</span>
            {forumUnreadCount > 0 && (
              <span
                className="tabular shrink-0 rounded-full px-1 text-[10px] font-medium"
                style={{ background: "var(--signal)", color: "var(--text-inverse)" }}
              >
                {forumUnreadCount > 99 ? "99+" : forumUnreadCount}
              </span>
            )}
          </button>
          <button
            type="button"
            onClick={() => {
              setViewMode("board");
              if (window.innerWidth < 768) setSidebarOpen(false);
            }}
            className="flex min-w-0 items-center justify-center gap-1 rounded-md border px-1.5 py-1 text-xs hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
          >
            <LayoutGrid size={13} className="shrink-0" />
            <span className="truncate">看板</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setActiveModal("search");
              if (window.innerWidth < 768) setSidebarOpen(false);
            }}
            className="flex min-w-0 items-center justify-center gap-1 rounded-md border px-1.5 py-1 text-xs hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
          >
            <Search size={13} className="shrink-0" />
            <span className="truncate">搜历史</span>
          </button>
        </div>
      </div>

      {/* Grouped sessions list */}
      <div className="flex-1 overflow-y-auto p-2">
        {isLoading ? (
          <div className="space-y-2 p-2">
            {[1, 2, 3, 4].map((i) => (
              <div
                key={i}
                className="h-7 animate-pulse rounded"
                style={{ background: "var(--bg-elevated)" }}
              />
            ))}
          </div>
        ) : pinnedRoots.length === 0 && grouped.length === 0 ? (
          <div className="space-y-2 p-4 text-center text-xs leading-relaxed" style={{ color: "var(--text-muted)" }}>
            {workspaces.length === 0 && remoteHost ? (
              "暂无可用工作区。可在启动时传入 --workspace <远程路径>，或在远端执行 praxis trust allow。"
            ) : sidebarFilter === "active" ? (
              <>
                <div>当前没有活跃会话。</div>
                <button
                  type="button"
                  onClick={() => setSidebarFilter("all")}
                  className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                >
                  显示全部会话
                </button>
              </>
            ) : sidebarFilter === "pinned" ? (
              <>
                <div>暂无置顶会话。悬停会话并点击图钉图标即可置顶。</div>
                <button
                  type="button"
                  onClick={() => setSidebarFilter("all")}
                  className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                >
                  显示全部会话
                </button>
              </>
            ) : sidebarFilter === "archived" ? (
              <>
                <div>暂无已归档会话。</div>
                <button
                  type="button"
                  onClick={() => setSidebarFilter("all")}
                  className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                >
                  返回全部会话
                </button>
              </>
            ) : (
              "暂无会话。点击上方「新会话」开始。"
            )}
          </div>
        ) : (
          <>
            {pinnedRoots.length > 0 && (
              <div className="mb-3">
                <div
                  className="mb-1 flex items-center gap-1.5 px-2 text-xs font-medium"
                  style={{ color: "var(--signal)" }}
                >
                  <Pin size={11} />
                  <span>置顶</span>
                  <span className="tabular ml-auto text-[11px]" style={{ color: "var(--text-muted)" }}>
                    {pinnedRoots.length}
                  </span>
                </div>
                <div className="space-y-0.5">
                  {pinnedRoots.map((root) =>
                    renderSessionRow(root, 0, pinnedChildrenByParent, true),
                  )}
                </div>
              </div>
            )}

            {grouped.map(([proj, group]) => (
              <div key={proj} className="group/ws mb-3">
                <div
                  className="mb-1 flex items-center gap-1 px-2 text-xs font-medium"
                  style={{ color: "var(--text-muted)" }}
                  title={proj}
                >
                  <FolderGit2 size={12} className="shrink-0" />
                  <span className="truncate">{shortDir(proj)}</span>
                  <span className="tabular ml-auto text-[11px]">{group.roots.length}</span>
                  <div className="flex shrink-0 items-center gap-0.5 opacity-60 transition-opacity group-hover/ws:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100">
                    <button
                      type="button"
                      disabled={creating}
                      onClick={() => void createNewSession({ workspace: proj })}
                      className="inline-flex h-5 w-5 items-center justify-center rounded hover:bg-[var(--bg-hover)] hover:text-[var(--accent)] disabled:opacity-40"
                      title={`在 ${shortDir(proj)} 新建会话`}
                      aria-label={`在 ${shortDir(proj)} 新建会话`}
                    >
                      <Plus size={12} />
                    </button>
                    <button
                      type="button"
                      onClick={() => openNewAcpModal(proj)}
                      className="inline-flex h-5 w-5 items-center justify-center rounded hover:bg-[var(--bg-hover)] hover:text-[var(--accent)]"
                      title={`在 ${shortDir(proj)} 新建 ACP 会话`}
                      aria-label={`在 ${shortDir(proj)} 新建 ACP 会话`}
                    >
                      <Bot size={11} />
                    </button>
                  </div>
                </div>
                <div className="space-y-0.5">
                  {group.roots.map((root) => renderSessionRow(root, 0, group.childrenByParent))}
                </div>
              </div>
            ))}
          </>
        )}
      </div>
    </aside>
  );
};
