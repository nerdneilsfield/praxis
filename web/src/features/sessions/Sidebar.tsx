import { renderHighlightedSnippet } from "../../components/SearchSnippet";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useShallow } from "zustand/react/shallow";
import {
  Archive,
  ArchiveRestore,
  Ellipsis,
  Bot,
  ChevronDown,
  ChevronRight,
  Copy,
  FolderGit2,
  FolderOpen,
  History,
  ListChecks,
  ListTodo,
  FolderPlus,
  GitBranch,
  GitFork,
  PanelLeftClose,
  Pencil,
  Pin,
  PinOff,
  Plus,
  Search,
  Terminal as TerminalIcon,
  Trash2,
  X,
} from "lucide-react";
import { chatMarkdown, downloadMarkdown, readChatMessages } from "../chat/chatMarkdown";
import { WorkspaceTrustDefault } from "../overview/Permissions";
import { renameSession, rpc, useConnection } from "../../rpc/connection";
import type { SessionSummary } from "../../rpc/types.generated";
import {
  loadStringArray,
  saveStringArrayPref,
  selectVisibleChatId,
  useAppStore,
  useSuspendNativeBrowser,
  type SidebarSessionFilter,
  tabSession,
} from "../../stores/app";
import { activeBots, botHref, botName, botScope, leaveSidebarBot, needsAttention, scopeLabel } from "../bots/botModel";
import { TaskCenter } from "./TaskCenter";
import { workspaceDotColor } from "../../components/TabBar";
import { copyText } from "../../utils/clipboard";

function shortDir(path: string): string {
  const parts = path.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] || path;
}

function sessionLabel(s: SessionSummary): string {
  return s.name || s.session_id.slice(0, 8);
}

function formatCost(cost: number | null | undefined, precise = false): string {
  if (cost === null || cost === undefined || cost <= 0) return "";
  if (precise) return `$${cost}`;
  return cost < 0.01 ? "<$0.01" : `$${cost.toFixed(2)}`;
}

function formatArchivedTime(epochSec: number | null | undefined): string {
  if (!epochSec) return "";
  try {
    return new Date(epochSec * 1000).toLocaleString("zh-CN", {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "";
  }
}

function parseLiveMeta(encoded: string | undefined): {
  busy: boolean;
  model: string | null;
  blocked: { reason: string; category: string | null } | null | undefined;
} {
  if (!encoded) return { busy: false, model: null, blocked: undefined };
  const sep1 = encoded.indexOf("|");
  const sep2 = sep1 >= 0 ? encoded.indexOf("|", sep1 + 1) : -1;
  if (sep1 < 0 || sep2 < 0) return { busy: false, model: null, blocked: undefined };
  const busy = encoded.slice(0, sep1) === "1";
  const model = encoded.slice(sep1 + 1, sep2) || null;
  const blkPart = encoded.slice(sep2 + 1);
  if (blkPart === "n") return { busy, model, blocked: null };
  if (blkPart.startsWith("b:")) {
    const rest = blkPart.slice(2);
    const nul = rest.indexOf("\0");
    if (nul >= 0) {
      const category = rest.slice(0, nul) || null;
      const reason = rest.slice(nul + 1);
      return { busy, model, blocked: { reason, category } };
    }
    return { busy, model, blocked: { reason: rest, category: null } };
  }
  return { busy, model, blocked: undefined };
}

export const Sidebar: React.FC<React.PropsWithChildren> = ({ children }) => {
  const remote = useAppStore(s => s.remoteHost);
  const scope = JSON.stringify([window.praxisDesktop?.profileId, remote]);
  return <SessionSidebar key={scope} storageKey={`praxis-sidebar-groups:${scope}`}>{children}</SessionSidebar>;
};

function SessionSidebar({ storageKey, children }: React.PropsWithChildren<{ storageKey: string }>) {
  const queryClient = useQueryClient();
  const visibleChatId = useAppStore(selectVisibleChatId);
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const activeSessionWorkspace = useAppStore((s) =>
    s.activeSessionId ? s.sessionWorkspaces[s.activeSessionId] : undefined,
  );
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const taskView = useAppStore((s) => s.sidebarTaskView);
  const setTaskView = useAppStore((s) => s.setSidebarTaskView);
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
  const botRoute = useAppStore((s) => s.botRoute);
  const selectSession = useAppStore((s) => s.selectSession);
  const openTerminalTab = useAppStore((s) => s.openTerminalTab);
  const setSelectedWorkspace = useAppStore((s) => s.setSelectedWorkspace);
  const setSidebarFilter = useAppStore((s) => s.setSidebarFilter);
  const togglePinnedSession = useAppStore((s) => s.togglePinnedSession);
  const setActiveModal = useAppStore((s) => s.setActiveModal);
  const openNewAcpModal = useAppStore((s) => s.openNewAcpModal);
  const setSidebarOpen = useAppStore((s) => s.setSidebarOpen);
  const pushToast = useAppStore((s) => s.pushToast);
  const localDesktop =
    typeof window !== "undefined" && window.praxisDesktop?.profileKind === "local"
      ? window.praxisDesktop
      : undefined;

  const [groups, setGroups] = useState<Record<string, string>>(() => {
    try {
      return JSON.parse(localStorage.getItem(storageKey) ?? "{}");
    } catch {
      return {};
    }
  });
  const [group, setGroup] = useState("");
  const [groupName, setGroupName] = useState("");
  const checkGateway = () => {
    if (useAppStore.getState().remoteHost !== remoteHost) throw new Error("网关已切换，已停止批量操作");
  };
  const [selected, setSelected] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [filter, setFilter] = useState("");
  const { storage, sync, store } = useConnection();
  const searchInput = useRef<HTMLInputElement>(null);
  const request = useAppStore(s => s.searchRequest);
  useEffect(() => {
    if (request?.target !== "sidebar") return;
    setFilter(request.query);
    setHiddenMatches([]);
    searchInput.current?.focus();
    store.setState({ searchRequest: null });
  }, [request, store]);
  const collapsedKey = `${storageKey}:collapsed`;
  const [collapsed, setCollapsed] = useState(() => loadStringArray(storage, collapsedKey));
  const [hiddenMatches, setHiddenMatches] = useState<string[]>([]);
  const searching = Boolean(filter.trim());
  const closed = new Set(searching ? hiddenMatches : collapsed);
  function toggleGroup(path: string) {
    const next = new Set(closed);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    if (searching) setHiddenMatches([...next]);
    else {
      const paths = [...next];
      setCollapsed(paths);
      saveStringArrayPref(storage, collapsedKey, paths);
    }
  }
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({});
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameText, setRenameText] = useState("");
  const [creating, setCreating] = useState(false);
  const [newMenuOpen, setNewMenuOpen] = useState(false);
  const [createWorkspace, setCreateWorkspace] = useState("");
  const [worktreeOpen, setWorktreeOpen] = useState(false);
  const [worktreeBranch, setWorktreeBranch] = useState("");
  const [addWsOpen, setAddWsOpen] = useState(false);
  const [addWsPath, setAddWsPath] = useState("");
  const [addWsGitInit, setAddWsGitInit] = useState(false);
  const [addWsStartSession, setAddWsStartSession] = useState(true);
  const [addWsSubmitting, setAddWsSubmitting] = useState(false);
  const [hoverState, setHoverState] = useState<{ sessionId: string; rect: DOMRect } | null>(null);
  const [contextMenu, setContextMenu] = useState<{
    sessionId: string;
    x: number;
    y: number;
  } | null>(null);
  useSuspendNativeBrowser(Boolean(contextMenu));
  const newMenuRef = useRef<HTMLDivElement | null>(null);
  const worktreeInputRef = useRef<HTMLInputElement | null>(null);
  const addWsRef = useRef<HTMLDivElement | null>(null);
  const addWsInputRef = useRef<HTMLInputElement | null>(null);
  const contextMenuRef = useRef<HTMLDivElement | null>(null);
  const wsFormSessionRef = useRef(0);
  const addWsPathRef = useRef(addWsPath);
  addWsPathRef.current = addWsPath;
  const hoverOpenTimerRef = useRef<number | null>(null);
  const hoverCloseTimerRef = useRef<number | null>(null);

  const clearHoverTimers = useCallback(() => {
    if (hoverOpenTimerRef.current !== null) {
      window.clearTimeout(hoverOpenTimerRef.current);
      hoverOpenTimerRef.current = null;
    }
    if (hoverCloseTimerRef.current !== null) {
      window.clearTimeout(hoverCloseTimerRef.current);
      hoverCloseTimerRef.current = null;
    }
  }, []);

  useEffect(() => () => clearHoverTimers(), [clearHoverTimers]);

  useEffect(() => {
    clearHoverTimers();
    setHoverState(null);
    setContextMenu(null);
  }, [clearHoverTimers, newMenuOpen, addWsOpen, renamingId, sidebarFilter, selectedWorkspace, filter]);

  const scheduleHoverOpen = useCallback(
    (sessionId: string, el: HTMLElement) => {
      if (typeof window === "undefined") return;
      if (!window.matchMedia("(pointer: fine)").matches) return;
      if (newMenuOpen || addWsOpen || renamingId || contextMenu) return;
      clearHoverTimers();
      hoverOpenTimerRef.current = window.setTimeout(() => {
        hoverOpenTimerRef.current = null;
        if (!el.isConnected) return;
        setHoverState({ sessionId, rect: el.getBoundingClientRect() });
      }, 240);
    },
    [addWsOpen, clearHoverTimers, contextMenu, newMenuOpen, renamingId],
  );

  const scheduleHoverClose = useCallback(() => {
    if (typeof window === "undefined") return;
    if (hoverOpenTimerRef.current !== null) {
      window.clearTimeout(hoverOpenTimerRef.current);
      hoverOpenTimerRef.current = null;
    }
    if (hoverCloseTimerRef.current !== null) {
      window.clearTimeout(hoverCloseTimerRef.current);
    }
    hoverCloseTimerRef.current = window.setTimeout(() => {
      hoverCloseTimerRef.current = null;
      setHoverState(null);
    }, 120);
  }, []);

  const cancelHoverClose = useCallback(() => {
    if (hoverCloseTimerRef.current !== null) {
      window.clearTimeout(hoverCloseTimerRef.current);
      hoverCloseTimerRef.current = null;
    }
  }, []);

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

  useEffect(() => {
    if (!addWsOpen) return;
    if (typeof window === "undefined" || !window.matchMedia("(pointer: coarse)").matches) {
      requestAnimationFrame(() => addWsInputRef.current?.focus());
    }
    const onPointerDown = (e: PointerEvent) => {
      if (addWsRef.current && !addWsRef.current.contains(e.target as Node)) {
        setAddWsOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setAddWsOpen(false);
      }
    };
    window.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [addWsOpen]);

  const { data: workspacesData } = useQuery({
    queryKey: ["workspaces"],
    queryFn: () => rpc.call("workspace/list", {}),
  });

  const { data: sessionsData, isLoading, isError: listFailed } = useQuery({
    queryKey: ["sessions", "with-archived"],
    queryFn: () => rpc.call("sessions/list", { all: true, include_archived: true }),
  });

  const { data: profilesData } = useQuery({
    queryKey: ["profiles"],
    queryFn: () => rpc.call("agents/profiles", {}),
  });

  const allSessions = useMemo(() => (sessionsData?.sessions ?? []).filter((s) => s.bot_instructions == null), [sessionsData]);
  const shortcuts = useMemo(() => {
    const bots = (sessionsData?.sessions ?? []).filter(s => s.bot_instructions != null && (
      !selectedWorkspace || s.bot_scope === "global" || s.workspace === selectedWorkspace || s.session_id === botRoute
    ));
    const sorted = activeBots(bots, pinnedSessions, "");
    const count = sorted.filter(s => pinnedSessions.includes(s.session_id)).length + 3;
    return sorted.filter((s, index) => index < count || s.session_id === botRoute);
  }, [sessionsData, selectedWorkspace, pinnedSessions, botRoute]);
  const sessionsById = useMemo(() => {
    const map = new Map<string, SessionSummary>();
    for (const s of allSessions) map.set(s.session_id, s);
    return map;
  }, [allSessions]);

  const hoveredSession = hoverState ? sessionsById.get(hoverState.sessionId) ?? null : null;
  const contextMenuSession = contextMenu ? sessionsById.get(contextMenu.sessionId) ?? null : null;

  const copySessionField = useCallback(
    async (text: string, label: string) => {
      const ok = await copyText(text);
      if (ok) {
        pushToast("ok", `已复制${label}`);
      } else {
        pushToast("error", `复制${label}失败`);
      }
    },
    [pushToast],
  );

  useEffect(() => {
    if (!contextMenu) return;
    const onPointerDown = (e: PointerEvent) => {
      if (contextMenuRef.current && !contextMenuRef.current.contains(e.target as Node)) {
        setContextMenu(null);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setContextMenu(null);
        return;
      }
      if (
        contextMenuSession &&
        !e.metaKey &&
        !e.ctrlKey &&
        !e.altKey &&
        e.key.toLowerCase() === "c"
      ) {
        const el = e.target as HTMLElement | null;
        if (el && (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.isContentEditable)) {
          return;
        }
        e.preventDefault();
        e.stopPropagation();
        const label = sessionLabel(contextMenuSession);
        const sid = contextMenuSession.session_id;
        const text = label && label !== sid ? `${label} (${sid})` : sid;
        setContextMenu(null);
        void copySessionField(text, "名称与 Session ID");
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [contextMenu, contextMenuSession, copySessionField]);

  const contextMenuStyle = useMemo<React.CSSProperties | null>(() => {
    if (!contextMenu || !contextMenuSession || typeof window === "undefined") return null;
    const width = 208;
    const height = 330;
    const left = Math.max(8, Math.min(contextMenu.x, window.innerWidth - width - 8));
    const top = Math.max(8, Math.min(contextMenu.y, window.innerHeight - height - 8));
    return {
      position: "fixed",
      left: `${left}px`,
      top: `${top}px`,
      width: `${width}px`,
      background: "var(--bg-surface)",
      borderColor: "var(--border-strong)",
      boxShadow: "var(--shadow-popover)",
    };
  }, [contextMenu, contextMenuSession]);
  const hoverCardStyle = useMemo<React.CSSProperties | null>(() => {
    if (!hoverState || !hoveredSession || typeof window === "undefined") return null;
    const width = Math.min(300, window.innerWidth - 16);
    const preferredLeft = hoverState.rect.right + 8;
    const left =
      preferredLeft + width <= window.innerWidth - 8
        ? preferredLeft
        : Math.max(8, window.innerWidth - width - 8);
    const estimatedHeight = 270;
    const top = Math.max(8, Math.min(hoverState.rect.top, window.innerHeight - estimatedHeight - 8));
    return {
      position: "fixed",
      left: `${left}px`,
      top: `${top}px`,
      width: `${width}px`,
      background: "var(--bg-surface)",
      borderColor: "var(--border-default)",
      boxShadow: "var(--shadow-popover)",
    };
  }, [hoverState, hoveredSession]);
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
    activeSessionWorkspace ||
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
    scopeIds,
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
      if (group && groups[s.session_id] !== group) return false;
      if (selectedWorkspace && s.project !== selectedWorkspace && s.workspace !== selectedWorkspace) {
        return false;
      }
      return true;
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

    const scoped =
      sidebarFilter === "archived"
        ? archivedBase
        : sidebarFilter === "active"
          ? unarchivedBase.filter((s) => activeIds.has(s.session_id))
          : sidebarFilter === "pinned"
            ? unarchivedBase.filter((s) => pinnedSet.has(s.session_id))
            : unarchivedBase;

    const visible = scoped.filter((s) => {
      if (!q) return true;
      return (
        (s.name ?? "").toLowerCase().includes(q) ||
        (s.title ?? "").toLowerCase().includes(q) ||
        s.session_id.toLowerCase().includes(q) ||
        s.workspace.toLowerCase().includes(q) ||
        (s.backend_profile ?? "").toLowerCase().includes(q)
      );
    });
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
      scopeIds: scoped.map(s => s.session_id).sort(),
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
    group,
    groups,
    sidebarFilter,
    liveMetaEncoded,
    waitingBySession,
    pinnedSet,
    pinnedSessions,
  ]);

  const keyword = filter.trim();
  const [debounced, setDebounced] = useState("");
  useEffect(() => {
    const timer = window.setTimeout(() => setDebounced(keyword), 300);
    return () => window.clearTimeout(timer);
  }, [keyword]);
  const messages = useQuery({
    queryKey: ["sidebar-messages", storageKey, keyword, scopeIds],
    enabled: searching && debounced === keyword && scopeIds.length > 0,
    queryFn: () => rpc.call("session/search", {
      query: keyword, scope: { session_ids: scopeIds }, kinds: ["question", "answer"], limit: 30,
    }),
    retry: false,
  });

  const handlePickLocalDirectory = async () => {
    if (!localDesktop) return;
    try {
      const dir = await localDesktop.pickDirectory();
      if (!dir) return;
      const res = await rpc.call("workspace/create", { path: dir });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["workspaces"] }),
        queryClient.invalidateQueries({ queryKey: ["trust"] }),
      ]);
      setSelectedWorkspace(res.workspace);
      if (!res.trusted) pushToast("info", "保留此项目原有的不信任设置");
    } catch (err) {
      pushToast("error", `选择目录失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const handleCreateOrAddWorkspace = async () => {
    const trimmedPath = addWsPath.trim();
    if (!trimmedPath || addWsSubmitting) return;
    const formSession = wsFormSessionRef.current;
    setAddWsSubmitting(true);
    try {
      const res = await rpc.call("workspace/create", { path: trimmedPath, git_init: addWsGitInit });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["workspaces"] }),
        queryClient.invalidateQueries({ queryKey: ["trust"] }),
      ]);
      setSelectedWorkspace(res.workspace);
      const summaryParts = [
        res.created ? "已创建工作区目录" : "已添加现有工作区",
        res.git_initialized ? "已初始化 Git 仓库" : null,
        !res.trusted ? "保留此项目原有的不信任设置" : null,
      ].filter(Boolean);
      pushToast("ok", `${summaryParts.join("，")}：${res.workspace}`);
      if (
        wsFormSessionRef.current === formSession &&
        addWsPathRef.current.trim() === trimmedPath
      ) {
        setAddWsOpen(false);
        setAddWsPath("");
        setAddWsGitInit(false);
      }
      if (addWsStartSession) {
        await createNewSession({ workspace: res.workspace });
      }
    } catch (err) {
      pushToast(
        "error",
        `添加工作区失败: ${err instanceof Error ? err.message : String(err)}`,
      );
    } finally {
      setAddWsSubmitting(false);
    }
  };

  const handleBrowseWorkspaceDir = async () => {
    if (!localDesktop) return;
    try {
      const dir = await localDesktop.pickDirectory();
      if (dir) {
        setAddWsPath(dir);
        requestAnimationFrame(() => addWsInputRef.current?.focus());
      }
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
      const created = await rpc.call(
        "session/create",
        isWorktree
          ? { workspace: ws, worktree: true, branch: trimmedBranch }
          : { workspace: ws },
      );
      leaveSidebarBot();
      selectSession(created.session_id, {
        workspace: created.workspace || ws,
      });
      if (sidebarFilter !== "all") {
        setSidebarFilter("all");
      }
      if (filter.trim()) {
        setFilter("");
      }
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
    const ws =
      wsOverride ||
      activeSessionSummary?.workspace ||
      activeSessionWorkspace ||
      defaultTargetWorkspace;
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
      leaveSidebarBot();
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
      await renameSession(sessionId, trimmed);
    } catch (err) {
      pushToast("error", `重命名失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const discardSession = async (sessionId: string) => {
    try {
      const res = await rpc.call("session/discard", { session_id: sessionId });
      if (res.discarded) {
        const state = useAppStore.getState();
        state.closeTab(sessionId);
        state.removeSessionUiState(sessionId, { purge: true });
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
    const sourceWorkspace =
      allSessions.find((s) => s.session_id === sessionId)?.workspace ||
      useAppStore.getState().sessionWorkspaces[sessionId] ||
      selectedWorkspace ||
      defaultWorkspace ||
      undefined;
    try {
      const res = await rpc.call("session/fork", {
        session_id: sessionId,
        workspace: sourceWorkspace,
      });
      leaveSidebarBot();
      selectSession(res.session_id, {
        workspace: res.workspace || sourceWorkspace,
      });
      if (sidebarFilter !== "all") {
        setSidebarFilter("all");
      }
      if (filter.trim()) {
        setFilter("");
      }
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast("ok", "已分叉出新会话");
    } catch (err) {
      pushToast("error", `分叉失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const archiveSession = async (sessionId: string, archived: boolean) => {
    try {
      await applyArchive(sessionId, archived);
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast("info", archived ? "已归档会话" : "已取消归档");
    } catch (err) {
      pushToast("error", `归档操作失败：${String(err)}`);
    }
  };

  const applyArchive = async (sessionId: string, archived: boolean) => {
    checkGateway();
    await rpc.call("session/archive", { session_id: sessionId, archived });
    checkGateway();
    if (archived) {
      const state = useAppStore.getState();
      if (state.activeSessionId === sessionId || state.openTabs.map(tabSession).includes(sessionId)) {
        state.closeTab(sessionId);
      }
      state.removeSessionUiState(sessionId, { purge: false });
    }
  };

  const batch = async (action: "archive" | "close" | "export" | "group", name = "") => {
    if (!selected?.length || busy) return;
    setBusy(true);
    const remaining = new Set(selected.filter(id => visibleIds.includes(id)));
    try {
      if (action === "archive") {
        for (const id of remaining) {
          await applyArchive(id, sidebarFilter !== "archived");
          remaining.delete(id);
        }
      } else if (action === "close") {
        const state = useAppStore.getState();
        for (const id of remaining) {
          if (state.openTabs.map(tabSession).includes(id)) state.closeTab(id);
          remaining.delete(id);
        }
      } else if (action === "group") {
        const next = { ...groups };
        for (const id of remaining) {
          if (name) next[id] = name;
          else delete next[id];
        }
        localStorage.setItem(storageKey, JSON.stringify(next));
        setGroups(next);
        if (!Object.values(next).includes(group)) setGroup("");
      } else {
        const sections: string[] = [];
        for (const id of remaining) {
          const messages = await readChatMessages(async (after, limit) => {
            checkGateway();
            return (await rpc.call("session/history", { session_id: id, after, limit })).events;
          },
          );
          const title = sessionLabel(sessionsById.get(id)!).replace(/[\`*_<>\[\]]/g, "\\$&").replace(/\s+/g, " ");
          sections.push(`# ${title} (${id})\n\n${chatMarkdown(messages)}`);
        }
        downloadMarkdown(sections.join("\n\n---\n\n"), "praxis-sessions.md");
      }
      setSelected(null);
    } catch (err) {
      setSelected([...remaining]);
      pushToast("error", `批量操作失败：${String(err)}`);
    } finally {
      if (action === "archive") void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      setBusy(false);
    }
  };

  const visibleIds: string[] = [];
  useEffect(() => {
    if (busy || !selected) return;
    const visible = selected.filter(id => visibleIds.includes(id));
    if (visible.length !== selected.length) setSelected(visible);
  });
  const renderSessionRow = (
    s: SessionSummary,
    depth: number,
    childrenByParent: Map<string, SessionSummary[]>,
    showWorkspaceBadge = false,
  ) => {
    visibleIds.push(s.session_id);
    const label = sessionLabel(s);
    const task = s.title && s.title !== label ? s.title : "";
    const taskFirst = taskView && Boolean(task);
    const subtitle = taskFirst ? [label, shortDir(s.project || s.workspace)].filter(Boolean).join(" · ") : task;
    const kids = childrenByParent.get(s.session_id) ?? [];
    const hasWaitingDescendant = kids.some(
      (k) => k.waiting || (waitingBySession.get(k.session_id) ?? 0) > 0,
    );
    const expanded = Boolean(expandedParents[s.session_id]) || hasWaitingDescendant;
    const isActive = s.session_id === visibleChatId;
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
          onMouseEnter={(e) => !selected && scheduleHoverOpen(s.session_id, e.currentTarget)}
          onMouseLeave={scheduleHoverClose}
          onContextMenu={(e) => {
            if (selected || renamingId === s.session_id) return;
            e.preventDefault();
            clearHoverTimers();
            setHoverState(null);
            setContextMenu({ sessionId: s.session_id, x: e.clientX, y: e.clientY });
          }}
          aria-current={isActive ? "page" : undefined}
          className="session-row group flex items-center gap-1.5 rounded-md px-2 py-1.5 text-left text-xs"
          style={{
            paddingLeft: `calc(8px + ${Math.min(depth, 4)} * var(--session-indent, 12px))`,
            background: isActive ? "var(--bg-active)" : undefined,
            color: isActive ? "var(--text-primary)" : "var(--text-secondary)",
            opacity: isArchived && !isActive ? 0.82 : 1,
          }}
        >
          {kids.length > 0 && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                setExpandedParents((m) => ({ ...m, [s.session_id]: !expanded }));
              }}
              className="inline-flex min-h-8 min-w-8 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-6 sm:min-w-6 sm:p-0.5"
              aria-label={expanded ? "收起子会话" : "展开子会话"}
              aria-expanded={expanded}
            >
              {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
            </button>
          )}

          {renamingId === s.session_id ? (
            <input
              autoFocus
              value={renameText}
              onChange={(e) => setRenameText(e.target.value)}
              onBlur={() => void commitRename(s.session_id)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                if (e.key === "Enter") void commitRename(s.session_id);
                if (e.key === "Escape") {
                  e.preventDefault();
                  e.stopPropagation();
                  setRenamingId(null);
                }
              }}
              className="min-w-0 flex-1 rounded border px-1.5 py-0.5 text-xs"
              style={{
                background: "var(--bg-input)",
                borderColor: "var(--accent)",
                color: "var(--text-primary)",
              }}
            />
          ) : (
            <button
              type="button"
              aria-pressed={selected?.includes(s.session_id)}
              onClick={() => {
                clearHoverTimers();
                setHoverState(null);
                if (selected) {
                  if (!busy) setSelected(selected.includes(s.session_id)
                    ? selected.filter(id => id !== s.session_id)
                    : [...selected, s.session_id]);
                  return;
                }
                leaveSidebarBot();
                selectSession(s.session_id, { workspace: s.workspace });
                if (window.innerWidth < 768) setSidebarOpen(false);
              }}
              className="session-open flex min-w-0 flex-1 items-center gap-1.5 text-left"
            >
              {selected && <span aria-hidden="true">{selected.includes(s.session_id) ? "☑" : "☐"}</span>}
              {(blocked || isWaiting || s.failed || isRunning) && (
                <span className="size-1.5 shrink-0 rounded-full"
                  style={{ background: blocked || (s.failed && !isWaiting && !isRunning)
                    ? "var(--danger)" : isWaiting ? "var(--warn)" : "var(--accent)" }} />
              )}
              <span className="session-label min-w-0 flex-1">
                <span
                  className="block truncate text-sm font-medium"
                  style={{ color: isArchived && !isActive ? "var(--text-secondary)" : "var(--text-primary)" }}
                >
                  {taskFirst ? task : label}
                </span>
                {subtitle && (
                  <span className="block truncate text-xs text-[var(--text-secondary)]">{subtitle}</span>
                )}
              </span>
              {!taskFirst && showWorkspaceBadge && !selectedWorkspace && (s.project || s.workspace) && (
                <span
                  className="max-w-[35%] truncate rounded px-1 text-[length:var(--meta-size)]"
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
                  className="mono max-w-[35%] truncate rounded px-1 text-[length:var(--meta-size)]"
                  style={{
                    background: "var(--accent-soft)",
                    color: "var(--accent)",
                  }}
                >
                  acp:{s.backend_profile || "agent"}
                </span>
              )}
              {s.project && s.workspace !== s.project && (
                <GitBranch size={11} className="shrink-0" style={{ color: "var(--text-muted)" }} />
              )}
            </button>
          )}

          <div className="session-meta flex shrink-0 items-center gap-1">
            {blocked && (
              <span
                className="rounded px-1 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--danger-soft)", color: "var(--danger)" }}
                title={blocked.category ? `[${blocked.category}] ${blocked.reason}` : blocked.reason}
              >
                阻塞
              </span>
            )}
            {isWaiting && (
              <span
                className="rounded px-1 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
              >
                审批
              </span>
            )}
            {s.pending > 0 && (
              <span
                className="tabular rounded px-1 text-[length:var(--meta-size)]"
                style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                title={`${s.pending} 条待交付`}
              >
                Q{s.pending}
              </span>
            )}
            {s.unread_count > 0 && !isActive && (
              <span
                className="tabular rounded-full px-1.5 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                {s.unread_count}
              </span>
            )}
            {cost && !isActive && (
              <span
                className="session-cost tabular hidden text-[length:var(--meta-size)] [@media(hover:none)]:hidden sm:inline"
                style={{ color: "var(--text-muted)" }}
              >
                {cost}
              </span>
            )}
          </div>
          {!selected && (
            <button
              type="button"
              aria-label={`会话操作 · ${label}`}
              aria-haspopup="menu"
              aria-expanded={contextMenu?.sessionId === s.session_id}
              className="session-more flex shrink-0 items-center justify-center rounded-md text-[var(--text-muted)] hover:bg-[var(--bg-active)] hover:text-[var(--text-primary)]"
              onClick={(e) => {
                e.stopPropagation();
                const rect = e.currentTarget.getBoundingClientRect();
                setContextMenu({ sessionId: s.session_id, x: rect.left, y: rect.bottom });
              }}
            >
              <Ellipsis size={16} />
            </button>
          )}
        </div>
        {blocked && (
          <div
            className="truncate pb-1 text-[length:var(--meta-size)]"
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
      className="session-library flex h-full w-full flex-col"
      style={{
        background: "var(--bg-shell)",
      }}
    >
      <div className="library-project">
        <div ref={addWsRef} className="relative flex items-center gap-1">
          <select
            aria-label="工作区"
            title={selectedWorkspace || "全部工作区"}
            value={selectedWorkspace ?? ""}
            onChange={(e) => setSelectedWorkspace(e.target.value || null)}
            className="min-w-0 flex-1 rounded-lg px-1 py-1.5"
          >
            <option value="">全部工作区 ({workspaces.length})</option>
            {workspaces.map((ws) => (
              <option key={ws} value={ws}>
                {shortDir(ws)} — {ws}
              </option>
            ))}
          </select>
          <button
            type="button"
            onClick={() => {
              const next = !addWsOpen;
              if (next) {
                wsFormSessionRef.current += 1;
                if (!addWsPath && defaultTargetWorkspace) {
                  const normalized = defaultTargetWorkspace.replace(/\/+$/, "");
                  const lastSlash = normalized.lastIndexOf("/");
                  if (lastSlash > 0) {
                    setAddWsPath(`${normalized.slice(0, lastSlash)}/`);
                  }
                }
              }
              setAddWsOpen(next);
            }}
            className="inline-flex size-8 shrink-0 items-center justify-center rounded-md aria-expanded:text-[var(--accent)]"
            title="新建 / 添加工作区"
            aria-label="新建或添加工作区"
            aria-expanded={addWsOpen}
          >
            <FolderPlus size={13} />
          </button>
          {localDesktop && (
            <button
              type="button"
              onClick={() => void handlePickLocalDirectory()}
              className="inline-flex size-8 shrink-0 items-center justify-center rounded-md"
              title="选择本地文件夹作为工作区"
              aria-label="选择本地文件夹作为工作区"
            >
              <FolderOpen size={13} />
            </button>
          )}

          {addWsOpen && (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                void handleCreateOrAddWorkspace();
              }}
              className="library-popup praxis-animate-in absolute left-0 right-0 top-full z-40 mt-1.5 space-y-2 rounded-lg border p-2.5 text-xs md:right-auto md:w-80"
              style={{
                background: "var(--bg-surface)",
                borderColor: "var(--border-default)",
                boxShadow: "var(--shadow-popover)",
              }}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="font-medium" style={{ color: "var(--text-primary)" }}>
                  新建 / 添加工作区
                </span>
                <span className="text-[length:var(--meta-size)]" style={{ color: "var(--text-muted)" }}>
                  不存在的目录将自动创建
                </span>
              </div>
              <WorkspaceTrustDefault />

              <div className="space-y-1">
                <label className="block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                  工作区路径（绝对路径或 ~/...）
                </label>
                <div className="flex items-center gap-1.5">
                  <input
                    ref={addWsInputRef}
                    value={addWsPath}
                    onChange={(e) => setAddWsPath(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.nativeEvent.isComposing || e.keyCode === 229) {
                        if (e.key === "Enter") e.preventDefault();
                        return;
                      }
                      if (e.key === "Escape") {
                        e.preventDefault();
                        e.stopPropagation();
                        setAddWsOpen(false);
                      }
                    }}
                    placeholder={
                      defaultTargetWorkspace
                        ? `${defaultTargetWorkspace.replace(/\/+$/, "").replace(/\/[^/]+$/, "")}/my-project`
                        : "~/Source/my-project"
                    }
                    className="mono min-w-0 flex-1 rounded border px-2 py-1 text-[11px]"
                    style={{
                      background: "var(--bg-input)",
                      borderColor: "var(--border-default)",
                      color: "var(--text-primary)",
                    }}
                  />
                  {localDesktop && (
                    <button
                      type="button"
                      onClick={() => void handleBrowseWorkspaceDir()}
                      className="shrink-0 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      浏览…
                    </button>
                  )}
                </div>
              </div>

              <div className="space-y-1.5">
                <label
                  className="flex cursor-pointer items-center gap-1.5 text-[11px]"
                  style={{ color: "var(--text-secondary)" }}
                >
                  <input
                    type="checkbox"
                    checked={addWsGitInit}
                    onChange={(e) => setAddWsGitInit(e.target.checked)}
                    className="rounded"
                  />
                  <span>
                    初始化 Git 仓库 (<code className="mono">git init</code>)
                  </span>
                </label>
                <label
                  className="flex cursor-pointer items-center gap-1.5 text-[11px]"
                  style={{ color: "var(--text-secondary)" }}
                >
                  <input
                    type="checkbox"
                    checked={addWsStartSession}
                    onChange={(e) => setAddWsStartSession(e.target.checked)}
                    className="rounded"
                  />
                  <span>创建后立即新建会话</span>
                </label>
              </div>

              <div className="flex items-center justify-end gap-1.5 pt-0.5">
                <button
                  type="button"
                  onClick={() => setAddWsOpen(false)}
                  className="rounded border px-2.5 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: "var(--border-default)",
                    color: "var(--text-secondary)",
                  }}
                >
                  取消
                </button>
                <button
                  type="submit"
                  disabled={addWsSubmitting || !addWsPath.trim()}
                  className="inline-flex items-center gap-1 rounded px-2.5 py-1 text-[11px] font-medium disabled:opacity-50"
                  style={{
                    background: "var(--accent)",
                    color: "var(--text-inverse)",
                  }}
                >
                  <FolderPlus size={11} />
                  <span>{addWsSubmitting ? "处理中..." : "确定"}</span>
                </button>
              </div>
            </form>
          )}
        </div>
      </div>
      {children}
      {!shortcuts.length && <a href="#/bots" onClick={() => { if (window.innerWidth < 768) setSidebarOpen(false); }}
        className="mx-3 flex min-h-9 items-center gap-2 rounded-lg px-2 text-sm hover:bg-[var(--bg-hover)] lg:hidden">
        <Bot size={16} /> Bots
      </a>}
      <div className="library-actions">
        <div className="flex items-center gap-1">
          {/* Split New-Session Button + Worktree / ACP Popover */}
          <div ref={newMenuRef} className="relative flex flex-1 items-center">
            <div className="library-new">
              <button
                type="button"
                onClick={() => void createNewSession()}
                disabled={creating}
                className="inline-flex items-center gap-1 px-2.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:px-2"
                title={defaultTargetWorkspace ? `在 ${defaultTargetWorkspace} 新建会话` : "新建会话"}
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
                title="更多新建选项（Git Worktree / ACP Agent）"
                aria-label="展开新建会话选项"
                aria-expanded={newMenuOpen}
              >
                <ChevronDown size={12} />
              </button>
            </div>

            {newMenuOpen && (
              <div
                className="library-popup praxis-animate-in absolute left-0 top-full z-40 mt-1.5 w-64 rounded-lg border p-1.5 text-xs md:w-72"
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
                      className="mb-1 block text-[length:var(--meta-size)] font-medium"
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
                    leaveSidebarBot();
                    setActiveModal("external");
                    if (window.innerWidth < 768) setSidebarOpen(false);
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left font-medium hover:bg-[var(--bg-hover)]"
                >
                  <FolderOpen size={13} style={{ color: "var(--accent)" }} />
                  打开 Codex / AGY 历史
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setNewMenuOpen(false);
                    setWorktreeOpen(false);
                    leaveSidebarBot();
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
                          className="tabular rounded px-1 text-[length:var(--meta-size)]"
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
            className="inline-flex h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)] md:hidden"
            style={{ color: "var(--text-secondary)" }}
            title="收起左侧栏 (Cmd/Ctrl+B)"
            aria-label="收起侧栏"
          >
            <PanelLeftClose size={14} />
          </button>
        </div>
      </div>

      <div className="library-filters">
        <div className="library-search">
          <Search size={15} />
          <input ref={searchInput} type="text" role="searchbox" value={filter}
            onChange={e => { setFilter(e.target.value); setHiddenMatches([]); }}
            onKeyDown={e => {
              if (e.key !== "Escape" || e.nativeEvent.isComposing) return;
              e.preventDefault();
              e.stopPropagation();
              if (filter) setFilter("");
              else {
                if (window.innerWidth < 768) setSidebarOpen(false);
                document.querySelector<HTMLTextAreaElement>(".phone-input textarea")?.focus();
              }
            }} placeholder="搜索会话或消息" aria-label="搜索会话或消息" />
          {filter && <button aria-label="清除搜索" onClick={() => { setFilter(""); searchInput.current?.focus(); }}><X size={15} /></button>}
          <button title="搜历史 (⌘ / Ctrl Shift F)" aria-label="搜历史" onClick={() => {
            leaveSidebarBot();
            store.getState().openSearch("all", keyword);
            if (window.innerWidth < 768) setSidebarOpen(false);
          }}><History size={16} /></button>
          <button type="button" aria-label="任务视图" aria-pressed={taskView}
            title={taskView ? "切换到会话名称优先" : "任务视图 · 优先显示任务摘要"}
            onClick={() => setTaskView(!taskView)}><ListTodo size={16} /></button>
          <button aria-label="多选会话" title="多选会话" aria-pressed={Boolean(selected)} disabled={busy} onClick={() => {
            clearHoverTimers();
            setHoverState(null);
            setRenamingId(null);
            setSelected(selected ? null : []);
          }}><ListChecks size={16} /></button>
        </div>
        <fieldset disabled={busy} className="flex flex-wrap gap-2 text-xs [&_button]:rounded [&_button]:px-1 [&_button]:hover:bg-[var(--bg-hover)]">
          {selected && <button onClick={() => setSelected(null)}>退出多选（{selected.length}）</button>}
          {Array.from(new Set(Object.values(groups))).map(name => (
            <button key={name} aria-pressed={group === name} className="max-w-full truncate aria-pressed:text-[var(--accent)]"
              onClick={() => setGroup(group === name ? "" : name)}>{name}</button>
          ))}
          {selected && <button onClick={() => setSelected([...visibleIds])}>全选可见</button>}
          {!!selected?.length && <>
            <button onClick={() => void batch("archive")}>{sidebarFilter === "archived" ? "取消归档" : "归档"}</button>
            <button onClick={() => void batch("close")}>关闭标签</button>
            <button onClick={() => void batch("export")}>合并导出 Markdown</button>
            <form className="flex min-w-0 w-full gap-1" onSubmit={(e) => {
              e.preventDefault();
              if (groupName.trim()) void batch("group", groupName.trim());
            }}>
              <input aria-label="分组名称" placeholder="已有或新分组名称" value={groupName}
                onChange={e => setGroupName(e.target.value)} className="w-0 flex-1 rounded border bg-transparent px-1" />
              <button disabled={!groupName.trim()}>移至分组</button>
            </form>
            <button onClick={() => void batch("group")}>移出分组</button>
          </>}
        </fieldset>
        <div className="library-tabs"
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
                title={`${label} ${count}`}
              >
                {label}{count > 0 && <span className="tabular">{count > 99 ? "99+" : count}</span>}
              </button>
            );
          })}
        </div>

      </div>

      {/* Grouped sessions list */}
      <div
        className="library-list flex-1 overflow-y-auto p-2"
        onScroll={() => {
          if (hoverState) {
            clearHoverTimers();
            setHoverState(null);
          }
        }}
      >
        {!selected && !searching && sidebarFilter === "all" && !group && shortcuts.length > 0 && (
          <section aria-label="常用 Bot" className="mb-3">
            <div className="mb-1 flex min-h-6 items-center gap-1 px-2 text-xs font-medium text-[var(--text-muted)]">
              <button type="button" aria-expanded={!closed.has("bots")} onClick={() => toggleGroup("bots")}
                className="flex min-h-6 flex-1 items-center gap-1 rounded hover:bg-[var(--bg-hover)]">
                <ChevronRight size={13} className={closed.has("bots") ? "" : "rotate-90"} />常用 Bot
              </button>
              <a href="#/bots" onClick={() => { if (window.innerWidth < 768) setSidebarOpen(false); }}
                className="flex min-h-6 items-center rounded px-1 hover:text-[var(--accent)]">全部 Bot<ChevronRight size={12} /></a>
            </div>
            {!closed.has("bots") && shortcuts.map(bot => {
              const id = bot.session_id;
              const current = id === botRoute;
              const path = botScope(bot);
              return (
                <a key={id} href={botHref(id, true)} aria-current={current ? "page" : undefined}
                  onClick={() => { if (window.innerWidth < 768) setSidebarOpen(false); }}
                  className="session-row flex min-w-0 items-center gap-2 px-2 aria-[current=page]:bg-[var(--bg-active)]"
                  title={`${botName(bot)} · ${path === "global" ? "全局" : path}`}>
                  <Bot size={16} className="shrink-0" style={{ color: workspaceDotColor(id) }} />
                  <span className="truncate">{botName(bot)}</span>
                  {pinnedSessions.includes(id) && <Pin size={11} className="shrink-0 text-[var(--text-muted)]" />}
                  <span className="ml-auto max-w-[40%] truncate text-[11px] text-[var(--text-muted)]">{scopeLabel(path)}</span>
                  {needsAttention(bot) && <span className="size-1.5 shrink-0 rounded-full bg-[var(--accent)]" aria-label="待关注" />}
                </a>
              );
            })}
          </section>
        )}
        {searching && <h3 className="px-2 py-1 text-xs font-medium">会话</h3>}
        {listFailed ? <p role="alert" className="p-2">会话列表加载失败</p> : isLoading ? (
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
            {searching && scopeIds.length ? "没有匹配的会话" : searching && !allSessions.length ? "暂无会话" : workspaces.length === 0 && remoteHost ? (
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
                  <button
                    type="button"
                    aria-expanded={!closed.has(proj)}
                    aria-label={`${closed.has(proj) ? "展开" : "收起"}工作区 ${shortDir(proj)}`}
                    onClick={() => toggleGroup(proj)}
                    className="flex min-h-8 min-w-0 flex-1 items-center gap-1 rounded pr-1 text-left hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] sm:min-h-6"
                  >
                    <ChevronRight size={13} className={`shrink-0 transition-transform ${closed.has(proj) ? "" : "rotate-90"}`} />
                    <FolderGit2 size={12} className="shrink-0" />
                    <span className="truncate">{shortDir(proj)}</span>
                    <span className="tabular ml-auto text-[11px]">{group.roots.length}</span>
                  </button>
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
                      onClick={() => { leaveSidebarBot(); openNewAcpModal(proj); }}
                      className="inline-flex h-5 w-5 items-center justify-center rounded hover:bg-[var(--bg-hover)] hover:text-[var(--accent)]"
                      title={`在 ${shortDir(proj)} 新建 ACP 会话`}
                      aria-label={`在 ${shortDir(proj)} 新建 ACP 会话`}
                    >
                      <Bot size={11} />
                    </button>
                  </div>
                </div>
                {!closed.has(proj) && (
                  <div className="space-y-0.5">
                    {group.roots.map((root) => renderSessionRow(root, 0, group.childrenByParent))}
                  </div>
                )}
              </div>
            ))}
          </>
        )}
        {searching && scopeIds.length > 0 && !listFailed && (
          <section aria-label="消息记录" className="mt-2 border-t border-[var(--border-subtle)] pt-2 text-[13px]">
            <h3 className="px-2 py-1 text-xs font-medium">消息记录</h3>
            {messages.isError ? <p role="alert" className="p-2">消息搜索失败，{messages.error.message}</p>
              : !messages.data ? <p role="status" className="p-2">正在搜索消息…</p>
              : !messages.data.items.length ? <p role="status" className="p-2">没有匹配的消息</p>
              : messages.data.items.map(hit => (
                <button key={hit.cursor} className="block w-full rounded-lg p-2 text-left hover:bg-[var(--bg-hover)]"
                  onClick={() => {
                    leaveSidebarBot();
                    if (window.innerWidth < 768) setSidebarOpen(false);
                    void sync.jumpToSeq(hit.session_id, hit.seq);
                  }}>
                  <span className="flex items-center gap-1 text-xs text-[var(--text-secondary)]">
                    <span className="flex-1 truncate">{hit.name || hit.session_id.slice(0, 8)}</span>
                    <time dateTime={hit.at}>{hit.at.slice(0, 16).replace("T", " ")}</time>
                  </span>
                  <span className="line-clamp-3 break-words">{renderHighlightedSnippet(hit.snippet, hit.match_ranges)}</span>
                </button>
              ))}
          </section>
        )}
      </div>

      {/* Hover Preview Card (desktop pointer: fine, matches TabBar hover card) */}
      {hoverState &&
        hoveredSession &&
        hoverCardStyle &&
        typeof document !== "undefined" &&
        createPortal(
          (() => {
            const s = hoveredSession;
            const live = parseLiveMeta(liveMetaEncoded[s.session_id]);
            const blocked = live.blocked !== undefined ? live.blocked : (s.blocked ?? null);
            const isWaiting = s.waiting || (waitingBySession.get(s.session_id) ?? 0) > 0;
            const isRunning = s.state !== "idle" || live.busy;
            const isArchived = Boolean(s.archived_at);
            const isPinned = pinnedSet.has(s.session_id);
            const isAcp = s.backend === "acp";
            const isWorktree = Boolean(s.workspace && s.project && s.workspace !== s.project);
            const cost = formatCost(s.own_cost_usd, true);
            const archivedLabel = formatArchivedTime(s.archived_at);
            const statusPill = blocked ? (
              <span
                className="shrink-0 rounded px-1.5 py-0.5 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--danger-soft)", color: "var(--danger)" }}
              >
                阻塞
              </span>
            ) : isWaiting ? (
              <span
                className="shrink-0 rounded px-1.5 py-0.5 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
              >
                待审批
              </span>
            ) : isRunning ? (
              <span
                className="shrink-0 rounded px-1.5 py-0.5 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
              >
                运行中
              </span>
            ) : isArchived ? (
              <span
                className="shrink-0 rounded px-1.5 py-0.5 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
              >
                已归档
              </span>
            ) : s.failed ? (
              <span
                className="shrink-0 rounded px-1.5 py-0.5 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--danger-soft)", color: "var(--danger)" }}
              >
                失败
              </span>
            ) : (
              <span
                className="shrink-0 rounded px-1.5 py-0.5 text-[length:var(--meta-size)] font-medium"
                style={{ background: "var(--ok-soft)", color: "var(--ok)" }}
              >
                空闲
              </span>
            );

            return (
              <div
                onMouseEnter={cancelHoverClose}
                onMouseLeave={scheduleHoverClose}
                className="praxis-animate-in z-[110] rounded-lg border p-2.5 text-xs"
                style={hoverCardStyle}
              >
                <div className="space-y-2">
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        {isPinned && !isArchived && (
                          <Pin size={11} className="shrink-0" style={{ color: "var(--signal)" }} />
                        )}
                        <span
                          className="break-words font-semibold"
                          style={{ color: "var(--text-primary)" }}
                        >
                          {sessionLabel(s)}
                        </span>
                      </div>
                      {s.title && s.title !== sessionLabel(s) && (
                        <div
                          className="mt-0.5 line-clamp-2 break-words text-[11px]"
                          style={{ color: "var(--text-secondary)" }}
                        >
                          {s.title}
                        </div>
                      )}
                    </div>
                    {statusPill}
                  </div>

                  {s.workspace && (
                    <div
                      className="flex items-start gap-1.5 text-[11px]"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      <span
                        className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full"
                        style={{ background: workspaceDotColor(s.workspace) }}
                      />
                      <span className="mono break-all">{s.workspace}</span>
                    </div>
                  )}

                  {blocked && (
                    <div
                      className="rounded px-2 py-1 text-[11px]"
                      style={{ background: "var(--danger-soft)", color: "var(--danger)" }}
                    >
                      {blocked.category ? `[${blocked.category}] ` : ""}
                      {blocked.reason}
                    </div>
                  )}

                  <div
                    className="flex flex-wrap items-center gap-1.5 text-[11px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {isAcp ? (
                      <span
                        className="mono rounded px-1.5 py-0.5 text-[length:var(--meta-size)]"
                        style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                      >
                        acp:{s.backend_profile || "acp"}
                      </span>
                    ) : live.model ? (
                      <span
                        className="mono rounded px-1.5 py-0.5 text-[length:var(--meta-size)]"
                        style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                      >
                        {live.model}
                      </span>
                    ) : null}
                    {isWorktree && (
                      <span
                        className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[length:var(--meta-size)]"
                        style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                      >
                        <GitBranch size={10} />
                        worktree
                      </span>
                    )}
                    <span className="mono tabular">#{s.last_seq}</span>
                    <span className="mono text-[length:var(--meta-size)]">{s.session_id.slice(0, 8)}</span>
                    {cost && <span className="mono tabular">{cost}</span>}
                    {s.children > 0 && (
                      <span className="tabular">{s.children} 子会话</span>
                    )}
                    {s.pending > 0 && (
                      <span
                        className="tabular rounded px-1.5 py-0.5 text-[length:var(--meta-size)]"
                        style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                      >
                        Q{s.pending} 待交付
                      </span>
                    )}
                    {s.unread_count > 0 && (
                      <span
                        className="tabular rounded-full px-1.5 py-0.5 text-[length:var(--meta-size)] font-medium"
                        style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                      >
                        {s.unread_count} 未读
                      </span>
                    )}
                    {archivedLabel && (
                      <span className="tabular text-[length:var(--meta-size)]">归档于 {archivedLabel}</span>
                    )}
                  </div>

                  <div
                    className="flex flex-wrap items-center gap-1 border-t pt-2"
                    style={{ borderColor: "var(--border-subtle)" }}
                  >
                    {!isArchived ? (
                      <>
                        <button
                          type="button"
                          onClick={() => togglePinnedSession(s.session_id)}
                          className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                        >
                          {isPinned ? <PinOff size={11} /> : <Pin size={11} />}
                          <span>{isPinned ? "取消置顶" : "置顶"}</span>
                        </button>
                        {!isAcp && s.last_seq > 0 && (
                          <button
                            type="button"
                            onClick={() => {
                              clearHoverTimers();
                              setHoverState(null);
                              void forkSession(s.session_id);
                            }}
                            className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                            style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                          >
                            <GitFork size={11} />
                            <span>分叉</span>
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => {
                            clearHoverTimers();
                            setHoverState(null);
                            setRenamingId(s.session_id);
                            setRenameText(s.name || "");
                          }}
                          className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                        >
                          <Pencil size={11} />
                          <span>重命名</span>
                        </button>
                        <button
                          type="button"
                          onClick={() => {
                            clearHoverTimers();
                            setHoverState(null);
                            void archiveSession(s.session_id, true);
                          }}
                          className="ml-auto inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                        >
                          <Archive size={11} />
                          <span>归档</span>
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        onClick={() => {
                          clearHoverTimers();
                          setHoverState(null);
                          void archiveSession(s.session_id, false);
                        }}
                        className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-subtle)", color: "var(--accent)" }}
                      >
                        <ArchiveRestore size={11} />
                        <span>取消归档</span>
                      </button>
                    )}
                    {s.last_seq === 0 && (
                      <button
                        type="button"
                        onClick={() => {
                          clearHoverTimers();
                          setHoverState(null);
                          void discardSession(s.session_id);
                        }}
                        className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-subtle)", color: "var(--danger)" }}
                      >
                        <Trash2 size={11} />
                        <span>清理</span>
                      </button>
                    )}
                  </div>
                </div>
              </div>
            );
          })(),
          document.body,
        )}
      {/* Right-click Context Menu for Sidebar Sessions */}
      {contextMenu &&
        contextMenuSession &&
        contextMenuStyle &&
        typeof document !== "undefined" &&
        createPortal(
          (() => {
            const s = contextMenuSession;
            const label = sessionLabel(s);
            const sid = s.session_id;
            const isArchived = Boolean(s.archived_at);
            const isPinned = pinnedSet.has(sid);
            const isAcp = s.backend === "acp";
            return (
              <div
                ref={contextMenuRef}
                role="menu"
                className="session-menu praxis-animate-in z-[110] overflow-y-auto rounded-lg border p-1 text-[13px]"
                style={contextMenuStyle}
              >
                <div className="mb-1 break-all border-b border-[var(--border-subtle)] px-2.5 py-1.5 font-medium">
                  {label}
                </div>
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    const text = label && label !== sid ? `${label} (${sid})` : sid;
                    setContextMenu(null);
                    void copySessionField(text, "名称与 Session ID");
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <Copy size={12} style={{ color: "var(--accent)" }} />
                  <span className="flex-1">复制名称与 ID</span>
                  <kbd
                    className="mono rounded border px-1 text-[length:var(--meta-size)]"
                    style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                  >
                    C
                  </kbd>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setContextMenu(null);
                    void copySessionField(label, "会话名称");
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <Copy size={12} style={{ color: "var(--text-secondary)" }} />
                  <span>复制名称</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setContextMenu(null);
                    void copySessionField(sid, "Session ID");
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <Copy size={12} style={{ color: "var(--text-secondary)" }} />
                  <span>复制 Session ID</span>
                </button>

                <div className="my-1 border-t" style={{ borderColor: "var(--border-subtle)" }} />

                {!isArchived ? (
                  <>
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setContextMenu(null);
                        togglePinnedSession(sid);
                      }}
                      className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                    >
                      {isPinned ? (
                        <PinOff size={12} style={{ color: "var(--signal)" }} />
                      ) : (
                        <Pin size={12} style={{ color: "var(--signal)" }} />
                      )}
                      <span>{isPinned ? "取消置顶" : "置顶对话"}</span>
                    </button>
                    {!isAcp && s.last_seq > 0 && (
                      <button
                        type="button"
                        role="menuitem"
                        onClick={() => {
                          setContextMenu(null);
                          void forkSession(sid);
                        }}
                        className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                      >
                        <GitFork size={12} style={{ color: "var(--text-secondary)" }} />
                        <span>分叉新会话</span>
                      </button>
                    )}
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setContextMenu(null);
                        setRenamingId(sid);
                        setRenameText(s.name || "");
                      }}
                      className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                    >
                      <Pencil size={12} style={{ color: "var(--accent)" }} />
                      <span>重命名</span>
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setContextMenu(null);
                        void archiveSession(sid, true);
                      }}
                      className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                    >
                      <Archive size={12} style={{ color: "var(--text-secondary)" }} />
                      <span>归档会话</span>
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setContextMenu(null);
                      void archiveSession(sid, false);
                    }}
                    className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                  >
                    <ArchiveRestore size={12} style={{ color: "var(--accent)" }} />
                    <span>取消归档</span>
                  </button>
                )}

                {s.last_seq === 0 && (
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setContextMenu(null);
                      void discardSession(sid);
                    }}
                    className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                    style={{ color: "var(--danger)" }}
                  >
                    <Trash2 size={12} />
                    <span>清理空会话</span>
                  </button>
                )}
              </div>
            );
          })(),
          document.body,
        )}
      <div className="library-footer"><TaskCenter sessions={allSessions} waiting={waitingBySession} /></div>
    </aside>
  );
};
