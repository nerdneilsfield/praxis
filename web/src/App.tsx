import React, { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useShallow } from "zustand/react/shallow";
import { Toaster } from "sonner";
import {
  Activity,
  AlertTriangle,
  Archive,
  ArchiveRestore,
  ArrowDownToLine,
  ArrowUpFromLine,
  Command,
  FileCode2,
  FileDiff,
  FolderGit2,
  GitBranch,
  Globe,
  HelpCircle,
  LayoutGrid,
  ListTree,
  LogOut,
  MessageSquare,
  MessageSquareText,
  PanelLeft,
  PanelRight,
  PanelRightClose,
  Plus,
  Search,
  Settings,
  SlidersHorizontal,
  Terminal,
  X,
} from "lucide-react";
import { fetchAuthStatus, logout, type AuthStatus } from "./rpc/auth";
import type { InboxEntry, SessionSummary } from "./rpc/types.generated";
import { rpc, newClientMsgId, type ActiveSubscription } from "./rpc/client";
import { SessionSyncManager } from "./rpc/sync";
import {
  createEmptyLiveSession,
  useAppStore,
  type BtwState,
  type LiveSessionState,
  type RightDrawerTab,
} from "./stores/app";
import { LoginView } from "./components/LoginView";
import { DetailMenu } from "./components/DetailMenu";
import { NotificationCenter } from "./components/NotificationCenter";
import { ThemeMenu } from "./components/ThemeMenu";
import { ResizeHandle } from "./components/ResizeHandle";
import { Sidebar } from "./features/sessions/Sidebar";
import { Timeline } from "./features/chat/Timeline";
import { Composer } from "./features/chat/Composer";
import { BtwDrawer } from "./features/chat/BtwDrawer";
import { executeSlashOrBang } from "./features/chat/slashCommands";

// Lazy-load heavy secondary drawers, panels, modals & views for fast initial boot
const DecisionPanel = lazy(() =>
  import("./features/decisions/DecisionPanel").then((m) => ({ default: m.DecisionPanel })),
);
const OverviewPanel = lazy(() =>
  import("./features/overview/OverviewPanel").then((m) => ({ default: m.OverviewPanel })),
);
const Modals = lazy(() =>
  import("./features/modals/Modals").then((m) => ({ default: m.Modals })),
);
const FileWorkbenchPanel = lazy(() => import("./features/files/FileWorkbenchPanel"));
const DiffPanel = lazy(() => import("./features/diff/DiffPanel"));
const JobsArtifactsPanel = lazy(() => import("./features/jobs/JobsArtifactsPanel"));
const WebHandoffPanel = lazy(() => import("./features/webtools/WebHandoffPanel"));
const BoardView = lazy(() => import("./features/board/BoardView"));
const ForumView = lazy(() => import("./features/forum/ForumView"));
const TerminalPanel = lazy(() => import("./features/terminal/TerminalPanel"));

const EMPTY_PENDING: InboxEntry[] = [];
const EMPTY_BTW: BtwState = {
  open: false,
  turns: [],
  streamingAnswer: "",
  running: false,
  error: null,
  requestId: null,
  draft: "",
};

const GLOBAL_PALETTE_COMMANDS = new Set([
  "/forum",
  "/board",
  "/terminal",
  "/new",
  "/sessions",
  "/resume",
  "/help",
  "/palette",
  "/status",
  "/doctor",
  "/mcp",
  "/skills",
  "/config",
  "/auth",
  "/settings",
  "/agent",
  "/search",
  "/theme",
]);

const PanelFallback: React.FC = () => (
  <div className="flex h-full items-center justify-center p-6 text-xs" style={{ color: "var(--text-muted)" }}>
    加载面板中...
  </div>
);

const TerminalDockHandle: React.FC<{
  height: number;
  min: number;
  max: number;
  defaultHeight: number;
  onResize: (nextHeight: number) => void;
}> = ({ height, min, max, defaultHeight, onResize }) => {
  const draggingRef = useRef(false);
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
    };
  }, []);

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    cleanupRef.current?.();
    draggingRef.current = true;
    const target = e.currentTarget;
    const pointerId = e.pointerId;
    try {
      target.setPointerCapture(pointerId);
    } catch {
      // ignore
    }
    const startY = e.clientY;
    const startHeight = height;
    document.body.style.cursor = "row-resize";
    document.body.style.userSelect = "none";

    const onMove = (ev: PointerEvent) => {
      if (!draggingRef.current) return;
      const dy = startY - ev.clientY;
      onResize(Math.max(min, Math.min(max, Math.round(startHeight + dy))));
    };

    const cleanup = () => {
      draggingRef.current = false;
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      try {
        if (target.hasPointerCapture(pointerId)) {
          target.releasePointerCapture(pointerId);
        }
      } catch {
        // ignore
      }
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", cleanup);
      window.removeEventListener("pointercancel", cleanup);
      if (cleanupRef.current === cleanup) {
        cleanupRef.current = null;
      }
    };

    cleanupRef.current = cleanup;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", cleanup);
    window.addEventListener("pointercancel", cleanup);
  };

  return (
    <div
      role="separator"
      aria-orientation="horizontal"
      aria-label="调整底部终端高度"
      aria-valuenow={height}
      aria-valuemin={min}
      aria-valuemax={max}
      tabIndex={0}
      title="拖拽调整底部终端高度，双击恢复默认"
      onPointerDown={onPointerDown}
      onDoubleClick={() => onResize(defaultHeight)}
      onKeyDown={(e) => {
        if (e.key === "ArrowUp") {
          e.preventDefault();
          onResize(Math.max(min, Math.min(max, height + 20)));
        } else if (e.key === "ArrowDown") {
          e.preventDefault();
          onResize(Math.max(min, Math.min(max, height - 20)));
        }
      }}
      className="group relative z-10 h-2 shrink-0 cursor-row-resize select-none touch-none"
      style={{ background: "transparent" }}
    >
      <div className="absolute inset-x-0 -inset-y-1.5" aria-hidden="true" />
      <div
        className="absolute inset-x-0 top-0 h-px transition-colors group-hover:h-[2px] group-hover:bg-[var(--signal)]"
        style={{ background: "var(--border-subtle)" }}
      />
    </div>
  );
};

function shortDir(path: string): string {
  const parts = path.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] || path;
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

export const App: React.FC = () => {
  const queryClient = useQueryClient();
  const [auth, setAuth] = useState<AuthStatus | null>(null);
  const [authLoading, setAuthLoading] = useState(true);
  const [isMobile, setIsMobile] = useState(() =>
    typeof window !== "undefined" ? window.matchMedia("(max-width: 767px)").matches : false,
  );

  useEffect(() => {
    const mq = window.matchMedia("(max-width: 767px)");
    const onChange = (e: MediaQueryListEvent) => setIsMobile(e.matches);
    setIsMobile(mq.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  const theme = useAppStore((s) => s.theme);
  const connectionState = useAppStore((s) => s.connectionState);
  const sidebarOpen = useAppStore((s) => s.sidebarOpen);
  const setSidebarOpen = useAppStore((s) => s.setSidebarOpen);
  const sidebarWidth = useAppStore((s) => s.sidebarWidth);
  const setSidebarWidth = useAppStore((s) => s.setSidebarWidth);
  const rightDrawerOpen = useAppStore((s) => s.rightDrawerOpen);
  const setRightDrawerOpen = useAppStore((s) => s.setRightDrawerOpen);
  const rightDrawerWidth = useAppStore((s) => s.rightDrawerWidth);
  const setRightDrawerWidth = useAppStore((s) => s.setRightDrawerWidth);
  const rightDrawerTab = useAppStore((s) => s.rightDrawerTab);
  const setRightDrawerTab = useAppStore((s) => s.setRightDrawerTab);
  const openRightTab = useAppStore((s) => s.openRightTab);
  const terminalDockOpen = useAppStore((s) => s.terminalDockOpen);
  const terminalDockHeight = useAppStore((s) => s.terminalDockHeight);
  const toggleTerminalDock = useAppStore((s) => s.toggleTerminalDock);
  const setTerminalDockOpen = useAppStore((s) => s.setTerminalDockOpen);
  const setTerminalDockHeight = useAppStore((s) => s.setTerminalDockHeight);
  const viewMode = useAppStore((s) => s.viewMode);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const forumUnreadCount = useAppStore((s) => s.forumUnreadCount);
  const toggleStudioFullscreen = useAppStore((s) => s.toggleStudioFullscreen);
  const activeModal = useAppStore((s) => s.activeModal);
  const setActiveModal = useAppStore((s) => s.setActiveModal);
  const openStatusTab = useAppStore((s) => s.openStatusTab);
  const cycleDetailLevel = useAppStore((s) => s.cycleDetailLevel);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const storeRemoteHost = useAppStore((s) => s.remoteHost);
  const openTabs = useAppStore((s) => s.openTabs);
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const selectSession = useAppStore((s) => s.selectSession);
  const closeTab = useAppStore((s) => s.closeTab);
  const openTerminalTabs = useAppStore((s) => s.openTerminalTabs);
  const activeTerminalTabId = useAppStore((s) => s.activeTerminalTabId);
  const openTerminalTab = useAppStore((s) => s.openTerminalTab);
  const selectTerminalTab = useAppStore((s) => s.selectTerminalTab);
  const updateTerminalTabTitle = useAppStore((s) => s.updateTerminalTabTitle);
  const closeTerminalTab = useAppStore((s) => s.closeTerminalTab);
  const replaceTerminalTab = useAppStore((s) => s.replaceTerminalTab);
  const pruneTerminalTabs = useAppStore((s) => s.pruneTerminalTabs);
  const decisions = useAppStore((s) => s.decisions);
  // Subscribe only to low-frequency session metadata so streaming token deltas never re-render App/Sidebar/Composer.
  const liveMeta = useAppStore(
    useShallow((s) => {
      const cur = s.activeSessionId ? s.sessions[s.activeSessionId] : undefined;
      return {
        busy: cur?.busy ?? false,
        turnId: cur?.turnId ?? null,
        model: cur?.model ?? null,
        effort: cur?.effort ?? null,
        paused: cur?.paused ?? false,
        pending: cur?.pending ?? EMPTY_PENDING,
        btw: cur?.btw ?? EMPTY_BTW,
        detachedWindow: cur?.detachedWindow ?? false,
      };
    }),
  );

  const syncRef = useRef<SessionSyncManager | null>(null);
  const activeTabRef = useRef<HTMLDivElement | null>(null);
  const btwSubsRef = useRef<Map<string, { sub: ActiveSubscription | null; gen: number }>>(
    new Map(),
  );

  useEffect(() => {
    activeTabRef.current?.scrollIntoView({ inline: "end", block: "nearest" });
  }, [activeSessionId, activeTerminalTabId, openTabs.length, openTerminalTabs.length]);

  const checkAuth = useCallback(async () => {
    setAuthLoading(true);
    try {
      const st = await fetchAuthStatus();
      setAuth(st);
      useAppStore.getState().setGatewayMeta({
        defaultWorkspace: st.default_workspace,
        remoteHost: st.remote,
        allowDaemonStop: st.allow_daemon_stop,
      });
    } catch {
      setAuth({
        authenticated: false,
        no_auth: false,
        version: "",
        remote: null,
        default_workspace: null,
        allow_daemon_stop: false,
      });
    } finally {
      setAuthLoading(false);
    }
  }, []);

  useEffect(() => {
    void checkAuth();
  }, [checkAuth]);

  // Connect WS & SessionSyncManager once authenticated
  useEffect(() => {
    if (!auth?.authenticated) {
      rpc.stop();
      return;
    }
    const unsubState = rpc.onStateChange((st, info) => {
      useAppStore.getState().setConnection(st, info);
      if (st !== "connected") {
        // Clear stale in-flight BTW spinners when the underlying WS drops.
        for (const entry of btwSubsRef.current.values()) {
          entry.gen += 1;
          entry.sub = null;
        }
        useAppStore.getState().failAllRunningBtw("连接已断开，请重试");
      }
    });
    const unsubAuthLost = rpc.onAuthLost(() => {
      setAuth((prev) => (prev ? { ...prev, authenticated: false } : prev));
    });
    const sync = new SessionSyncManager(queryClient);
    syncRef.current = sync;
    sync.start();
    rpc.start();

    return () => {
      sync.stop();
      syncRef.current = null;
      unsubState();
      unsubAuthLost();
      rpc.stop();
    };
  }, [auth?.authenticated, queryClient]);

  // Subscribe to active session whenever it changes
  useEffect(() => {
    if (!auth?.authenticated) return;
    void syncRef.current?.setActiveSession(activeSessionId);
  }, [auth?.authenticated, activeSessionId]);

  const { data: sessionsData } = useQuery({
    queryKey: ["sessions", "with-archived"],
    queryFn: () => rpc.call("sessions/list", { all: true, include_archived: true }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected",
  });

  const sessionsById = useMemo(() => {
    const map = new Map<string, SessionSummary>();
    for (const s of sessionsData?.sessions ?? []) {
      map.set(s.session_id, s);
    }
    return map;
  }, [sessionsData]);

  // Auto-select most recent active session if none active
  useEffect(() => {
    if (activeSessionId || activeTerminalTabId !== null || !sessionsData?.sessions?.length) return;
    const firstActive = sessionsData.sessions.find((s) => !s.archived_at);
    if (firstActive) {
      selectSession(firstActive.session_id);
    }
  }, [activeSessionId, activeTerminalTabId, sessionsData, selectSession]);

  // Global keyboard shortcuts aligned with TUI & modern desktop agents
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setActiveModal("palette");
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        setActiveModal("search");
      } else if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "b") {
        e.preventDefault();
        const st = useAppStore.getState();
        st.setSidebarOpen(!st.sidebarOpen);
      } else if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key === "\\") {
        e.preventDefault();
        const st = useAppStore.getState();
        st.setRightDrawerOpen(!st.rightDrawerOpen);
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "m") {
        e.preventDefault();
        const st = useAppStore.getState();
        if (st.viewMode === "files" || st.viewMode === "git") {
          st.setViewMode("chat");
        } else {
          st.setViewMode(st.rightDrawerTab === "diff" ? "git" : "files");
        }
      } else if (
        (e.ctrlKey && !e.metaKey && !e.altKey && e.key === "`") ||
        ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "j")
      ) {
        e.preventDefault();
        const st = useAppStore.getState();
        if (st.activeTerminalTabId) {
          st.setViewMode("chat");
          st.setTerminalDockOpen(true);
        } else if (st.viewMode === "terminal") {
          st.setViewMode("chat");
        } else if (st.viewMode !== "chat") {
          st.setViewMode("chat");
          st.setTerminalDockOpen(true);
        } else {
          st.toggleTerminalDock();
        }
      } else if (e.ctrlKey && !e.metaKey && !e.altKey && e.key.toLowerCase() === "o") {
        e.preventDefault();
        cycleDetailLevel();
      } else if (e.ctrlKey && !e.metaKey && !e.altKey && e.key.toLowerCase() === "g") {
        e.preventDefault();
        setViewMode(useAppStore.getState().viewMode === "board" ? "chat" : "board");
      } else if (e.altKey && !e.ctrlKey && !e.metaKey && /^[1-9]$/.test(e.key)) {
        const activeEl = document.activeElement as HTMLElement | null;
        const isEditable =
          activeEl &&
          (activeEl.tagName === "INPUT" ||
            activeEl.tagName === "TEXTAREA" ||
            activeEl.isContentEditable ||
            Boolean(activeEl.closest(".cm-editor")));
        if (!isEditable) {
          const idx = Number(e.key) - 1;
          const st = useAppStore.getState();
          if (idx < st.openTabs.length) {
            e.preventDefault();
            selectSession(st.openTabs[idx]);
          } else {
            const termTab = st.openTerminalTabs[idx - st.openTabs.length];
            if (termTab) {
              e.preventDefault();
              st.selectTerminalTab(termTab.id);
            }
          }
        }
      } else if (e.key === "Escape" && useAppStore.getState().activeModal) {
        setActiveModal(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [cycleDetailLevel, setActiveModal, setViewMode, selectSession]);

  const remoteHost = storeRemoteHost || auth?.remote || null;
  useEffect(() => {
    document.title = remoteHost ? `Praxis · ${remoteHost}` : "Praxis · Workbench";
  }, [remoteHost]);

  const activeSummary = activeSessionId ? sessionsById.get(activeSessionId) : undefined;
  const activeWorkspace =
    activeSummary?.workspace || selectedWorkspace || auth?.default_workspace || "";

  // Reconcile persisted standalone terminal tabs against live daemon PTYs on connect/reconnect
  useEffect(() => {
    if (!auth?.authenticated || connectionState !== "connected") return;
    const snapshotIds = new Set(useAppStore.getState().openTerminalTabs.map((t) => t.id));
    if (snapshotIds.size === 0) return;
    let cancelled = false;
    void rpc
      .call("terminal/list", {})
      .then((res) => {
        if (cancelled) return;
        const list = res.terminals ?? [];
        const byId = new Map(list.map((t) => [t.terminal_id, t]));
        pruneTerminalTabs(new Set(byId.keys()), snapshotIds);
        for (const tab of useAppStore.getState().openTerminalTabs) {
          const info = byId.get(tab.id);
          if (info) {
            const nextTitle = info.title || shortShell(info.shell);
            if (nextTitle && nextTitle !== tab.title) {
              updateTerminalTabTitle(tab.id, nextTitle);
            }
          }
        }
      })
      .catch(() => {
        // ignore transient failure
      });
    return () => {
      cancelled = true;
    };
  }, [auth?.authenticated, connectionState, pruneTerminalTabs, updateTerminalTabTitle]);

  const createStandaloneTerminal = useCallback(
    async (targetWorkspace?: string) => {
      const workspace =
        targetWorkspace ||
        selectedWorkspace ||
        activeSummary?.workspace ||
        defaultWorkspace ||
        auth?.default_workspace ||
        "";
      if (!workspace) {
        useAppStore.getState().pushToast("warn", "没有可用工作区，无法创建终端");
        return;
      }
      try {
        const info = await rpc.call("terminal/create", {
          workspace,
          cols: 120,
          rows: 32,
        });
        openTerminalTab({
          id: info.terminal_id,
          title: info.title || shortShell(info.shell),
          workspace: info.workspace,
        });
      } catch (err) {
        useAppStore
          .getState()
          .pushToast("error", `创建终端失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    },
    [selectedWorkspace, activeSummary?.workspace, defaultWorkspace, auth?.default_workspace, openTerminalTab],
  );

  const handleCloseTerminalTab = useCallback(
    (terminalId: string) => {
      closeTerminalTab(terminalId);
      void rpc.call("terminal/close", { terminal_id: terminalId }).catch(() => {});
    },
    [closeTerminalTab],
  );

  const activeTerminalTab = useMemo(
    () =>
      activeTerminalTabId
        ? (openTerminalTabs.find((t) => t.id === activeTerminalTabId) ?? null)
        : null,
    [activeTerminalTabId, openTerminalTabs],
  );
  const { data: activeShowRaw } = useQuery({
    queryKey: ["session-show", activeSessionId],
    queryFn: () => rpc.call("session/show", { session_id: activeSessionId! }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected" && Boolean(activeSessionId),
  });
  const { data: activeUsageRaw } = useQuery({
    queryKey: ["session-usage", activeSessionId],
    queryFn: () => rpc.call("session/usage", { session_id: activeSessionId! }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected" && Boolean(activeSessionId),
  });
  const { data: activeGitInfo } = useQuery({
    queryKey: ["workspace-git", activeWorkspace],
    queryFn: () => rpc.call("workspace/git", { workspace: activeWorkspace }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected" && Boolean(activeWorkspace),
  });
  const { data: activeGitStatus, refetch: refetchActiveGitStatus } = useQuery({
    queryKey: ["workspace-git-status", activeWorkspace],
    queryFn: () => rpc.call("workspace/gitStatus", { workspace: activeWorkspace }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected" && Boolean(activeWorkspace),
  });
  const [gitMenuBusy, setGitMenuBusy] = useState(false);
  const [unarchiveBusy, setUnarchiveBusy] = useState(false);

  const handleUnarchiveActive = useCallback(async () => {
    if (!activeSessionId || unarchiveBusy) return;
    setUnarchiveBusy(true);
    try {
      await rpc.call("session/archive", {
        session_id: activeSessionId,
        archived: false,
      });
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      useAppStore.getState().pushToast("ok", "已取消归档");
    } catch (err) {
      useAppStore
        .getState()
        .pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setUnarchiveBusy(false);
    }
  }, [activeSessionId, unarchiveBusy, queryClient]);

  const quickGitOp = useCallback(
    async (kind: "pull" | "push") => {
      if (!activeWorkspace) return;
      setGitMenuBusy(true);
      try {
        const res = await rpc.call(
          "workspace/gitAction",
          kind === "pull"
            ? { workspace: activeWorkspace, action: "pull", rebase: false }
            : {
                workspace: activeWorkspace,
                action: "push",
                set_upstream: !activeGitStatus?.upstream,
              },
        );
        useAppStore.getState().pushToast("ok", res.summary || `git ${kind} 成功`);
        void refetchActiveGitStatus();
        void queryClient.invalidateQueries({ queryKey: ["workspace-diff", activeWorkspace] });
      } catch (err) {
        useAppStore
          .getState()
          .pushToast("error", `git ${kind} 失败: ${err instanceof Error ? err.message : String(err)}`);
      } finally {
        setGitMenuBusy(false);
      }
    },
    [activeWorkspace, activeGitStatus?.upstream, refetchActiveGitStatus, queryClient],
  );
  const activeShow = (activeShowRaw ?? {}) as Record<string, unknown>;
  const activeUsage = (activeUsageRaw ?? {}) as Record<string, unknown>;
  const activeMode =
    typeof activeShow.mode === "string" ? activeShow.mode : undefined;
  const activeModel =
    liveMeta.model || (typeof activeShow.model === "string" ? activeShow.model : "");
  const activeEffort =
    liveMeta.effort || (typeof activeShow.effort === "string" ? activeShow.effort : "");
  const activePermPreset =
    activeShow.permissions && typeof activeShow.permissions === "object"
      ? String((activeShow.permissions as Record<string, unknown>).preset ?? "")
      : "";
  const usageCtx =
    activeUsage.context && typeof activeUsage.context === "object"
      ? (activeUsage.context as Record<string, unknown>)
      : undefined;
  const ctxWindow = Number(
    usageCtx?.effective_context_window ??
      usageCtx?.context_window ??
      activeShow.context_window ??
      0,
  );
  const ctxUsed = Number(
    usageCtx?.measured_input_tokens ?? usageCtx?.estimated_tokens ?? 0,
  );
  const ctxPct = ctxWindow > 0 ? Math.min(100, Math.round((ctxUsed / ctxWindow) * 100)) : null;
  const sessionCostLabel = formatCost(activeSummary?.own_cost_usd);
  const activeLive = useMemo<LiveSessionState | null>(
    () =>
      activeSessionId
        ? {
            ...createEmptyLiveSession(activeSessionId),
            busy: liveMeta.busy,
            turnId: liveMeta.turnId,
            model: liveMeta.model,
            effort: liveMeta.effort,
            paused: liveMeta.paused,
            pending: liveMeta.pending,
            btw: liveMeta.btw,
            detachedWindow: liveMeta.detachedWindow,
          }
        : null,
    [activeSessionId, liveMeta],
  );
  const decisionCount = Object.keys(decisions).length;

  const cancelBtwFor = useCallback(async (sessionId: string, clearTopic = false) => {
    const entry = btwSubsRef.current.get(sessionId);
    const nextGen = (entry?.gen ?? 0) + 1;
    const oldSub = entry?.sub ?? null;
    btwSubsRef.current.set(sessionId, { sub: null, gen: nextGen });
    const reqId = useAppStore.getState().sessions[sessionId]?.btw.requestId;
    if (oldSub) {
      await oldSub.unsubscribe().catch(() => {});
    }
    if (reqId) {
      await rpc
        .call("session/btwCancel", { session_id: sessionId, request_id: reqId })
        .catch(() => {});
    }
    if (clearTopic) {
      useAppStore.getState().clearBtw(sessionId);
    } else {
      useAppStore.getState().failBtwRequest(sessionId, "已取消");
    }
  }, []);

  const startBtw = useCallback(
    async (question: string) => {
      if (!activeSessionId) return;
      const targetSid = activeSessionId;
      const store = useAppStore.getState();
      const prevTurns = (store.sessions[targetSid]?.btw.turns ?? []).filter(
        (t) => t.question && t.answer,
      );
      const reqId = newClientMsgId();
      const prevEntry = btwSubsRef.current.get(targetSid);
      const gen = (prevEntry?.gen ?? 0) + 1;
      btwSubsRef.current.set(targetSid, { sub: null, gen });
      if (prevEntry?.sub) {
        await prevEntry.sub.unsubscribe().catch(() => {});
      }

      store.startBtwRequest(targetSid, question, reqId);
      let finishedEarly = false;
      try {
        const sub = await rpc.subscribe(
          "session/btwSubscribe",
          {
            session_id: targetSid,
            workspace: activeWorkspace || undefined,
            question,
            history: prevTurns,
            request_id: reqId,
          },
          (notif) => {
            const curEntry = btwSubsRef.current.get(targetSid);
            if (!curEntry || curEntry.gen !== gen) return;
            const st = useAppStore.getState();
            const finishSub = () => {
              finishedEarly = true;
              const s = curEntry.sub;
              curEntry.sub = null;
              if (s) void s.unsubscribe().catch(() => {});
            };
            if (notif.type === "delta") st.appendBtwDelta(targetSid, notif.text);
            else if (notif.type === "reset") st.resetBtwStream(targetSid);
            else if (notif.type === "done") {
              st.finishBtwRequest(targetSid, notif.text);
              finishSub();
            } else if (notif.type === "cancelled") {
              st.failBtwRequest(targetSid, "已取消");
              finishSub();
            } else if (notif.type === "error") {
              st.failBtwRequest(targetSid, notif.message);
              finishSub();
            }
          },
        );
        const curEntry = btwSubsRef.current.get(targetSid);
        if (finishedEarly || !curEntry || curEntry.gen !== gen) {
          await sub.unsubscribe().catch(() => {});
          return;
        }
        curEntry.sub = sub;
      } catch (err) {
        const curEntry = btwSubsRef.current.get(targetSid);
        if (curEntry && curEntry.gen === gen) {
          useAppStore
            .getState()
            .failBtwRequest(targetSid, err instanceof Error ? err.message : String(err));
        }
      }
    },
    [activeSessionId, activeWorkspace],
  );

  const runSlashFromPalette = useCallback(
    (cmdText: string) => {
      const trimmed = cmdText.trim();
      const spaceIdx = trimmed.indexOf(" ");
      const cmd = (spaceIdx >= 0 ? trimmed.slice(0, spaceIdx) : trimmed).toLowerCase();
      const isGlobal = GLOBAL_PALETTE_COMMANDS.has(cmd);
      if ((!activeSessionId || !activeLive) && !isGlobal) return;
      const sid = activeSessionId ?? "";
      const ws = activeWorkspace || selectedWorkspace || auth?.default_workspace || "";
      void executeSlashOrBang(cmdText, {
        sessionId: sid,
        workspace: ws,
        busy: activeLive?.busy ?? false,
        turnId: activeLive?.turnId ?? null,
        currentMode: activeMode,
        onStartBtw: (q) => void startBtw(q),
        onRefreshSession: () => {
          const tasks: Array<Promise<unknown>> = [
            queryClient.invalidateQueries({ queryKey: ["sessions"] }),
          ];
          if (sid) {
            tasks.push(
              queryClient.invalidateQueries({ queryKey: ["session-show", sid] }),
              queryClient.invalidateQueries({ queryKey: ["session-usage", sid] }),
            );
          }
          return Promise.all(tasks);
        },
        onJumpToSeq: (targetSid, seq) => void syncRef.current?.jumpToSeq(targetSid, seq),
      }).catch((err) => {
        useAppStore
          .getState()
          .pushToast("error", err instanceof Error ? err.message : String(err));
      });
    },
    [
      activeSessionId,
      activeLive,
      activeWorkspace,
      selectedWorkspace,
      auth?.default_workspace,
      activeMode,
      startBtw,
      queryClient,
    ],
  );

  const handleLogout = useCallback(async () => {
    await logout();
    setAuth((prev) => (prev ? { ...prev, authenticated: false } : prev));
  }, []);

  if (authLoading) {
    return (
      <div className="flex h-full items-center justify-center text-xs" style={{ color: "var(--text-muted)" }}>
        正在连接 Praxis Web...
      </div>
    );
  }

  if (!auth?.authenticated) {
    return (
      <LoginView
        version={auth?.version}
        remote={auth?.remote}
        onAuthenticated={() => void checkAuth()}
      />
    );
  }

  const connColor =
    connectionState === "connected"
      ? "var(--ok)"
      : connectionState === "reconnecting" || connectionState === "connecting"
        ? "var(--warn)"
        : "var(--danger)";

  const drawerTabs: Array<{ id: RightDrawerTab; label: string; icon: React.ReactNode; badge?: number }> = [
    { id: "overview", label: "概览", icon: <SlidersHorizontal size={13} /> },
    {
      id: "decisions",
      label: "审批",
      icon: <AlertTriangle size={13} />,
      badge: decisionCount || undefined,
    },
    { id: "files", label: "文件", icon: <FileCode2 size={13} /> },
    { id: "diff", label: "Diff", icon: <FileDiff size={13} /> },
    { id: "jobs", label: "作业", icon: <Terminal size={13} /> },
    { id: "web", label: "交接", icon: <Globe size={13} /> },
  ];

  const gitDirtyCount =
    (activeGitStatus?.staged?.length ?? 0) +
    (activeGitStatus?.unstaged?.length ?? 0) +
    (activeGitStatus?.untracked?.length ?? 0);

  const stageNavItems = [
    ["chat", "对话", <MessageSquare key="c" size={12} />, 0],
    ["forum", "论坛", <MessageSquareText key="fo" size={12} />, forumUnreadCount],
    ["files", "文件", <FileCode2 key="f" size={12} />, 0],
    ["git", "Git", <FileDiff key="g" size={12} />, gitDirtyCount],
    ["terminal", "终端", <Terminal key="t" size={12} />, 0],
    ["board", "看板", <LayoutGrid key="b" size={12} />, 0],
  ] as const;

  return (
    <div
      className="flex h-full min-h-0 w-full flex-col overflow-hidden"
      style={{ background: "var(--bg-shell)" }}
    >
      {/* Top Bar (translucent architectural hairline header + OpenHands-style center mode switcher) */}
      <header
        className="glass-surface flex min-h-10 shrink-0 items-center justify-between gap-1.5 border-b px-2 pt-[env(safe-area-inset-top)] pb-0.5 text-xs sm:min-h-11 sm:gap-2 sm:px-2.5 sm:pb-0"
        style={{
          borderColor: "var(--border-subtle)",
        }}
      >
        <div className="flex min-w-0 flex-1 items-center gap-1">
          <button
            type="button"
            onClick={() => setSidebarOpen(!sidebarOpen)}
            className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:h-7 sm:w-7"
            style={{ color: sidebarOpen ? "var(--signal)" : "var(--text-secondary)" }}
            title="收起/展开左侧栏 (Cmd/Ctrl+B)"
            aria-label="切换左侧栏"
          >
            <PanelLeft size={15} />
          </button>

          {/* Open session & standalone terminal tabs */}
          <div className="praxis-no-scrollbar flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
            {openTabs.map((tid) => {
              const s = sessionsById.get(tid);
              const active = tid === activeSessionId && !activeTerminalTabId;
              return (
                <div
                  key={tid}
                  ref={active ? activeTabRef : undefined}
                  className={`group flex h-8 max-w-[132px] shrink-0 items-center gap-1 rounded-md border px-2 py-0.5 sm:h-auto sm:max-w-[196px] sm:py-1 ${active ? "praxis-tab-active" : ""}`}
                  style={{
                    background: active ? "var(--bg-surface)" : "transparent",
                    borderColor: active ? "var(--border-default)" : "transparent",
                  }}
                >
                  <button
                    type="button"
                    onClick={() => {
                      selectSession(tid);
                      if (viewMode === "board" || viewMode === "forum") setViewMode("chat");
                    }}
                    className="flex min-w-0 items-center gap-1.5 truncate text-left"
                  >
                    <span className="truncate font-medium">
                      {s?.name || s?.title || tid.slice(0, 8)}
                    </span>
                    {s?.backend === "acp" && (
                      <span
                        className="mono shrink-0 rounded px-1 text-[10px]"
                        style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                      >
                        {s.backend_profile || "acp"}
                      </span>
                    )}
                  </button>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      closeTab(tid);
                    }}
                    className="-mr-1 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded opacity-70 hover:bg-[var(--bg-hover)] hover:opacity-100 sm:mr-0 sm:h-5 sm:w-5 sm:opacity-60"
                    aria-label="关闭标签页"
                  >
                    <X size={11} />
                  </button>
                </div>
              );
            })}

            {openTerminalTabs.map((t) => {
              const active = t.id === activeTerminalTabId;
              return (
                <div
                  key={t.id}
                  ref={active ? activeTabRef : undefined}
                  className={`group flex h-8 max-w-[132px] shrink-0 items-center gap-1 rounded-md border px-2 py-0.5 sm:h-auto sm:max-w-[160px] sm:py-1 ${active ? "praxis-tab-active" : ""}`}
                  style={{
                    background: active ? "var(--bg-surface)" : "transparent",
                    borderColor: active ? "var(--border-default)" : "transparent",
                  }}
                >
                  <button
                    type="button"
                    onClick={() => selectTerminalTab(t.id)}
                    className="flex min-w-0 items-center gap-1.5 truncate text-left"
                    title={`${t.title} · ${t.workspace}`}
                  >
                    <Terminal
                      size={12}
                      className="shrink-0"
                      style={{ color: active ? "var(--signal)" : "var(--accent)" }}
                    />
                    <span className="mono truncate font-medium">{t.title}</span>
                  </button>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      handleCloseTerminalTab(t.id);
                    }}
                    className="-mr-1 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded opacity-70 hover:bg-[var(--bg-hover)] hover:opacity-100 sm:mr-0 sm:h-5 sm:w-5 sm:opacity-60"
                    aria-label="关闭终端标签页"
                  >
                    <X size={11} />
                  </button>
                </div>
              );
            })}
          </div>

          <button
            type="button"
            onClick={() => void createStandaloneTerminal()}
            className="inline-flex h-8 shrink-0 items-center justify-center gap-0.5 rounded-md px-1.5 hover:bg-[var(--bg-hover)] sm:h-7"
            style={{ color: "var(--accent)" }}
            title="新建独立终端标签页"
            aria-label="新建独立终端标签页"
          >
            <Terminal size={12} />
            <Plus size={10} />
          </button>
        </div>

        {/* Center Segmented Workspace Stage Switcher (Chat | Files | Git | Board) */}
        <nav
          aria-label="主工作台视图切换"
          className="hidden shrink-0 items-center gap-0.5 rounded-lg border p-0.5 lg:flex"
          style={{
            background: "var(--bg-shell)",
            borderColor: "var(--border-default)",
          }}
        >
          {stageNavItems.map(([id, label, icon, badge]) => {
            const active = !activeTerminalTab && viewMode === id;
            return (
              <button
                key={id}
                type="button"
                onClick={() => setViewMode(id)}
                title={label}
                className="inline-flex items-center gap-1 rounded-md px-1.5 py-1 text-xs font-medium xl:gap-1.5 xl:px-2.5"
                style={{
                  background: active ? "var(--bg-surface)" : "transparent",
                  color: active ? "var(--text-primary)" : "var(--text-secondary)",
                  boxShadow: active ? "0 1px 2px rgba(0,0,0,0.08)" : "none",
                }}
              >
                <span style={{ color: active ? "var(--signal)" : "currentColor" }}>{icon}</span>
                <span>{label}</span>
                {badge > 0 && (
                  <span
                    className="tabular rounded-full px-1.5 text-[10px]"
                    style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                  >
                    {badge}
                  </span>
                )}
              </button>
            );
          })}
        </nav>

        {/* Right toolbar controls */}
        <div className="flex shrink-0 items-center gap-0.5 sm:gap-1 lg:gap-0.5 xl:gap-1">
          {remoteHost && (
            <span
              className="mono hidden max-w-[96px] items-center truncate rounded-md border px-2 py-0.5 text-[11px] xl:inline-flex xl:max-w-[140px]"
              style={{
                background: "var(--accent-soft)",
                borderColor: "var(--accent-border)",
                color: "var(--accent)",
              }}
              title={`远端主机: ${remoteHost}`}
            >
              SSH · {remoteHost}
            </span>
          )}

          {decisionCount > 0 && (
            <button
              type="button"
              onClick={() => openRightTab("decisions")}
              className="inline-flex h-8 min-w-8 items-center justify-center gap-1 rounded-md border px-1.5 font-medium sm:h-7 sm:min-w-0 sm:px-2"
              style={{
                background: "var(--warn-soft)",
                borderColor: "var(--warn)",
                color: "var(--warn)",
              }}
              title={`${decisionCount} 项待决定审批`}
              aria-label={`${decisionCount} 项待决定审批`}
            >
              <AlertTriangle size={12} />
              <span className="tabular">{decisionCount}</span>
              <span className="hidden sm:inline lg:hidden xl:inline">待决定</span>
            </button>
          )}

          <div className="contents lg:[&>div>button]:w-7 lg:[&>div>button]:px-0 lg:[&>div>button>span]:hidden lg:[&>div>button>svg:last-child]:hidden xl:[&>div>button]:w-auto xl:[&>div>button]:px-2 xl:[&>div>button>span]:inline xl:[&>div>button>svg:last-child]:inline">
            <DetailMenu />
          </div>

          {activeSessionId && (
            <button
              type="button"
              onClick={() => setActiveModal("outline")}
              className="hidden h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)] md:inline-flex"
              title="回复大纲 (/outline)"
              aria-label="回复大纲"
            >
              <ListTree size={14} />
            </button>
          )}

          <button
            type="button"
            onClick={() => setActiveModal("palette")}
            className="inline-flex h-8 w-8 items-center justify-center gap-1 rounded border hover:bg-[var(--bg-hover)] sm:h-7 sm:w-auto sm:px-2"
            style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
            title="命令面板 (Cmd+K)"
            aria-label="命令面板"
          >
            <Command size={12} />
            <span className="hidden sm:inline">K</span>
          </button>

          <button
            type="button"
            onClick={() => openStatusTab("auth")}
            className="hidden h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:inline-flex"
            title="Provider、账户与配额设置 (/auth)"
            aria-label="Provider 与账户设置"
          >
            <Settings size={14} />
          </button>

          <button
            type="button"
            onClick={() => setActiveModal("status")}
            className="hidden h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:inline-flex"
            title="系统状态与日志 (/status)"
            aria-label="系统状态与日志"
          >
            <Activity size={14} style={{ color: connColor }} />
          </button>

          <NotificationCenter />

          <ThemeMenu onLogout={!auth.no_auth ? handleLogout : undefined} />

          <button
            type="button"
            onClick={() => setActiveModal("help")}
            className="hidden h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:inline-flex"
            title="帮助"
            aria-label="帮助"
          >
            <HelpCircle size={14} />
          </button>

          <button
            type="button"
            onClick={() => setRightDrawerOpen(!rightDrawerOpen)}
            className="inline-flex h-8 w-8 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:h-7 sm:w-7"
            style={{ color: rightDrawerOpen ? "var(--accent)" : "var(--text-secondary)" }}
            title="收起/展开右侧工作台 (Cmd/Ctrl+\)"
            aria-label="切换右侧工作台"
          >
            <PanelRight size={14} />
          </button>

          {!auth.no_auth && (
            <button
              type="button"
              onClick={() => void handleLogout()}
              className="hidden h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:inline-flex"
              title="退出登录"
              aria-label="退出登录"
            >
              <LogOut size={13} />
            </button>
          )}
        </div>
      </header>

      {/* Mobile & Tablet Workspace Stage Switcher (< 1024px) */}
      <nav
        aria-label="移动端视图切换"
        className="glass-surface flex shrink-0 items-center border-b px-2 py-1 text-xs lg:hidden"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div
          className="grid w-full grid-cols-6 gap-0.5 rounded-lg border p-0.5"
          style={{
            background: "var(--bg-shell)",
            borderColor: "var(--border-default)",
          }}
        >
          {stageNavItems.map(([id, label, icon, badge]) => {
            const active = !activeTerminalTab && viewMode === id;
            return (
              <button
                key={id}
                type="button"
                onClick={() => setViewMode(id)}
                className="inline-flex min-h-8 min-w-0 items-center justify-center gap-0.5 rounded-md px-0.5 py-0.5 text-[11px] font-medium sm:gap-1 sm:px-2 sm:text-xs"
                style={{
                  background: active ? "var(--bg-surface)" : "transparent",
                  color: active ? "var(--text-primary)" : "var(--text-secondary)",
                  boxShadow: active ? "0 1px 2px rgba(0,0,0,0.08)" : "none",
                }}
              >
                <span className="shrink-0" style={{ color: active ? "var(--signal)" : "currentColor" }}>
                  {icon}
                </span>
                <span className="truncate">{label}</span>
                {badge > 0 && (
                  <span
                    className="tabular shrink-0 rounded-full px-1 text-[9px] sm:text-[10px]"
                    style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                  >
                    {badge > 99 ? "99+" : badge}
                  </span>
                )}
              </button>
            );
          })}
        </div>
      </nav>

      {/* Main Workspace Area: Recessed Japanese Architectural Tray + Sculpted Floating Panels */}
      <div className="relative flex min-h-0 flex-1 overflow-hidden md:p-2 md:gap-1.5">
        {/* Left Sidebar (overlay on narrow screens, recessed tray column on desktop) */}
        {sidebarOpen && (
          <>
            <div
              className="fixed inset-0 z-20 touch-none bg-black/45 md:hidden"
              onClick={() => setSidebarOpen(false)}
            />
            <div
              className="praxis-sidebar-shell fixed inset-y-0 left-0 z-30 flex w-[272px] shrink-0 flex-col pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] md:static md:z-auto md:w-[var(--sidebar-w)] md:pt-0 md:pb-0"
              style={{
                ["--sidebar-w" as string]: `${sidebarWidth}px`,
                background: "var(--bg-shell)",
              }}
            >
              <Sidebar />
            </div>
            <ResizeHandle
              side="left"
              width={sidebarWidth}
              min={210}
              max={440}
              defaultWidth={272}
              onResize={setSidebarWidth}
              label="调整左侧栏宽度"
            />
          </>
        )}

        {/* Center Sculpted Floating Stage: Chat OR Full-Screen File Studio OR Full-Screen Git OR Board */}
        <main
          className="praxis-stage-frame flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden md:rounded-[14px] md:border"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          {activeTerminalTab ? (
            <Suspense fallback={<PanelFallback />}>
              <TerminalPanel
                key={activeTerminalTab.id}
                workspace={activeTerminalTab.workspace}
                sessionId={activeSessionId}
                standaloneTerminalId={activeTerminalTab.id}
                fullScreen
                onStandaloneClosed={(id) => handleCloseTerminalTab(id)}
                onStandaloneReplaced={(oldId, info) => {
                  const replaced = replaceTerminalTab(oldId, {
                    id: info.terminal_id,
                    title: info.title || shortShell(info.shell),
                    workspace: info.workspace,
                  });
                  if (!replaced) {
                    void rpc.call("terminal/close", { terminal_id: info.terminal_id }).catch(() => {});
                  }
                }}
              />
            </Suspense>
          ) : viewMode === "forum" ? (
            <Suspense fallback={<PanelFallback />}>
              <ForumView />
            </Suspense>
          ) : viewMode === "board" ? (
            <Suspense fallback={<PanelFallback />}>
              <BoardView />
            </Suspense>
          ) : viewMode === "files" ? (
            <Suspense fallback={<PanelFallback />}>
              <FileWorkbenchPanel
                key={`fs-${activeWorkspace}`}
                sessionId={activeSessionId ?? ""}
                workspace={activeWorkspace}
                fullScreen
                onToggleFullScreen={() => toggleStudioFullscreen("files")}
              />
            </Suspense>
          ) : viewMode === "git" ? (
            <Suspense fallback={<PanelFallback />}>
              <DiffPanel
                workspace={activeWorkspace}
                sessionId={activeSessionId}
                fullScreen
                onToggleFullScreen={() => toggleStudioFullscreen("git")}
              />
            </Suspense>
          ) : viewMode === "terminal" ? (
            <Suspense fallback={<PanelFallback />}>
              <TerminalPanel
                workspace={activeWorkspace}
                sessionId={activeSessionId}
                fullScreen
                autoSpawnIfEmpty
                onToggleFullScreen={() => {
                  setViewMode("chat");
                  setTerminalDockOpen(true);
                }}
              />
            </Suspense>
          ) : activeSessionId && activeLive ? (
            <>
              {/* Floating Session Identity Strip + Quick Git Pull/Push (opencode-v2 inspired) */}
              <div className="relative z-10 shrink-0">
                <div
                  className="flex items-center justify-between gap-2 px-3 py-1 text-xs sm:px-6 sm:py-2"
                  style={{ background: "var(--bg-canvas)" }}
                >
                  <div className="flex min-w-0 items-center gap-1.5 sm:gap-2">
                    <span className="truncate font-semibold tracking-tight">
                      {activeSummary?.name || activeSummary?.title || "新对话"}
                    </span>
                    {activeGitStatus?.is_repo && activeGitStatus.branch && (
                      <button
                        type="button"
                        onClick={() => setViewMode("git")}
                        className="mono inline-flex min-w-0 shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                        style={{
                          borderColor: gitDirtyCount > 0 ? "var(--signal-border)" : "var(--border-subtle)",
                          background: gitDirtyCount > 0 ? "var(--signal-soft)" : "var(--bg-surface)",
                          color: gitDirtyCount > 0 ? "var(--signal)" : "var(--text-secondary)",
                        }}
                        title="点击打开全屏 Git & Diff 控制中心"
                      >
                        <GitBranch size={11} className="shrink-0" />
                        <span className="max-w-[92px] truncate sm:max-w-[200px]">
                          {activeGitStatus.branch}
                        </span>
                        {gitDirtyCount > 0 && <span className="tabular">· {gitDirtyCount}</span>}
                        {(activeGitStatus.ahead > 0 || activeGitStatus.behind > 0) && (
                          <span className="tabular">
                            ↑{activeGitStatus.ahead}↓{activeGitStatus.behind}
                          </span>
                        )}
                      </button>
                    )}
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    {activeGitStatus?.is_repo && (
                      <>
                        <button
                          type="button"
                          disabled={gitMenuBusy}
                          onClick={() => void quickGitOp("pull")}
                          className="hidden items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40 sm:inline-flex"
                          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                          title="快速执行 git pull --ff-only"
                        >
                          <ArrowDownToLine size={11} />
                          <span>Pull</span>
                        </button>
                        <button
                          type="button"
                          disabled={gitMenuBusy}
                          onClick={() => void quickGitOp("push")}
                          className="hidden items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40 sm:inline-flex"
                          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                          title="快速执行 git push"
                        >
                          <ArrowUpFromLine size={11} />
                          <span>Push</span>
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      onClick={() => window.dispatchEvent(new CustomEvent("praxis:open-timeline-search"))}
                      className="inline-flex h-7 w-7 items-center justify-center gap-1 rounded-md border text-[11px] hover:bg-[var(--bg-hover)] sm:h-auto sm:w-auto sm:px-2 sm:py-0.5"
                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                      title="搜本会话 (Cmd/Ctrl+F)"
                      aria-label="搜本会话"
                    >
                      <Search size={12} />
                      <span className="hidden sm:inline">搜本会话</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setActiveModal("outline")}
                      className="inline-flex h-7 w-7 items-center justify-center gap-1 rounded-md border text-[11px] hover:bg-[var(--bg-hover)] md:hidden"
                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                      title="回复大纲 (/outline)"
                      aria-label="回复大纲"
                    >
                      <ListTree size={12} />
                    </button>
                    <button
                      type="button"
                      onClick={() => setViewMode("files")}
                      className="hidden items-center justify-center gap-1 rounded-md border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] lg:inline-flex"
                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                      title="全屏打开文件工作台 (Cmd/Ctrl+Shift+M)"
                      aria-label="全屏打开文件工作台"
                    >
                      <FileCode2 size={12} />
                      <span>全屏文件</span>
                    </button>
                  </div>
                </div>
                {viewMode === "chat" && activeSummary?.archived_at != null && (
                  <div
                    className="flex min-w-0 items-center justify-between gap-2 border-y px-3 py-1.5 text-xs sm:px-6"
                    style={{
                      background: "var(--bg-elevated)",
                      borderColor: "var(--border-subtle)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    <div className="flex min-w-0 items-center gap-1.5">
                      <Archive size={13} className="shrink-0" style={{ color: "var(--accent)" }} />
                      <span className="shrink-0 font-medium" style={{ color: "var(--text-primary)" }}>
                        此会话已归档
                      </span>
                      <span
                        className="hidden truncate text-[11px] sm:inline"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        · 不会出现在默认会话列表中
                      </span>
                    </div>
                    <button
                      type="button"
                      disabled={unarchiveBusy}
                      onClick={() => void handleUnarchiveActive()}
                      className="inline-flex shrink-0 items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--accent-border)",
                        color: "var(--accent)",
                      }}
                    >
                      <ArchiveRestore size={12} className="shrink-0" />
                      <span>取消归档</span>
                    </button>
                  </div>
                )}
                <div className="praxis-scroll-fade pointer-events-none absolute inset-x-0 -bottom-3 h-3" />
              </div>

              <Timeline
                key={activeSessionId}
                sessionId={activeSessionId}
                workspace={activeWorkspace}
                onLoadOlder={() => void syncRef.current?.loadOlderPage(activeSessionId)}
                onReloadLatest={() => void syncRef.current?.reloadLatestPage(activeSessionId)}
              />
              <BtwDrawer
                sessionId={activeSessionId}
                workspace={activeWorkspace}
                btw={activeLive.btw}
                onAsk={(q) => void startBtw(q)}
                onCancel={() => void cancelBtwFor(activeSessionId, false)}
                onClear={() => void cancelBtwFor(activeSessionId, true)}
              />
              <Composer
                sessionId={activeSessionId}
                workspace={activeWorkspace}
                isAcp={activeSummary?.backend === "acp"}
                currentMode={activeMode}
                live={activeLive}
                activeShow={activeShow as Record<string, unknown> | null}
                activeUsage={activeUsage as Record<string, unknown> | null}
                onStartBtw={(q) => void startBtw(q)}
                onJumpToSeq={(sid, seq) => void syncRef.current?.jumpToSeq(sid, seq)}
                onRefreshSession={() =>
                  Promise.all([
                    queryClient.invalidateQueries({ queryKey: ["sessions"] }),
                    queryClient.invalidateQueries({
                      queryKey: ["session-show", activeSessionId],
                    }),
                    queryClient.invalidateQueries({
                      queryKey: ["session-usage", activeSessionId],
                    }),
                  ])
                }
              />
              {/* Dockable Bottom PTY Terminal */}
              {terminalDockOpen && (
                <>
                  <TerminalDockHandle
                    height={terminalDockHeight}
                    min={140}
                    max={520}
                    defaultHeight={260}
                    onResize={setTerminalDockHeight}
                  />
                  <div
                    className="max-h-[45dvh] shrink-0 overflow-hidden"
                    style={{ height: `${terminalDockHeight}px` }}
                  >
                    <Suspense fallback={<PanelFallback />}>
                      <TerminalPanel
                        workspace={activeWorkspace}
                        sessionId={activeSessionId}
                        autoSpawnIfEmpty
                        onToggleFullScreen={() => {
                          setTerminalDockOpen(false);
                          setViewMode("terminal");
                        }}
                        onCloseDock={() => setTerminalDockOpen(false)}
                      />
                    </Suspense>
                  </div>
                </>
              )}
              {/* Compact bottom status bar (remains visible when both panels are collapsed) */}
              <footer
                className="flex min-h-7 shrink-0 items-center justify-between gap-3 border-t px-3 py-1 pb-[max(0.25rem,env(safe-area-inset-bottom))] text-[11px] sm:py-0 sm:pb-[env(safe-area-inset-bottom)]"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                <div className="flex min-w-0 items-center gap-2.5 overflow-hidden">
                  {activeWorkspace && (
                    <button
                      type="button"
                      onClick={() => openRightTab("files")}
                      className="inline-flex min-w-0 items-center gap-1 truncate hover:text-[var(--text-primary)]"
                      title={activeWorkspace}
                    >
                      <FolderGit2 size={11} className="shrink-0" />
                      <span className="truncate">{shortDir(activeWorkspace)}</span>
                    </button>
                  )}
                  {(activeGitStatus?.branch || activeGitInfo?.branch) && (
                    <button
                      type="button"
                      onClick={() => setViewMode("git")}
                      className="mono hidden min-w-0 shrink-0 items-center gap-1 hover:text-[var(--text-primary)] sm:inline-flex"
                      title="点击打开全屏 Git & Diff 控制中心"
                    >
                      <GitBranch size={11} className="shrink-0" />
                      <span className="max-w-[110px] truncate sm:max-w-[200px]">
                        {activeGitStatus?.branch || activeGitInfo?.branch}
                      </span>
                    </button>
                  )}
                  {activeModel && (
                    <button
                      type="button"
                      onClick={() => openRightTab("overview")}
                      className="mono hidden min-w-0 truncate hover:text-[var(--text-primary)] sm:inline"
                      title={`当前模型: ${activeModel}${activeEffort ? ` (${activeEffort})` : ""}`}
                    >
                      {activeModel}
                      {activeEffort ? ` · ${activeEffort}` : ""}
                    </button>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-2.5">
                  <button
                    type="button"
                    onClick={() => {
                      if (window.innerWidth < 768) {
                        setTerminalDockOpen(false);
                        setViewMode("terminal");
                      } else {
                        toggleTerminalDock();
                      }
                    }}
                    className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    style={{
                      color: terminalDockOpen ? "var(--signal)" : "var(--text-secondary)",
                      background: terminalDockOpen ? "var(--signal-soft)" : "transparent",
                    }}
                    title="展开/收起底部终端 (Ctrl+` / ⌘J)"
                    aria-label="切换底部终端"
                  >
                    <Terminal size={11} />
                    <span className="hidden sm:inline">终端</span>
                  </button>
                  {activePermPreset && (
                    <button
                      type="button"
                      onClick={() => openRightTab("overview")}
                      className="hidden hover:text-[var(--text-primary)] md:inline"
                      title="点击调整权限预设"
                    >
                      权限:{activePermPreset}
                    </button>
                  )}
                  {ctxPct !== null && (
                    <button
                      type="button"
                      onClick={() => openRightTab("overview")}
                      className="tabular inline-flex items-center gap-1.5 hover:text-[var(--text-primary)]"
                      title={`上下文使用 ${ctxUsed.toLocaleString()} / ${ctxWindow.toLocaleString()} tokens`}
                    >
                      <span
                        className="inline-block h-1.5 w-10 overflow-hidden rounded-full"
                        style={{ background: "var(--bg-elevated)" }}
                      >
                        <span
                          className="block h-full"
                          style={{
                            width: `${ctxPct}%`,
                            background:
                              ctxPct >= 85
                                ? "var(--danger)"
                                : ctxPct >= 65
                                  ? "var(--warn)"
                                  : "var(--accent)",
                          }}
                        />
                      </span>
                      <span>{ctxPct}%</span>
                    </button>
                  )}
                  {sessionCostLabel && (
                    <span className="tabular hidden sm:inline" title="本会话费用">
                      {sessionCostLabel}
                    </span>
                  )}
                  <button
                    type="button"
                    onClick={() => setActiveModal("status")}
                    className="inline-flex items-center gap-1 hover:text-[var(--text-primary)]"
                    title="连接与守护进程状态"
                    aria-label="连接与守护进程状态"
                  >
                    <span
                      className="inline-block h-1.5 w-1.5 rounded-full"
                      style={{ background: connColor }}
                    />
                    <span className="hidden sm:inline">
                      {connectionState === "connected" ? "已连接" : connectionState}
                    </span>
                  </button>
                </div>
              </footer>
            </>
          ) : (
            <>
              <div className="flex flex-1 flex-col items-center justify-center p-6 pb-[max(1.5rem,env(safe-area-inset-bottom))] text-center text-sm">
                <div className="font-semibold">选择一个会话，或在左侧新建会话</div>
                <p className="mt-1 text-xs" style={{ color: "var(--text-secondary)" }}>
                  按 <kbd className="mono rounded border px-1 py-0.5">Cmd+K</kbd> 打开命令面板，按{" "}
                  <kbd className="mono rounded border px-1 py-0.5">Ctrl+G</kbd> 进入多会话看板，或按{" "}
                  <kbd className="mono rounded border px-1 py-0.5">Ctrl+`</kbd> 打开终端。
                </p>
                <div className="mt-4 flex flex-wrap items-center justify-center gap-2 text-xs">
                  <button
                    type="button"
                    onClick={() => setSidebarOpen(true)}
                    className="inline-flex min-h-9 items-center gap-1.5 rounded-md border px-3.5 py-2 font-medium hover:bg-[var(--bg-hover)]"
                    style={{
                      background: "var(--bg-surface)",
                      borderColor: "var(--border-default)",
                      color: "var(--text-primary)",
                    }}
                  >
                    <PanelLeft size={14} />
                    <span>打开会话列表</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setActiveModal("palette")}
                    className="inline-flex min-h-9 items-center gap-1.5 rounded-md border px-3.5 py-2 font-medium hover:bg-[var(--bg-hover)]"
                    style={{
                      background: "var(--accent-soft)",
                      borderColor: "var(--accent-border)",
                      color: "var(--accent)",
                    }}
                  >
                    <Command size={14} />
                    <span>打开命令面板</span>
                  </button>
                </div>
              </div>
              {terminalDockOpen && (
                <>
                  <TerminalDockHandle
                    height={terminalDockHeight}
                    min={140}
                    max={520}
                    defaultHeight={260}
                    onResize={setTerminalDockHeight}
                  />
                  <div
                    className="max-h-[45dvh] shrink-0 overflow-hidden"
                    style={{ height: `${terminalDockHeight}px` }}
                  >
                    <Suspense fallback={<PanelFallback />}>
                      <TerminalPanel
                        workspace={activeWorkspace}
                        sessionId={activeSessionId}
                        autoSpawnIfEmpty
                        onToggleFullScreen={() => {
                          setTerminalDockOpen(false);
                          setViewMode("terminal");
                        }}
                        onCloseDock={() => setTerminalDockOpen(false)}
                      />
                    </Suspense>
                  </div>
                </>
              )}
            </>
          )}
        </main>

        {/* Right Workbench Drawer (inline + resizable in chat desktop, overlay with backdrop otherwise) */}
        {rightDrawerOpen && (
          <>
            <div
              className={
                viewMode === "chat"
                  ? "fixed inset-0 z-20 touch-none bg-black/35 lg:hidden"
                  : "fixed inset-0 z-20 touch-none bg-black/35"
              }
              onClick={() => setRightDrawerOpen(false)}
            />
            {viewMode === "chat" && (
              <div className="hidden lg:flex">
                <ResizeHandle
                  side="right"
                  width={rightDrawerWidth}
                  min={320}
                  max={720}
                  defaultWidth={400}
                  onResize={setRightDrawerWidth}
                  label="调整右侧工作台宽度"
                />
              </div>
            )}
            <aside
              className={
                viewMode === "chat"
                  ? "praxis-stage-frame fixed inset-y-0 right-0 z-30 flex w-full max-w-[440px] flex-col overflow-hidden border-l pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] lg:static lg:z-auto lg:w-[var(--right-w)] lg:max-w-none lg:shrink-0 lg:rounded-[14px] lg:border lg:pt-0 lg:pb-0"
                  : "praxis-stage-frame fixed inset-y-0 right-0 z-30 flex w-full max-w-[440px] flex-col overflow-hidden border-l pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] shadow-2xl lg:w-[var(--right-w)] lg:max-w-[90vw]"
              }
              style={{
                ["--right-w" as string]: `${rightDrawerWidth}px`,
                background: "var(--bg-surface)",
                borderColor: "var(--border-subtle)",
              }}
            >
              <div
                className="flex items-center justify-between border-b px-2 py-1.5 text-xs"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <div className="flex items-center gap-0.5 overflow-x-auto">
                  {drawerTabs.map((tab) => {
                    const active = rightDrawerTab === tab.id;
                    return (
                      <button
                        key={tab.id}
                        type="button"
                        onClick={() => setRightDrawerTab(tab.id)}
                        className="inline-flex min-h-9 shrink-0 items-center gap-1 rounded px-2 py-1 sm:min-h-0"
                        style={{
                          background: active ? "var(--bg-active)" : "transparent",
                          color: active ? "var(--text-primary)" : "var(--text-secondary)",
                        }}
                      >
                        {tab.icon}
                        <span>{tab.label}</span>
                        {tab.badge ? (
                          <span
                            className="tabular rounded-full px-1.5 text-[10px]"
                            style={{ background: "var(--warn)", color: "var(--text-inverse)" }}
                          >
                            {tab.badge}
                          </span>
                        ) : null}
                      </button>
                    );
                  })}
                </div>
                <button
                  type="button"
                  onClick={() => setRightDrawerOpen(false)}
                  className="inline-flex min-h-9 min-w-9 shrink-0 items-center justify-center rounded p-1.5 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-1"
                  title="收起右侧工作台 (Cmd/Ctrl+\)"
                  aria-label="收起工作台"
                >
                  <PanelRightClose size={14} />
                </button>
              </div>

              <div className="praxis-right-drawer-body overscroll-contain min-h-0 flex-1 overflow-y-auto">
                <Suspense fallback={<PanelFallback />}>
                  {rightDrawerTab === "decisions" ? (
                    <DecisionPanel />
                  ) : !activeSessionId ? (
                    <div className="p-6 text-center text-xs" style={{ color: "var(--text-muted)" }}>
                      请先选择一个会话。
                    </div>
                  ) : rightDrawerTab === "overview" ? (
                    <OverviewPanel
                      key={activeSessionId}
                      sessionId={activeSessionId}
                      workspace={activeWorkspace}
                    />
                  ) : rightDrawerTab === "files" ? (
                    <FileWorkbenchPanel
                      key={`drawer-${activeWorkspace}`}
                      sessionId={activeSessionId}
                      workspace={activeWorkspace}
                      onToggleFullScreen={() => toggleStudioFullscreen("files")}
                    />
                  ) : rightDrawerTab === "diff" ? (
                    <DiffPanel
                      workspace={activeWorkspace}
                      sessionId={activeSessionId}
                      onToggleFullScreen={() => toggleStudioFullscreen("git")}
                    />
                  ) : rightDrawerTab === "jobs" ? (
                    <JobsArtifactsPanel key={activeSessionId} sessionId={activeSessionId} />
                  ) : (
                    <WebHandoffPanel
                      key={activeSessionId}
                      sessionId={activeSessionId}
                      workspace={activeWorkspace}
                    />
                  )}
                </Suspense>
              </div>
            </aside>
          </>
        )}
      </div>

      {/* Modals (mounted on demand) */}
      {activeModal !== null && (
        <Suspense fallback={null}>
          <Modals
            onJumpToSeq={(sid, seq) => void syncRef.current?.jumpToSeq(sid, seq)}
            onRunSlashCommand={runSlashFromPalette}
          />
        </Suspense>
      )}

      {/* Sonner stacked toast notifications */}
      <Toaster
        theme={theme}
        position={isMobile ? "top-center" : "bottom-right"}
        toastOptions={{
          style: {
            background: "var(--bg-elevated)",
            color: "var(--text-primary)",
            borderColor: "var(--border-strong)",
            fontSize: "12px",
          },
        }}
      />
    </div>
  );
};
