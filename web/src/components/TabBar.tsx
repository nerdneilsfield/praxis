import { fuzzyMatch } from "./fuzzyMatch";
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useShallow } from "zustand/react/shallow";
import {
  Archive,
  Check,
  MessageSquare,
  Copy,
  ExternalLink,
  Filter,
  FolderOpen,
  Pencil,
  Pin,
  PinOff,
  Search,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import type { SessionSummary, TerminalInfo } from "../rpc/types.generated";
import { copyText } from "../utils/clipboard";
import {
  tabSession, activeChatTab,
  sessionTabKey,
  terminalTabKey,
  useAppStore,
  useSuspendNativeBrowser,
  type PendingDecisionItem,
  type StandaloneTerminalTab,
  type TabKey,
} from "../stores/app";

/** 六种温和鲜明的日本传统色，用于工作区圆点着色 */
const WORKSPACE_DOT_PALETTE = [
  "#5b8fc4", // 浅縹 Asahanada
  "#d96b43", // 東雲朱 Shinonome-Shu
  "#4d9a6a", // 常磐 Tokiwa
  "#8c6bb1", // 江戸紫 Edo-Murasaki
  "#c99038", // 琥珀 Kohaku
  "#4b9e9a", // 青磁 Seiji
] as const;

export function workspaceDotColor(workspace: string): string {
  const input = workspace || "default";
  let hash = 2166136261;
  for (let i = 0; i < input.length; i += 1) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return WORKSPACE_DOT_PALETTE[(hash >>> 0) % WORKSPACE_DOT_PALETTE.length];
}

function shortDir(path: string): string {
  const parts = path.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] || path || "默认工作区";
}

function shortShell(shell: string): string {
  const clean = shell.replace(/\/+$/, "");
  const parts = clean.split("/");
  return parts[parts.length - 1] || shell || "shell";
}

function formatCost(cost: number | null | undefined): string {
  if (cost === null || cost === undefined || cost <= 0) return "";
  return cost < 0.01 ? `$${cost.toFixed(4)}` : `$${cost.toFixed(2)}`;
}

export interface LiveTabMeta {
  busy: boolean;
  blocked: boolean;
  model: string | null;
}

export function parseLiveTabMeta(encoded: string | undefined): LiveTabMeta {
  if (!encoded) return { busy: false, blocked: false, model: null };
  const [b, blk, ...rest] = encoded.split("|");
  const model = rest.join("|");
  return {
    busy: b === "1",
    blocked: blk === "1",
    model: model || null,
  };
}

export function collectBusyOrWaitingSessionIds(
  sessionsById: Map<string, SessionSummary>,
  liveMetaEncoded: Record<string, string>,
  decisions: Record<string, PendingDecisionItem>,
): Set<string> {
  const busyOrWaiting = new Set<string>();
  for (const [sid, s] of sessionsById.entries()) {
    if (s.state === "running" || s.waiting || s.pending > 0) {
      busyOrWaiting.add(sid);
    }
  }
  for (const [sid, enc] of Object.entries(liveMetaEncoded)) {
    const meta = parseLiveTabMeta(enc);
    if (meta.busy) busyOrWaiting.add(sid);
  }
  for (const d of Object.values(decisions)) {
    if (d.session_id) busyOrWaiting.add(d.session_id);
  }
  return busyOrWaiting;
}

export type TabItem =
  | {
      kind: "session";
      view: string;
      key: TabKey;
      id: string;
      pinned: boolean;
      active: boolean;
      title: string;
      workspace: string;
      project: string;
      summary?: SessionSummary;
      busy: boolean;
      waiting: boolean;
      blocked: boolean;
      archived: boolean;
      model: string | null;
      unreadCount: number;
    }
  | {
      kind: "terminal";
      key: TabKey;
      id: string;
      pinned: boolean;
      active: boolean;
      title: string;
      workspace: string;
      terminal: StandaloneTerminalTab;
      info?: TerminalInfo;
    };

export interface ComputeTabsInput {
  activeView?: string | null;
  openTabs: string[];
  openTerminalTabs: StandaloneTerminalTab[];
  pinnedTabs: string[];
  activeSessionId: string | null;
  activeTerminalTabId: string | null;
  workspaceScopedTabs: boolean;
  selectedWorkspace: string | null;
  sessionsById: Map<string, SessionSummary>;
  sessionWorkspaces?: Record<string, string>;
  liveMetaEncoded?: Record<string, string>;
  decisions?: Record<string, PendingDecisionItem>;
  terminalInfoById?: Map<string, TerminalInfo>;
}

export function computeVisibleTabs(input: ComputeTabsInput): {
  allSorted: TabItem[];
  visible: TabItem[];
} {
  const pinnedSet = new Set(input.pinnedTabs);
  const decisionSessionIds = new Set<string>();
  if (input.decisions) {
    for (const d of Object.values(input.decisions)) {
      if (d.session_id) decisionSessionIds.add(d.session_id);
    }
  }

  const worktreeProjectByWorkspace = new Map<string, string>();
  for (const s of input.sessionsById.values()) {
    if (s.workspace && s.project && s.workspace !== s.project) {
      worktreeProjectByWorkspace.set(s.workspace, s.project);
    }
  }

  const items: TabItem[] = [];

  for (const view of input.openTabs) {
    const sid = tabSession(view);
    const key = sessionTabKey(view);
    const summary = input.sessionsById.get(sid);
    const fallbackWorkspace = input.sessionWorkspaces?.[sid] || "";
    const live = parseLiveTabMeta(input.liveMetaEncoded?.[sid]);
    const busy = live.busy || summary?.state === "running";
    const waiting = Boolean(summary?.waiting) || decisionSessionIds.has(sid);
    const blocked = live.blocked || Boolean(summary?.blocked);
    items.push({
      kind: "session",
      key,
      id: sid, view,
      pinned: pinnedSet.has(key),
      active: view === (input.activeView ?? input.activeSessionId) && input.activeTerminalTabId === null,
      title: summary?.name || summary?.title || sid.slice(0, 8),
      workspace: summary?.workspace || fallbackWorkspace,
      project: summary?.project || "",
      summary,
      busy,
      waiting,
      blocked,
      archived: summary?.archived_at != null,
      model: live.model,
      unreadCount: summary?.unread_count ?? 0,
    });
  }

  for (const term of input.openTerminalTabs) {
    const key = terminalTabKey(term.id);
    items.push({
      kind: "terminal",
      key,
      id: term.id,
      pinned: pinnedSet.has(key),
      active: term.id === input.activeTerminalTabId,
      title: term.title,
      workspace: term.workspace,
      terminal: term,
      info: input.terminalInfoById?.get(term.id),
    });
  }

  // Sort pinned tabs first while preserving relative order inside pinned / unpinned groups
  items.sort((a, b) => (a.pinned ? 0 : 1) - (b.pinned ? 0 : 1));

  if (!input.workspaceScopedTabs || !input.selectedWorkspace) {
    return { allSorted: items, visible: items };
  }

  const ws = input.selectedWorkspace;
  const visible = items.filter((item) => {
    if (item.active) return true;
    if (item.kind === "session") {
      if (!item.summary && !item.workspace) return true;
      return (
        item.workspace === ws ||
        item.project === ws ||
        worktreeProjectByWorkspace.get(item.workspace) === ws
      );
    }
    return item.workspace === ws || worktreeProjectByWorkspace.get(item.workspace) === ws;
  });

  return { allSorted: items, visible };
}

interface HoverState {
  tab: TabItem;
  rect: DOMRect;
}

interface ContextMenuState {
  tab: TabItem;
  x: number;
  y: number;
}

interface RenameState {
  sessionId: string;
  value: string;
  x: number;
  y: number;
}

export interface TabBarProps {
  onNew: (kind: "chat" | "tty", workspace?: string) => void;
  onActivate: () => void;
  sessionsById: Map<string, SessionSummary>;
  decisions: Record<string, PendingDecisionItem>;
  onCloseTerminalTab: (terminalId: string) => void;
}

export const TabBar: React.FC<TabBarProps> = ({
  onActivate, onNew,
  sessionsById,
  decisions,
  onCloseTerminalTab,
}) => {
  const queryClient = useQueryClient();

  const activeView = useAppStore(activeChatTab);
  const duplicateTab = useAppStore(s => s.duplicateTab);
  const closeChatView = useAppStore(s => s.closeChatView);
  const openTabs = useAppStore((s) => s.openTabs);
  const openTerminalTabs = useAppStore((s) => s.openTerminalTabs);
  const pinnedTabs = useAppStore((s) => s.pinnedTabs);
  const workspaceScopedTabs = useAppStore((s) => s.workspaceScopedTabs);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const sessionWorkspaces = useAppStore((s) => s.sessionWorkspaces);
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const activeTerminalTabId = useAppStore((s) => s.activeTerminalTabId);

  const selectSession = useAppStore((s) => s.selectSession);
  const selectTerminalTab = useAppStore((s) => s.selectTerminalTab);
  const closeTab = useAppStore((s) => s.closeTab);
  const togglePinTab = useAppStore((s) => s.togglePinTab);
  const setWorkspaceScopedTabs = useAppStore((s) => s.setWorkspaceScopedTabs);
  const closeOtherTabs = useAppStore((s) => s.closeOtherTabs);
  const closeTabsToRight = useAppStore((s) => s.closeTabsToRight);
  const closeIdleSessionTabs = useAppStore((s) => s.closeIdleSessionTabs);
  const closeAllUnpinnedTabs = useAppStore((s) => s.closeAllUnpinnedTabs);
  const pushToast = useAppStore((s) => s.pushToast);
  const desktopBridge = typeof window !== "undefined" ? window.praxisDesktop : undefined;
  const isLocalDesktop = desktopBridge?.profileKind === "local";
  const canOpenRemoteEditor = Boolean(desktopBridge?.supportsRemoteEditor);

  // Subscribe only to primitive per-tab metadata so streaming token deltas never re-render TabBar
  const liveMetaEncoded = useAppStore(
    useShallow((s) => {
      const out: Record<string, string> = {};
      for (const view of s.openTabs) {
        const sid = tabSession(view);
        const ls = s.sessions[sid];
        if (ls) {
          out[sid] = `${ls.busy ? 1 : 0}|${ls.blocked ? 1 : 0}|${ls.model ?? ""}`;
        }
      }
      return out;
    }),
  );

  const [hoverState, setHoverState] = useState<HoverState | null>(null);
  const [createAt, setCreateAt] = useState<{x:number;y:number}|null>(null);
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null);
  const [renameState, setRenameState] = useState<RenameState | null>(null);
  const [renameBusy, setRenameBusy] = useState(false);
  const [managerOpen, setManagerOpen] = useState(false);
  const [resultIndex, setResultIndex] = useState(0);
  const [managerQuery, setManagerQuery] = useState("");
  const [managerRect, setManagerRect] = useState<DOMRect | null>(null);
  useSuspendNativeBrowser(Boolean(contextMenu || renameState || managerOpen));

  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const activeTabRef = useRef<HTMLDivElement | null>(null);
  const managerBtnRef = useRef<HTMLButtonElement | null>(null);
  const managerPanelRef = useRef<HTMLDivElement | null>(null);
  const contextMenuRef = useRef<HTMLDivElement | null>(null);
  const renamePanelRef = useRef<HTMLDivElement | null>(null);
  const hoverCardRef = useRef<HTMLDivElement | null>(null);
  const hoverOpenTimerRef = useRef<number | null>(null);
  const hoverCloseTimerRef = useRef<number | null>(null);

  const shouldFetchTerminals =
    openTerminalTabs.length > 0 && (hoverState?.tab.kind === "terminal" || managerOpen);
  const { data: terminalsData } = useQuery({
    queryKey: ["terminals"],
    queryFn: () => rpc.call("terminal/list", {}),
    enabled: shouldFetchTerminals,
    staleTime: 8_000,
  });

  const terminalInfoById = useMemo(() => {
    const map = new Map<string, TerminalInfo>();
    for (const t of terminalsData?.terminals ?? []) {
      map.set(t.terminal_id, t);
    }
    return map;
  }, [terminalsData]);

  const { allSorted, visible } = useMemo(
    () =>
      computeVisibleTabs({
        openTabs, activeView,
        openTerminalTabs,
        pinnedTabs,
        activeSessionId,
        activeTerminalTabId,
        workspaceScopedTabs,
        selectedWorkspace,
        sessionsById,
        sessionWorkspaces,
        liveMetaEncoded,
        decisions,
        terminalInfoById,
      }),
    [
      openTabs, activeView,
      openTerminalTabs,
      pinnedTabs,
      activeSessionId,
      activeTerminalTabId,
      workspaceScopedTabs,
      selectedWorkspace,
      sessionsById,
      sessionWorkspaces,
      liveMetaEncoded,
      decisions,
      terminalInfoById,
    ],
  );

  const allSortedRef = useRef(allSorted);
  allSortedRef.current = allSorted;

  // Sync hoverState.tab if metadata updated while card is open
  useEffect(() => {
    setHoverState((prev) => {
      if (!prev) return null;
      const latest = allSorted.find((t) => t.key === prev.tab.key);
      return latest ? { ...prev, tab: latest } : null;
    });
  }, [allSorted]);

  const activeKey: TabKey | null = activeTerminalTabId
    ? terminalTabKey(activeTerminalTabId)
    : activeView
      ? sessionTabKey(activeView)
      : null;

  useLayoutEffect(() => {
    const strip = scrollContainerRef.current;
    if (!strip) return;
    const reveal = () => activeTabRef.current?.scrollIntoView({ inline: "nearest", block: "nearest" });
    const observer = new ResizeObserver(reveal);
    observer.observe(strip);
    if (activeTabRef.current) observer.observe(activeTabRef.current);
    return () => observer.disconnect();
  }, [activeKey, visible.length]);

  // Horizontal wheel scrolling on tab strip
  useEffect(() => {
    const el = scrollContainerRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (el.scrollWidth <= el.clientWidth) return;
      if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
        el.scrollLeft += e.deltaY;
        e.preventDefault();
      }
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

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

  const closeTerminalsBatch = useCallback((terminalIds: string[]) => {
    for (const id of terminalIds) {
      void rpc.call("terminal/close", { terminal_id: id }).catch(() => {});
    }
  }, []);

  const activateTab = useCallback(
    (tab: TabItem) => {
      onActivate();
      if (tab.kind === "session") {
        selectSession(tab.id, {view:tab.view});
      } else {
        selectTerminalTab(tab.id);
      }
    },
    [selectSession, selectTerminalTab, onActivate],
  );

  const closeSingleTab = useCallback(
    (tab: TabItem) => {
      clearHoverTimers();
      setHoverState(null);
      if (tab.kind === "session") {
        closeChatView(tab.view);
      } else {
        onCloseTerminalTab(tab.id);
      }
    },
    [clearHoverTimers, closeChatView, onCloseTerminalTab],
  );

  const archiveAndCloseSession = useCallback(
    async (sessionId: string) => {
      clearHoverTimers();
      setHoverState(null);
      try {
        await rpc.call("session/archive", { session_id: sessionId, archived: true });
        await queryClient.invalidateQueries({ queryKey: ["sessions"] });
        closeTab(sessionId);
        useAppStore.getState().removeSessionUiState(sessionId, { purge: false });
        pushToast("ok", "已归档并关闭标签");
      } catch (err) {
        pushToast("error", `归档失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    },
    [clearHoverTimers, closeTab, pushToast, queryClient],
  );

  const submitRename = useCallback(async () => {
    if (!renameState || renameBusy) return;
    const trimmed = renameState.value.trim();
    if (!trimmed) {
      setRenameState(null);
      return;
    }
    setRenameBusy(true);
    try {
      await rpc.call("session/name", { session_id: renameState.sessionId, name: trimmed });
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      setRenameState(null);
      pushToast("ok", "已重命名标签");
    } catch (err) {
      pushToast("error", `重命名失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setRenameBusy(false);
    }
  }, [pushToast, queryClient, renameBusy, renameState]);

  const handleCloseIdle = useCallback(() => {
    const busyOrWaiting = collectBusyOrWaitingSessionIds(sessionsById, liveMetaEncoded, decisions);
    const before = useAppStore.getState().openTabs.length;
    closeIdleSessionTabs(busyOrWaiting, true);
    const closed = before - useAppStore.getState().openTabs.length;
    pushToast("info", closed > 0 ? `已清理 ${closed} 个空闲标签` : "没有可清理的空闲标签");
  }, [closeIdleSessionTabs, decisions, liveMetaEncoded, pushToast, sessionsById]);

  const handleCloseOthers = useCallback(
    (keepKey: TabKey) => {
      const { closedTerminalIds } = closeOtherTabs(keepKey);
      closeTerminalsBatch(closedTerminalIds);
    },
    [closeOtherTabs, closeTerminalsBatch],
  );

  const handleCloseToRight = useCallback(
    (pivotKey: TabKey) => {
      const orderedKeys = visible.map((t) => t.key);
      const { closedTerminalIds } = closeTabsToRight(orderedKeys, pivotKey);
      closeTerminalsBatch(closedTerminalIds);
    },
    [closeTabsToRight, closeTerminalsBatch, visible],
  );

  const handleCloseAllUnpinned = useCallback(() => {
    const { closedTerminalIds } = closeAllUnpinnedTabs();
    closeTerminalsBatch(closedTerminalIds);
  }, [closeAllUnpinnedTabs, closeTerminalsBatch]);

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

  // Outside click / Escape / C-shortcut handlers for floating overlays
  useEffect(() => {
    if (!contextMenu && !managerOpen && !renameState) return;
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (contextMenu && contextMenuRef.current && !contextMenuRef.current.contains(target)) {
        setContextMenu(null);
      }
      if (renameState && renamePanelRef.current && !renamePanelRef.current.contains(target)) {
        setRenameState(null);
      }
      if (
        managerOpen &&
        managerPanelRef.current &&
        !managerPanelRef.current.contains(target) &&
        managerBtnRef.current &&
        !managerBtnRef.current.contains(target)
      ) {
        setManagerOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setContextMenu(null);
        setRenameState(null);
        setManagerOpen(false);
        return;
      }
      if (
        contextMenu &&
        contextMenu.tab.kind === "session" &&
        !renameState &&
        !managerOpen &&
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
        const { title, id } = contextMenu.tab;
        const text = title && title !== id ? `${title} (${id})` : id;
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
  }, [contextMenu, copySessionField, managerOpen, renameState]);

  // Close hover card if any modal/menu opens
  useEffect(() => {
    if (contextMenu || managerOpen || renameState) {
      clearHoverTimers();
      setHoverState(null);
    }
  }, [clearHoverTimers, contextMenu, managerOpen, renameState]);

  const scheduleHoverOpen = useCallback(
    (tab: TabItem, el: HTMLElement) => {
      if (typeof window === "undefined") return;
      if (!window.matchMedia("(pointer: fine)").matches) return;
      if (contextMenu || managerOpen || renameState) return;
      clearHoverTimers();
      const rect = el.getBoundingClientRect();
      hoverOpenTimerRef.current = window.setTimeout(() => {
        hoverOpenTimerRef.current = null;
        if (!el.isConnected) return;
        const st = useAppStore.getState();
        const stillOpen =
          tab.kind === "session"
            ? st.openTabs.includes(tab.view)
            : st.openTerminalTabs.some((t) => t.id === tab.id);
        if (!stillOpen) return;
        const latest = allSortedRef.current.find((t) => t.key === tab.key);
        if (!latest) return;
        setHoverState({ tab: latest, rect });
      }, 240);
    },
    [clearHoverTimers, contextMenu, managerOpen, renameState],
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
    const open = (e: MouseEvent) => {
      if (e.defaultPrevented || !(e.target instanceof Element) || !e.target.closest(".workbench-nav") || e.target.closest("input, textarea, a, button, [role=menu]")) return;
      e.preventDefault(); clearHoverTimers(); setHoverState(null); setContextMenu(null);
      setCreateAt({x:Math.max(8,Math.min(window.innerWidth-184,e.clientX)), y:Math.max(8,Math.min(window.innerHeight-110,e.clientY))});
    };
    const dismiss = (e:Event) => { if (!(e.target instanceof Element && e.target.closest('[data-tab-create]'))) setCreateAt(null) };
    const escape = (e: KeyboardEvent) => { if(e.key==='Escape') setCreateAt(null) };
    document.addEventListener('contextmenu',open); document.addEventListener('pointerdown',dismiss); document.addEventListener('keydown',escape);
    return ()=>{document.removeEventListener('contextmenu',open); document.removeEventListener('pointerdown',dismiss); document.removeEventListener('keydown',escape)};
  },[clearHoverTimers]);
  const createItems = (workspace?:string) => (['chat','tty'] as const).map(kind=><button key={kind} role="menuitem" type="button"
    className="flex w-full items-center gap-2 rounded-md px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
    onClick={()=>{setContextMenu(null);setCreateAt(null);onActivate();onNew(kind,workspace)}}>
    {kind==='chat'?<MessageSquare size={14}/>:<Terminal size={14}/>}{kind==='chat'?'新建 Chat':'新建 TTY 终端'}
  </button>);

  const anyRunningOrWaiting = useMemo(
    () => allSorted.some((t) => t.kind === "session" && (t.busy || t.waiting)),
    [allSorted],
  );

  const filteredManagerTabs = useMemo(() => {
    const q = managerQuery.trim().toLowerCase();
    if (!q) return allSorted;
    return allSorted.filter((t) =>
      fuzzyMatch(
        q,
        t.id,
        t.title,
        t.workspace,
        ...(t.kind === "session"
          ? [t.summary?.title, t.summary?.backend_profile, t.summary?.backend, t.model]
          : [t.info?.shell]),
      ),
    );
  }, [allSorted, managerQuery]);

  const managerGroups = useMemo(() => {
    const pinned: TabItem[] = [];
    const activeWork: TabItem[] = [];
    const sessions: TabItem[] = [];
    const terminals: TabItem[] = [];

    for (const t of filteredManagerTabs) {
      if (t.pinned) {
        pinned.push(t);
      } else if (t.kind === "session" && (t.busy || t.waiting || t.blocked)) {
        activeWork.push(t);
      } else if (t.kind === "session") {
        sessions.push(t);
      } else {
        terminals.push(t);
      }
    }

    return [
      { id: "pinned", label: "已置顶", items: pinned },
      { id: "activeWork", label: "运行中与待审批", items: activeWork },
      { id: "sessions", label: "会话", items: sessions },
      { id: "terminals", label: "独立终端", items: terminals },
    ].filter((g) => g.items.length > 0);
  }, [filteredManagerTabs]);

  useLayoutEffect(() => {
    if (!managerOpen) return;
    const update = () => {
      if (managerBtnRef.current) {
        setManagerRect(managerBtnRef.current.getBoundingClientRect());
      }
    };
    update();
    window.addEventListener("resize", update);
    window.addEventListener("scroll", update, true);
    return () => {
      window.removeEventListener("resize", update);
      window.removeEventListener("scroll", update, true);
    };
  }, [managerOpen]);

  const toggleManager = useCallback(() => {
    if (managerOpen) {
      setManagerOpen(false);
      return;
    }
    setResultIndex(0);
    setManagerQuery("");
    if (managerBtnRef.current) {
      setManagerRect(managerBtnRef.current.getBoundingClientRect());
    }
    setManagerOpen(true);
  }, [managerOpen]);

  const switchTab = useCallback((step: number) => {
    if (visible.length < 2) return;
    const index = visible.findIndex((tab) => tab.active);
    const next = index < 0 ? (step < 0 ? visible.length - 1 : 0) : (index + step + visible.length) % visible.length;
    activateTab(visible[next]);
  }, [visible, activateTab]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229 || !allSorted.length ||
          contextMenu || renameState || document.querySelector('[aria-modal="true"],dialog[open]')) return;
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.code === "KeyL") {
        e.preventDefault();
        if (!e.repeat) toggleManager();
      } else if (visible.length > 1 && !e.altKey && e.ctrlKey && !e.metaKey && e.shiftKey &&
          (e.code === "BracketLeft" || e.code === "BracketRight")) {
        e.preventDefault();
        setManagerOpen(false);
        switchTab(e.code === "BracketLeft" ? -1 : 1);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [allSorted.length, visible.length, contextMenu, renameState, switchTab, toggleManager]);

  const results = managerGroups.flatMap((group) => group.items);
  const selectedIndex = Math.min(resultIndex, results.length - 1);
  const selectedResult = results[selectedIndex];
  useLayoutEffect(() => {
    if (managerOpen) {
      managerPanelRef.current?.querySelector('[data-selected="true"]')?.scrollIntoView({ block: "nearest" });
    }
  }, [managerOpen, selectedResult?.key]);

  const onSearchKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229 || !selectedResult) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      setResultIndex((selectedIndex + (e.key === "ArrowDown" ? 1 : -1) + results.length) % results.length);
    } else if (e.key === "Enter") {
      e.preventDefault();
      activateTab(selectedResult);
      setManagerOpen(false);
    }
  };

  // Compute clamped hover card coordinates
  const hoverCardStyle = useMemo<React.CSSProperties | null>(() => {
    if (!hoverState || typeof window === "undefined") return null;
    const width = Math.min(288, window.innerWidth - 16);
    const left = Math.max(8, Math.min(hoverState.rect.left, window.innerWidth - width - 8));
    const top = Math.min(hoverState.rect.bottom + 6, window.innerHeight - 276);
    return {
      position: "fixed",
      left: `${left}px`,
      top: `${Math.max(8, top)}px`,
      width: `${width}px`,
      maxHeight: "calc(100dvh - 16px)",
      overflowY: "auto",
      background: "var(--bg-surface)",
      borderColor: "var(--border-default)",
      boxShadow: "var(--shadow-popover)",
    };
  }, [hoverState]);

  // Compute clamped context menu coordinates
  const contextMenuStyle = useMemo<React.CSSProperties | null>(() => {
    if (!contextMenu || typeof window === "undefined") return null;
    const hasWorkspace = Boolean(contextMenu.tab.workspace);
    const showReveal = Boolean(isLocalDesktop && hasWorkspace);
    const showEditorAndTerminal = Boolean(canOpenRemoteEditor && hasWorkspace);
    const desktopActionsCount = (showReveal ? 1 : 0) + (showEditorAndTerminal ? 2 : 0);
    const width =
      desktopBridge?.profileKind === "ssh" && showEditorAndTerminal
        ? 256
        : desktopActionsCount > 0
          ? 216
          : 188;
    const baseHeight = contextMenu.tab.kind === "session" ? 468 : 266;
    const height = baseHeight + desktopActionsCount * 34;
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
  }, [contextMenu, isLocalDesktop, canOpenRemoteEditor, desktopBridge?.profileKind]);

  // Compute desktop clamped popover coordinates for Tab Manager
  const managerDesktopStyle = useMemo<React.CSSProperties>(() => {
    if (typeof window === "undefined" || !managerRect) {
      return {
        background: "var(--bg-surface)",
        borderColor: "var(--border-strong)",
        boxShadow: "var(--shadow-popover)",
      };
    }
    const isDesktop = window.innerWidth >= 640;
    if (!isDesktop) {
      return {
        background: "var(--bg-surface)",
        borderColor: "var(--border-strong)",
        boxShadow: "var(--shadow-popover)",
      };
    }
    const width = 320;
    const left = Math.max(8, Math.min(managerRect.right - width, window.innerWidth - width - 8));
    const top = Math.min(managerRect.bottom + 6, window.innerHeight - 160);
    return {
      position: "fixed",
      left: `${left}px`,
      top: `${top}px`,
      width: `${width}px`,
      background: "var(--bg-surface)",
      borderColor: "var(--border-strong)",
      boxShadow: "var(--shadow-popover)",
    };
  }, [managerRect]);

  const countLabel =
    workspaceScopedTabs && selectedWorkspace && visible.length !== allSorted.length
      ? `${visible.length}/${allSorted.length}`
      : `${allSorted.length}`;

  const renderSessionStatusPill = (tab: Extract<TabItem, { kind: "session" }>) => {
    if (tab.blocked) {
      return (
        <span
          className="rounded px-1.5 py-0.5 text-[10px] font-medium"
          style={{ background: "var(--danger-soft)", color: "var(--danger)" }}
        >
          阻塞
        </span>
      );
    }
    if (tab.waiting) {
      return (
        <span
          className="rounded px-1.5 py-0.5 text-[10px] font-medium"
          style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
        >
          待审批
        </span>
      );
    }
    if (tab.busy) {
      return (
        <span
          className="rounded px-1.5 py-0.5 text-[10px] font-medium"
          style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
        >
          运行中
        </span>
      );
    }
    if (tab.archived) {
      return (
        <span
          className="rounded px-1.5 py-0.5 text-[10px] font-medium"
          style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
        >
          已归档
        </span>
      );
    }
    return (
      <span
        className="rounded px-1.5 py-0.5 text-[10px] font-medium"
        style={{ background: "var(--ok-soft)", color: "var(--ok)" }}
      >
        空闲
      </span>
    );
  };

  return (
    <div className="flex min-w-0 flex-1 items-center gap-1">
      {/* Scrollable tab strip */}
      <div
        ref={scrollContainerRef}
        className="open-tabs praxis-no-scrollbar desktop-no-drag flex min-w-0 flex-1 items-center gap-1 overflow-x-auto"
      >
        {visible.map((tab) => {
          const dotColor = workspaceDotColor(tab.workspace);
          return (
            <div
              key={tab.key}
              ref={tab.active ? activeTabRef : undefined}
              onMouseDown={(e) => {
                if (e.button === 1) e.preventDefault();
              }}
              onAuxClick={(e) => {
                if (e.button === 1) {
                  e.preventDefault();
                  e.stopPropagation();
                  closeSingleTab(tab);
                }
              }}
              onContextMenu={(e) => {
                e.preventDefault();
                e.stopPropagation();
                clearHoverTimers();
                setHoverState(null);
                setContextMenu({ tab, x: e.clientX, y: e.clientY });
              }}
              onMouseEnter={(e) => scheduleHoverOpen(tab, e.currentTarget)}
              onMouseLeave={scheduleHoverClose}
              className={`desktop-no-drag group flex h-7 max-w-[132px] shrink-0 items-center gap-1 px-2 py-0 sm:h-8 sm:max-w-[196px] ${
                tab.active ? "praxis-tab-active" : "hover:bg-[var(--bg-hover)]"
              }`}
            >
              <button
                type="button"
                onClick={() => activateTab(tab)}
                aria-description={tab.kind === "session" ? tab.summary?.title || undefined : undefined}
                aria-current={tab.active ? "page" : undefined}
                className="flex min-w-0 items-center gap-1.5 truncate text-left"
              >
                <span
                  className="relative inline-flex h-1.5 w-1.5 shrink-0 rounded-full"
                  style={{ background: dotColor }}
                  aria-hidden="true"
                >
                  {tab.kind === "session" && (tab.busy || tab.waiting) && (
                    <span
                      className="absolute -inset-0.5 animate-ping rounded-full opacity-75"
                      style={{ background: tab.waiting ? "var(--warn)" : "var(--signal)" }}
                    />
                  )}
                </span>
                {tab.pinned && (
                  <Pin size={10} className="shrink-0" style={{ color: "var(--signal)" }} />
                )}
                {tab.kind === "terminal" && (
                  <Terminal
                    size={12}
                    className="shrink-0"
                    style={{ color: tab.active ? "var(--signal)" : "var(--accent)" }}
                  />
                )}
                <span
                  className={`truncate font-medium ${tab.kind === "terminal" ? "mono" : ""}`}
                >
                  {tab.title}{tab.kind === "session" && tab.view !== tab.id && <sup className="ml-1">{openTabs.filter(v=>tabSession(v)===tab.id).indexOf(tab.view)+1}</sup>}
                </span>
                {tab.kind === "session" && tab.summary?.backend === "acp" && (
                  <span
                    className="mono shrink-0 rounded px-1 text-[10px]"
                    style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                  >
                    {tab.summary.backend_profile || "acp"}
                  </span>
                )}
              </button>
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  closeSingleTab(tab);
                }}
                className="-mr-1 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded opacity-70 hover:bg-[var(--bg-hover)] hover:opacity-100 sm:mr-0 sm:h-4 sm:w-4 sm:opacity-60"
                aria-label={tab.kind === "terminal" ? "关闭终端标签页" : "关闭标签页"}
              >
                <X size={11} />
              </button>
            </div>
          );
        })}
      </div>

      {/* Tab navigation */}
      {allSorted.length > 0 && (
        <div className="desktop-no-drag flex shrink-0 items-center">
          <button
            ref={managerBtnRef}
            type="button"
            onClick={toggleManager}
            className="inline-flex h-7 shrink-0 items-center justify-center gap-1 rounded-md px-1.5 text-[11px] font-medium hover:bg-[var(--bg-hover)] sm:h-6 sm:px-2"
            style={{
              background:
                managerOpen || (workspaceScopedTabs && selectedWorkspace) ? "var(--accent-soft)" : undefined,
              color:
                workspaceScopedTabs && selectedWorkspace
                  ? "var(--accent)"
                  : "var(--text-secondary)",
            }}
            title="搜索标签 (Cmd/Ctrl+Shift+L)"
            aria-label="搜索标签"
            aria-expanded={managerOpen}
          >
            {anyRunningOrWaiting && (
              <span
                className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full"
                style={{ background: "var(--signal)" }}
              />
            )}
            <span className="tabular hidden sm:inline">{countLabel}</span>
            <Search size={13} /><span className="lg:hidden">搜索标签</span>
          </button>
        </div>
      )}

      {/* Hover Preview Card (desktop pointer: fine) */}
      {hoverState &&
        hoverCardStyle &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={hoverCardRef}
            onMouseEnter={cancelHoverClose}
            onMouseLeave={scheduleHoverClose}
            className="praxis-animate-in z-[110] rounded-lg border p-2.5 text-xs"
            style={hoverCardStyle}
          >
          {hoverState.tab.kind === "session" ? (
            <div className="space-y-2">
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5">
                    {hoverState.tab.pinned && (
                      <Pin size={11} className="shrink-0" style={{ color: "var(--signal)" }} />
                    )}
                    <span className="break-words font-semibold" style={{ color: "var(--text-primary)" }}>
                      {hoverState.tab.title}
                    </span>
                  </div>
                </div>
                {renderSessionStatusPill(hoverState.tab)}
              </div>

              {hoverState.tab.summary?.title && hoverState.tab.summary.title !== hoverState.tab.title && (
                <div className="break-words text-[13px] leading-relaxed" style={{ color: "var(--text-secondary)" }}>
                  {hoverState.tab.summary.title}
                </div>
              )}

              {hoverState.tab.workspace && (
                <div className="flex items-start gap-1.5 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                  <span
                    className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full"
                    style={{ background: workspaceDotColor(hoverState.tab.workspace) }}
                  />
                  <span className="mono break-all">{hoverState.tab.workspace}</span>
                </div>
              )}

              <div
                className="flex flex-wrap items-center gap-1.5 text-[11px]"
                style={{ color: "var(--text-muted)" }}
              >
                {hoverState.tab.summary?.backend === "acp" ? (
                  <span
                    className="mono rounded px-1.5 py-0.5 text-[10px]"
                    style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                  >
                    acp:{hoverState.tab.summary.backend_profile || "acp"}
                  </span>
                ) : hoverState.tab.model ? (
                  <span
                    className="mono rounded px-1.5 py-0.5 text-[10px]"
                    style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                  >
                    {hoverState.tab.model}
                  </span>
                ) : null}
                {hoverState.tab.summary && (
                  <span className="mono tabular">#{hoverState.tab.summary.last_seq}</span>
                )}
                {formatCost(hoverState.tab.summary?.own_cost_usd) && (
                  <span className="mono tabular">
                    {formatCost(hoverState.tab.summary?.own_cost_usd)}
                  </span>
                )}
                {hoverState.tab.unreadCount > 0 && (
                  <span
                    className="tabular rounded-full px-1.5 py-0.5 text-[10px] font-medium"
                    style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                  >
                    {hoverState.tab.unreadCount} 未读
                  </span>
                )}
              </div>

              <div
                className="flex items-center gap-1 border-t pt-2"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <button
                  type="button"
                  onClick={() => togglePinTab(hoverState.tab.key)}
                  className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                >
                  {hoverState.tab.pinned ? <PinOff size={11} /> : <Pin size={11} />}
                  <span>{hoverState.tab.pinned ? "取消置顶" : "置顶"}</span>
                </button>
                {!hoverState.tab.archived && (
                  <button
                    type="button"
                    onClick={() => {
                      const sid = hoverState.tab.id;
                      setHoverState(null);
                      void archiveAndCloseSession(sid);
                    }}
                    className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                  >
                    <Archive size={11} />
                    <span>归档并关闭</span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => closeSingleTab(hoverState.tab)}
                  className="ml-auto inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                >
                  <X size={11} />
                  <span>关闭</span>
                </button>
              </div>
            </div>
          ) : (
            <div className="space-y-2">
              <div className="flex items-start justify-between gap-2">
                <div className="flex min-w-0 items-center gap-1.5">
                  {hoverState.tab.pinned && (
                    <Pin size={11} className="shrink-0" style={{ color: "var(--signal)" }} />
                  )}
                  <Terminal size={12} className="shrink-0" style={{ color: "var(--accent)" }} />
                  <span className="mono break-words font-semibold" style={{ color: "var(--text-primary)" }}>
                    {hoverState.tab.title}
                  </span>
                </div>
                {hoverState.tab.info && (
                  <span
                    className="shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium"
                    style={{
                      background: hoverState.tab.info.alive ? "var(--ok-soft)" : "var(--danger-soft)",
                      color: hoverState.tab.info.alive ? "var(--ok)" : "var(--danger)",
                    }}
                  >
                    {hoverState.tab.info.alive
                      ? "存活"
                      : `已退出 (${hoverState.tab.info.exit_code ?? "?"})`}
                  </span>
                )}
              </div>

              <div className="flex items-start gap-1.5 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                <span
                  className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full"
                  style={{ background: workspaceDotColor(hoverState.tab.workspace) }}
                />
                <span className="mono break-all">{hoverState.tab.workspace}</span>
              </div>

              <div className="flex items-center gap-2 text-[11px]" style={{ color: "var(--text-muted)" }}>
                {hoverState.tab.info?.shell && (
                  <span
                    className="mono rounded px-1.5 py-0.5 text-[10px]"
                    style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                  >
                    {shortShell(hoverState.tab.info.shell)}
                  </span>
                )}
                <span>{shortDir(hoverState.tab.workspace)}</span>
              </div>

              <div
                className="flex items-center gap-1 border-t pt-2"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <button
                  type="button"
                  onClick={() => togglePinTab(hoverState.tab.key)}
                  className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                >
                  {hoverState.tab.pinned ? <PinOff size={11} /> : <Pin size={11} />}
                  <span>{hoverState.tab.pinned ? "取消置顶" : "置顶"}</span>
                </button>
                <button
                  type="button"
                  onClick={() => closeSingleTab(hoverState.tab)}
                  className="ml-auto inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                >
                  <X size={11} />
                  <span>关闭</span>
                </button>
              </div>
            </div>
          )}
          </div>,
          document.body,
        )}

      {createAt && createPortal(<div data-tab-create role="menu" aria-label="新建标签" className="fixed z-[120] w-44 rounded-lg border border-[var(--border-default)] bg-[var(--bg-surface)] p-1 text-xs text-[var(--text-primary)] shadow-lg" style={{left:createAt.x,top:createAt.y}}>{createItems()}</div>,document.body)}
      {/* Right-click Context Menu */}
      {contextMenu &&
        contextMenuStyle &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={contextMenuRef}
            role="menu"
            className="praxis-animate-in z-[110] rounded-lg border p-1 text-xs"
            style={{...contextMenuStyle,maxHeight:"calc(100dvh - 16px)",overflowY:"auto"}}
          >
          {createItems(contextMenu.tab.workspace)}
          {contextMenu.tab.kind === 'session' && <button type="button" role="menuitem" title="同一会话，共享草稿，独立浏览位置" className="flex w-full items-center gap-2 rounded-md px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]" onClick={()=>{duplicateTab(contextMenu.tab.id);setContextMenu(null);onActivate()}}><Copy size={14}/>复制标签</button>}
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              togglePinTab(contextMenu.tab.key);
              setContextMenu(null);
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
          >
            {contextMenu.tab.pinned ? (
              <PinOff size={12} style={{ color: "var(--signal)" }} />
            ) : (
              <Pin size={12} style={{ color: "var(--signal)" }} />
            )}
            <span>{contextMenu.tab.pinned ? "取消置顶" : "置顶标签"}</span>
          </button>

          {contextMenu.tab.kind === "session" && (
            <>
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  const { title, id } = contextMenu.tab;
                  const text = title && title !== id ? `${title} (${id})` : id;
                  setContextMenu(null);
                  void copySessionField(text, "名称与 Session ID");
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
              >
                <Copy size={12} style={{ color: "var(--accent)" }} />
                <span className="flex-1">复制名称与 ID</span>
                <kbd
                  className="mono rounded border px-1 text-[10px]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                >
                  C
                </kbd>
              </button>
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  const { title } = contextMenu.tab;
                  setContextMenu(null);
                  void copySessionField(title, "会话名称");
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
                  const { id } = contextMenu.tab;
                  setContextMenu(null);
                  void copySessionField(id, "Session ID");
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
              >
                <Copy size={12} style={{ color: "var(--text-secondary)" }} />
                <span>复制 Session ID</span>
              </button>
              <div className="my-1 border-t" style={{ borderColor: "var(--border-subtle)" }} />
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  const target = contextMenu.tab;
                  setContextMenu(null);
                  setRenameState({
                    sessionId: target.id,
                    value: target.title,
                    x: contextMenu.x,
                    y: contextMenu.y,
                  });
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
                  const sid = contextMenu.tab.id;
                  setContextMenu(null);
                  void archiveAndCloseSession(sid);
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
              >
                <Archive size={12} style={{ color: "var(--text-secondary)" }} />
                <span>归档并关闭</span>
              </button>
            </>
          )}

          {isLocalDesktop && desktopBridge && contextMenu.tab.workspace && (
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                const ws = contextMenu.tab.workspace;
                setContextMenu(null);
                void desktopBridge
                  .revealInFolder(ws)
                  .then((res) => {
                    if (!res.ok) pushToast("error", res.error || "无法在文件夹中显示工作区");
                  })
                  .catch((err) => {
                    pushToast("error", err instanceof Error ? err.message : String(err));
                  });
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
            >
              <FolderOpen size={12} style={{ color: "var(--text-secondary)" }} />
              <span>在文件夹中显示</span>
            </button>
          )}

          {canOpenRemoteEditor && desktopBridge && contextMenu.tab.workspace && (
            <>
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  const ws = contextMenu.tab.workspace;
                  setContextMenu(null);
                  void desktopBridge
                    .openInEditor(ws)
                    .then((res) => {
                      if (!res.ok) pushToast("error", res.error || "无法在编辑器中打开工作区");
                    })
                    .catch((err) => {
                      pushToast("error", err instanceof Error ? err.message : String(err));
                    });
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
              >
                <ExternalLink size={12} style={{ color: "var(--text-secondary)" }} />
                <span>
                  {desktopBridge.profileKind === "ssh"
                    ? "通过 Remote-SSH 在编辑器中打开"
                    : "在本地编辑器中打开"}
                </span>
              </button>
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  const ws = contextMenu.tab.workspace;
                  setContextMenu(null);
                  void desktopBridge
                    .openInTerminal(ws)
                    .then((res) => {
                      if (!res.ok) pushToast("error", res.error || "无法在外部终端打开");
                    })
                    .catch((err) => {
                      pushToast("error", err instanceof Error ? err.message : String(err));
                    });
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
              >
                <Terminal size={12} style={{ color: "var(--text-secondary)" }} />
                <span>在外部终端打开</span>
              </button>
            </>
          )}

          <div className="my-1 border-t" style={{ borderColor: "var(--border-subtle)" }} />

          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const key = contextMenu.tab.key;
              setContextMenu(null);
              handleCloseOthers(key);
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
          >
            <Trash2 size={12} style={{ color: "var(--text-muted)" }} />
            <span>关闭其他标签</span>
          </button>

          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const key = contextMenu.tab.key;
              setContextMenu(null);
              handleCloseToRight(key);
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
          >
            <Trash2 size={12} style={{ color: "var(--text-muted)" }} />
            <span>关闭右侧标签</span>
          </button>
          <button type="button" role="menuitem"
            onClick={() => { setContextMenu(null); handleCloseAllUnpinned(); }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]">
            <Trash2 size={12} style={{ color: "var(--text-muted)" }} />
            <span>关闭所有未置顶标签</span>
          </button>

          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const target = contextMenu.tab;
              setContextMenu(null);
              closeSingleTab(target);
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--danger)" }}
          >
            <X size={12} />
            <span>关闭标签</span>
          </button>
          </div>,
          document.body,
        )}

      {/* Lightweight inline rename popover */}
      {renameState &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={renamePanelRef}
            className="praxis-animate-in z-[110] w-64 rounded-lg border p-2.5 text-xs"
            style={{
              position: "fixed",
              left: `${Math.max(8, Math.min(renameState.x, (typeof window !== "undefined" ? window.innerWidth : 400) - 264))}px`,
              top: `${Math.max(8, Math.min(renameState.y, (typeof window !== "undefined" ? window.innerHeight : 400) - 104))}px`,
              background: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
          <div className="mb-1.5 font-medium" style={{ color: "var(--text-secondary)" }}>
            重命名会话标签
          </div>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void submitRename();
            }}
            className="flex items-center gap-1.5"
          >
            <input
              autoFocus
              value={renameState.value}
              onChange={(e) => setRenameState({ ...renameState, value: e.target.value })}
              onKeyDown={(e) => {
                if ((e.nativeEvent.isComposing || e.keyCode === 229) && e.key === "Enter") {
                  e.preventDefault();
                }
              }}
              placeholder="输入新名称..."
              className="min-w-0 flex-1 rounded border px-2 py-1 text-xs outline-none focus:border-[var(--signal)]"
              style={{
                background: "var(--bg-input)",
                borderColor: "var(--border-default)",
                color: "var(--text-primary)",
              }}
            />
            <button
              type="submit"
              disabled={renameBusy}
              className="inline-flex h-7 items-center gap-1 rounded px-2 text-xs font-medium disabled:opacity-50"
              style={{ background: "var(--signal)", color: "var(--text-inverse)" }}
            >
              <Check size={12} />
            </button>
          </form>
          </div>,
          document.body,
        )}

      {/* Tab Manager Popover */}
      {managerOpen &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={managerPanelRef}
            className="praxis-animate-in fixed inset-x-3 top-[calc(2.5rem+env(safe-area-inset-top))] z-[110] flex max-h-[calc(100dvh-64px-env(safe-area-inset-top))] flex-col overflow-hidden rounded-lg border text-xs sm:inset-x-auto sm:top-auto sm:max-h-[calc(100dvh-64px)]"
            style={managerDesktopStyle}
          >
          {/* Search + workspace scope chip */}
          <div
            className="space-y-2 border-b p-2.5"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <div className="flex items-center gap-1.5">
              <div
                className="flex min-w-0 flex-1 items-center gap-1.5 rounded-md border px-2 py-1"
                style={{
                  background: "var(--bg-input)",
                  borderColor: "var(--border-default)",
                }}
              >
                <Search size={12} className="shrink-0" style={{ color: "var(--text-muted)" }} />
                <input
                  autoFocus
                  value={managerQuery}
                  onKeyDown={onSearchKeyDown}
                  onChange={(e) => {
                    setResultIndex(0);
                    setManagerQuery(e.target.value);
                  }}
                  placeholder="搜索标签、ID、工作区、模型..."
                  className="min-w-0 flex-1 border-0 bg-transparent text-xs outline-none"
                />
                {managerQuery && (
                  <button
                    type="button"
                    onClick={() => {
                      setResultIndex(0);
                      setManagerQuery("");
                    }}
                    className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                    aria-label="清空搜索"
                  >
                    <X size={10} />
                  </button>
                )}
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-1.5">
              <button
                type="button"
                onClick={() => setWorkspaceScopedTabs(!workspaceScopedTabs)}
                className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium"
                style={{
                  borderColor: workspaceScopedTabs ? "var(--accent)" : "var(--border-default)",
                  background: workspaceScopedTabs ? "var(--accent-soft)" : "transparent",
                  color: workspaceScopedTabs ? "var(--accent)" : "var(--text-secondary)",
                }}
                title={
                  selectedWorkspace
                    ? `仅在顶栏展示「${shortDir(selectedWorkspace)}」工作区标签`
                    : "开启后在左侧选定工作区时顶栏仅展示该工作区标签"
                }
              >
                <Filter size={10} />
                <span>仅当前工作区</span>
                {workspaceScopedTabs && !selectedWorkspace && (
                  <span className="text-[10px] opacity-75">(未选)</span>
                )}
              </button>

              <div className="flex items-center gap-1">
                <button
                  type="button"
                  onClick={handleCloseIdle}
                  className="rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                  title="关闭未置顶、未运行、非待审批且非当前激活的会话标签"
                >
                  清理空闲
                </button>
                <button
                  type="button"
                  disabled={!activeKey}
                  onClick={() => {
                    if (activeKey) handleCloseOthers(activeKey);
                  }}
                  className="rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                  title="保留当前与已置顶标签"
                >
                  仅留当前
                </button>
                <button
                  type="button"
                  onClick={handleCloseAllUnpinned}
                  className="rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--danger)" }}
                  title="关闭全部未置顶标签"
                >
                  全关未置顶
                </button>
              </div>
            </div>
          </div>

          {/* Grouped vertical tab list */}
          <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-1.5">
            {managerGroups.length === 0 ? (
              <div className="py-6 text-center text-[11px]" style={{ color: "var(--text-muted)" }}>
                没有匹配的打开标签
              </div>
            ) : (
              <div className="space-y-2">
                {managerGroups.map((group) => (
                  <div key={group.id}>
                    <div
                      className="px-2 py-1 text-[10px] font-semibold tracking-wide"
                      style={{ color: "var(--text-muted)" }}
                    >
                      {group.label} ({group.items.length})
                    </div>
                    <div className="space-y-0.5">
                      {group.items.map((tab) => {
                        const dotColor = workspaceDotColor(tab.workspace);
                        return (
                          <div
                            key={tab.key}
                            data-selected={tab.key === selectedResult?.key}
                            onClick={() => {
                              activateTab(tab);
                              setManagerOpen(false);
                            }}
                            className="group flex cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                            style={{
                              background: tab.key === selectedResult?.key ? "var(--bg-active)" : "transparent",
                            }}
                          >
                            <span
                              className="h-2 w-2 shrink-0 rounded-full"
                              style={{ background: dotColor }}
                            />
                            {tab.kind === "terminal" ? (
                              <Terminal
                                size={12}
                                className="shrink-0"
                                style={{ color: tab.active ? "var(--signal)" : "var(--accent)" }}
                              />
                            ) : tab.busy ? (
                              <span
                                className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full"
                                style={{ background: "var(--signal)" }}
                                title="运行中"
                              />
                            ) : tab.waiting ? (
                              <span
                                className="h-1.5 w-1.5 shrink-0 rounded-full"
                                style={{ background: "var(--warn)" }}
                                title="待审批"
                              />
                            ) : null}

                            <div className="min-w-0 flex-1">
                              <div className="flex items-center gap-1.5">
                                <span
                                  className={`truncate font-medium ${tab.kind === "terminal" ? "mono" : ""}`}
                                  style={{ color: "var(--text-primary)" }}
                                >
                                  {tab.title}
                                </span>
                                {tab.kind === "session" && tab.summary?.backend === "acp" && (
                                  <span
                                    className="mono shrink-0 rounded px-1 text-[9px]"
                                    style={{
                                      background: "var(--accent-soft)",
                                      color: "var(--accent)",
                                    }}
                                  >
                                    {tab.summary.backend_profile || "acp"}
                                  </span>
                                )}
                              </div>
                              {tab.kind === "session" && tab.summary?.title && tab.summary.title !== tab.title && (
                                <div className="truncate text-xs" style={{ color: "var(--text-secondary)" }}>
                                  {tab.summary.title}
                                </div>
                              )}
                              <div
                                className="truncate text-[10px]"
                                style={{ color: "var(--text-muted)" }}
                              >
                                {shortDir(tab.workspace)}
                                {tab.kind === "session" && tab.summary
                                  ? ` · #${tab.summary.last_seq}`
                                  : ""}
                              </div>
                            </div>

                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                togglePinTab(tab.key);
                              }}
                              className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded hover:bg-[var(--bg-elevated)]"
                              style={{
                                color: tab.pinned ? "var(--signal)" : "var(--text-muted)",
                              }}
                              title={tab.pinned ? "取消置顶" : "置顶"}
                              aria-label={tab.pinned ? "取消置顶" : "置顶"}
                            >
                              {tab.pinned ? <PinOff size={11} /> : <Pin size={11} />}
                            </button>
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                closeSingleTab(tab);
                              }}
                              className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded hover:bg-[var(--bg-elevated)]"
                              style={{ color: "var(--text-muted)" }}
                              title="关闭标签"
                              aria-label="关闭标签"
                            >
                              <X size={11} />
                            </button>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
          </div>,
          document.body,
        )}
    </div>
  );
};
