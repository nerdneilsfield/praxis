import { BotWelcome } from "./features/bots/BotTasks";
import { BotsView } from "./features/bots/BotsView";
import { WorkbenchNav } from "./components/WorkbenchNav";
import React, { Suspense, lazy, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useShallow } from "zustand/react/shallow";
import { Toaster } from "sonner";
import {
  Activity,
  AlertTriangle,
  AppWindow,
  Archive,
  ArchiveRestore,
  ArrowDownToLine,
  ArrowUpFromLine,
  ArrowUpRight,
  BookOpen,
  ChevronDown,
  Columns2,
  Command,
  ExternalLink,
  FileCode2,
  FileDiff,
  FolderGit2,
  GitBranch,
  Globe,
  LayoutGrid,
  MessageSquare,
  MessageSquareShare,
  MessageSquareText,
  PanelLeft,
  PanelRight,
  PanelRightClose,
  Pin,
  Play,
  Radio,
  RefreshCw,
  Search,
  Share2,
  SlidersHorizontal,
  Sparkles,
  Terminal,
  Upload,
  Users,
  Wand2,
  X,
} from "lucide-react";
import { fetchAuthStatus, logout, type AuthStatus } from "./rpc/auth";
import type {
  InboxEntry,
  Mode,
  SessionEvent,
  SessionSummary,
} from "./rpc/types.generated";
import { newClientMsgId, type ActiveSubscription } from "./rpc/client";
import { useConnection, useConnections } from "./rpc/connection";
import { SessionSyncManager } from "./rpc/sync";
import {
  createEmptyLiveSession,
  selectVisibleChatId,
  useAppStore,
  type BtwState,
  type LiveSessionState,
  type RightDrawerTab,
  type SplitSecondaryState,
} from "./stores/app";
import { LoginView } from "./components/LoginView";
import {
  DesktopStageNav,
  HeaderOverflowMenu,
  HeaderToolsMenu,
  STAGE_VIEWS,
  usePopoverAnchor,
} from "./components/HeaderTools";
import { NotificationCenter } from "./components/NotificationCenter";
import type {
  DesktopBusySessionSummary,
  DesktopBusyState,
  DesktopGatewayStatus,
} from "./types/desktop";
import {
  PinnedAppsModal,
  ResponsiveViewportBar,
  viewportContainerStyle,
  type ViewportPresetId,
} from "./components/PinnedAppsModal";
import { ResizeHandle } from "./components/ResizeHandle";
import { SplitPaneWorkspace } from "./components/SplitPaneWorkspace";
import { SubagentTrack, SubagentTrackPill } from "./components/SubagentTrack";
import { SplitSessionPicker } from "./components/SplitSessionPicker";
import { TabBar, computeVisibleTabs } from "./components/TabBar";
import { Sidebar } from "./features/sessions/Sidebar";
import { ExportChatButton, Timeline } from "./features/chat/Timeline";
import { Composer, sessionModelSettings } from "./features/chat/Composer";
import { BtwDrawer } from "./features/chat/BtwDrawer";
import { executeSlashOrBang } from "./features/chat/slashCommands";
import type { SavedAgentProfile } from "./features/scripts/WorkspaceScriptsPanel";

// Lazy-load heavy secondary drawers, panels, modals & views for fast initial boot
const DesktopDiagnosticsModal = lazy(() =>
  import("./components/DesktopOverlays").then((m) => ({ default: m.DesktopDiagnosticsModal })),
);
const DesktopGatewayBanner = lazy(() =>
  import("./components/DesktopOverlays").then((m) => ({ default: m.DesktopGatewayBanner })),
);
const DesktopHostCapsule = lazy(() =>
  import("./components/DesktopOverlays").then((m) => ({ default: m.DesktopHostCapsule })),
);
const DesktopSettingsModal = lazy(() =>
  import("./components/DesktopOverlays").then((m) => ({ default: m.DesktopSettingsModal })),
);
const AutomationsModal = lazy(() =>
  import("./components/AutomationsModal").then((m) => ({ default: m.AutomationsModal })),
);
const DecisionPanel = lazy(() =>
  import("./features/decisions/DecisionPanel").then((m) => ({ default: m.DecisionPanel })),
);
const OverviewPanel = lazy(() =>
  import("./features/overview/OverviewPanel").then((m) => ({ default: m.OverviewPanel })),
);
const Modals = lazy(() =>
  import("./features/modals/Modals").then((m) => ({ default: m.Modals })),
);
const MemoryPanel = lazy(() =>
  import("./features/memory/MemoryPanel").then((m) => ({ default: m.MemoryPanel })),
);
const PortsPanel = lazy(() =>
  import("./features/ports/PortsPanel").then((m) => ({ default: m.PortsPanel })),
);
const NativeBrowserPanel = lazy(() =>
  import("./components/NativeBrowserPanel").then((m) => ({
    default: m.NativeBrowserPanel,
  })),
);
const TracePanel = lazy(() =>
  import("./features/trace/TracePanel").then((m) => ({ default: m.TracePanel })),
);
const PromptAppsModal = lazy(() =>
  import("./features/prompts/PromptAppsModal").then((m) => ({ default: m.PromptAppsModal })),
);
const ShortcutsModal = lazy(() =>
  import("./components/ShortcutsModal").then((m) => ({ default: m.ShortcutsModal })),
);
const ArenaCompareModal = lazy(() =>
  import("./components/ArenaCompareModal").then((m) => ({ default: m.ArenaCompareModal })),
);
const AdvisorCommitteeModal = lazy(() =>
  import("./components/AdvisorCommitteeModal").then((m) => ({ default: m.AdvisorCommitteeModal })),
);
const HandoffLaunchModal = lazy(() =>
  import("./components/HandoffLaunchModal").then((m) => ({ default: m.HandoffLaunchModal })),
);
const DistillWizardModal = lazy(() =>
  import("./components/DistillWizardModal").then((m) => ({ default: m.DistillWizardModal })),
);
const SendToImModal = lazy(() =>
  import("./components/SendToImModal").then((m) => ({ default: m.SendToImModal })),
);
const WorkspaceScriptsPanel = lazy(() =>
  import("./features/scripts/WorkspaceScriptsPanel").then((m) => ({
    default: m.WorkspaceScriptsPanel,
  })),
);
import {
  hasAnyUnsavedFileEdits,
  subscribeUnsavedFileEdits,
} from "./features/files/fileWorkbenchCache";
const FileWorkbenchPanel = lazy(() => import("./features/files/FileWorkbenchPanel"));
const DiffPanel = lazy(() => import("./features/diff/DiffPanel"));
const JobsArtifactsPanel = lazy(() => import("./features/jobs/JobsArtifactsPanel"));
const WebHandoffPanel = lazy(() => import("./features/webtools/WebHandoffPanel"));
const BoardView = lazy(() => import("./features/board/BoardView"));
const ForumView = lazy(() => import("./features/forum/ForumView"));
const TerminalPanel = lazy(() => import("./features/terminal/TerminalPanel"));

const EMPTY_PENDING: InboxEntry[] = [];
const EMPTY_EVENTS: SessionEvent[] = [];
const EMPTY_RECORD: Record<string, unknown> = {};
const EMPTY_BTW: BtwState = {
  open: false,
  turns: [],
  streamingAnswer: "",
  running: false,
  error: null,
  requestId: null,
  draft: "",
};

function derivePermissionsPreset(p: unknown): string {
  if (!p || typeof p !== "object") return "";
  const obj = p as Record<string, unknown>;
  if (typeof obj.preset === "string" && obj.preset) return obj.preset;
  const mode = obj.mode;
  const approval = obj.approval;
  if (mode === "read-only") return "read-only";
  if (mode === "workspace-write" && approval === "on-request") return "low";
  if (mode === "workspace-write" && approval === "auto") return "auto";
  if (mode === "off") return "full-access";
  if (typeof mode === "string" && mode) return mode;
  return "";
}

function isAllowedPortPreviewUrl(raw: string): boolean {
  const trimmed = raw.trim();
  return /^\/api\/ports\//.test(trimmed) || /^https?:\/\//i.test(trimmed);
}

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
  "/advisor",
  "/committee",
  "/handoff-open",
  "/distill-wizard",
  "/scripts",
  "/split",
]);

const PanelFallback: React.FC = () => (
  <div className="flex h-full items-center justify-center p-6 text-xs" style={{ color: "var(--text-muted)" }}>
    加载面板中...
  </div>
);

const TraceDrawerHost: React.FC<{
  sessionId: string;
  usage?: Record<string, unknown> | null;
  onJumpToSeq: (seq: number) => void;
}> = ({ sessionId, usage, onJumpToSeq }) => {
  const events = useAppStore((s) => s.sessions[sessionId]?.events ?? EMPTY_EVENTS);
  return (
    <TracePanel
      key={sessionId}
      sessionId={sessionId}
      events={events}
      usage={usage}
      onJumpToSeq={onJumpToSeq}
    />
  );
};

const NativeBrowserErrorBadge: React.FC = () => {
  const errorCount = useAppStore((s) => s.nativeBrowserState?.errorCount ?? 0);
  if (!errorCount) return null;
  return (
    <span
      className="tabular shrink-0 rounded-full px-1.5 text-[10px]"
      style={{ background: "var(--warn)", color: "var(--text-inverse)" }}
    >
      {errorCount}
    </span>
  );
};

interface SplitPortItem {
  id: string;
  port: number;
  label?: string | null;
}

const SplitSecondarySessionPane: React.FC<{
  sessionId: string;
  fallbackWorkspace: string;
  summary?: SessionSummary;
  onLoadOlder: (sid: string) => void;
  onReloadLatest: (sid: string) => void;
  onStartBtw: (sid: string, workspace: string, question: string, onDone?: () => void) => void;
  onCancelBtw: (sid: string, clearTopic?: boolean) => void;
  onOpenPermissions?: () => void;
  onJumpToSeq: (sid: string, seq: number) => void;
}> = ({
  sessionId,
  fallbackWorkspace,
  summary,
  onLoadOlder,
  onReloadLatest,
  onStartBtw,
  onCancelBtw,
  onJumpToSeq,
  onOpenPermissions,
}) => {
  const queryClient = useQueryClient();
  const conn = useConnection();
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const connectionState = useAppStore((s) => s.connectionState);
  const secWorkspaceFromStore = useAppStore((s) => s.sessionWorkspaces[sessionId]);
  const secWorkspace = summary?.workspace || secWorkspaceFromStore || fallbackWorkspace;

  const liveMeta = useAppStore(
    useShallow((s) => {
      const cur = s.sessions[sessionId];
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

  const secLive = useMemo<LiveSessionState>(
    () => ({
      ...createEmptyLiveSession(sessionId),
      busy: liveMeta.busy,
      turnId: liveMeta.turnId,
      model: liveMeta.model,
      effort: liveMeta.effort,
      paused: liveMeta.paused,
      pending: liveMeta.pending,
      btw: liveMeta.btw,
      detachedWindow: liveMeta.detachedWindow,
    }),
    [sessionId, liveMeta],
  );

  // Share the primary pane's history, subscription and per-frame delta batching.
  // Only the app-level manager starts a global watch and forum polling.
  const needsSubscription = connectionState === "connected" && sessionId !== activeSessionId;
  useEffect(() => {
    if (!sessionId || !needsSubscription) return;
    const sync = new SessionSyncManager({
      client: conn.client,
      store: conn.store,
      queryClient: conn.queryClient,
    });
    void sync.setActiveSession(sessionId);
    return () => sync.stop();
  }, [sessionId, needsSubscription, conn]);

  const { data: secShowRaw } = useQuery({
    queryKey: ["session-show", sessionId],
    queryFn: () => conn.client.call("session/show", { session_id: sessionId }),
    enabled: connectionState === "connected" && Boolean(sessionId),
  });
  const { data: secUsageRaw } = useQuery({
    queryKey: ["session-usage", sessionId],
    queryFn: () => conn.client.call("session/usage", { session_id: sessionId }),
    enabled: connectionState === "connected" && Boolean(sessionId),
  });

  const secShow = (secShowRaw ?? EMPTY_RECORD) as Record<string, unknown>;
  const secUsage = (secUsageRaw ?? EMPTY_RECORD) as Record<string, unknown>;
  const secMode = typeof secShow.mode === "string" ? secShow.mode : undefined;
  const isSecAcp = summary?.backend === "acp" || secShow?.backend === "acp";

  return (
    <div
      data-drop-pane="secondary"
      data-drop-session-id={sessionId}
      className="flex min-h-0 flex-1 flex-col overflow-hidden"
    >
      <Timeline
        key={`split-timeline-${sessionId}`}
        emptyState={summary?.bot_instructions != null ? <BotWelcome bot={summary} /> : undefined}
        sessionId={sessionId}
        workspace={secWorkspace}
        isPrimary={false}
        isAcp={isSecAcp}
        onStartBtw={(q) => onStartBtw(sessionId, secWorkspace, q)}
        onLoadOlder={() => onLoadOlder(sessionId)}
        onReloadLatest={() => onReloadLatest(sessionId)}
      />
      <BtwDrawer
        key={`split-btw-${sessionId}`}
        sessionId={sessionId}
        workspace={secWorkspace}
        btw={secLive.btw}
        onAsk={(q) => onStartBtw(sessionId, secWorkspace, q)}
        onCancel={() => onCancelBtw(sessionId, false)}
        onClear={() => onCancelBtw(sessionId, true)}
      />
      <Composer
        key={`split-composer-${sessionId}`}
        sessionId={sessionId}
        workspace={secWorkspace}
        isPrimary={false}
        isAcp={isSecAcp}
        currentMode={secMode}
        live={secLive}
        activeShow={secShow}
        activeUsage={secUsage}
        onStartBtw={(q, onDone) => onStartBtw(sessionId, secWorkspace, q, onDone)}
        onJumpToSeq={onJumpToSeq}
        onOpenPermissions={onOpenPermissions}
        onRefreshSession={() =>
          Promise.all([
            queryClient.invalidateQueries({ queryKey: ["sessions"] }),
            queryClient.invalidateQueries({ queryKey: ["session-show", sessionId] }),
            queryClient.invalidateQueries({ queryKey: ["session-usage", sessionId] }),
          ])
        }
      />
    </div>
  );
};

const SplitSecondaryPortPane: React.FC<{
  url?: string;
  title?: string;
  onChangeTarget: (url: string, title?: string) => void;
}> = ({ url, title, onChangeTarget }) => {
  const conn = useConnection();
  const [urlInput, setUrlInput] = useState(url ?? "");
  const [nonce, setNonce] = useState(1);

  useEffect(() => {
    setUrlInput(url ?? "");
  }, [url]);

  const { data: portsRaw, refetch } = useQuery({
    queryKey: ["ports-list"],
    queryFn: () =>
      (
        conn.client as unknown as {
          call: (method: string, params?: Record<string, unknown>) => Promise<unknown>;
        }
      ).call("ports/list", {}),
    staleTime: 10_000,
  });

  const ports = useMemo<SplitPortItem[]>(() => {
    if (Array.isArray(portsRaw)) return portsRaw as SplitPortItem[];
    if (portsRaw && typeof portsRaw === "object" && Array.isArray((portsRaw as { ports?: unknown }).ports)) {
      return (portsRaw as { ports: SplitPortItem[] }).ports;
    }
    return [];
  }, [portsRaw]);

  const rawEffectiveUrl = (url ?? "").trim();
  const effectiveUrl = isAllowedPortPreviewUrl(rawEffectiveUrl) ? rawEffectiveUrl : "";

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div
        className="flex flex-wrap items-center gap-1.5 border-b px-2.5 py-1.5 text-xs"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
      >
        {ports.length > 0 && (
          <select
            value={effectiveUrl}
            onChange={(e) => {
              const nextUrl = e.target.value;
              if (nextUrl && !isAllowedPortPreviewUrl(nextUrl)) return;
              const match = ports.find((p) => `/api/ports/${encodeURIComponent(p.id)}/` === nextUrl);
              onChangeTarget(nextUrl, match ? `${match.label || "端口"} :${match.port}` : undefined);
            }}
            className="max-w-[160px] rounded border px-1.5 py-1 text-[11px]"
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-default)",
              color: "var(--text-primary)",
            }}
          >
            <option value="">选择已转发端口...</option>
            {ports.map((p) => {
              const portUrl = `/api/ports/${encodeURIComponent(p.id)}/`;
              return (
                <option key={p.id} value={portUrl}>
                  :{p.port} {p.label ? `(${p.label})` : ""}
                </option>
              );
            })}
          </select>
        )}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            const trimmed = urlInput.trim();
            if (!trimmed) return;
            const normalized = /^\d+$/.test(trimmed)
              ? `http://127.0.0.1:${trimmed}`
              : trimmed;
            if (!isAllowedPortPreviewUrl(normalized)) {
              conn.store
                .getState()
                .pushToast("warn", "仅支持 http(s):// 或 /api/ports/ 预览地址");
              return;
            }
            onChangeTarget(normalized, normalized);
          }}
          className="flex min-w-0 flex-1 items-center gap-1"
        >
          <input
            value={urlInput}
            onChange={(e) => setUrlInput(e.target.value)}
            placeholder="输入预览 URL 或端口号（如 3000）..."
            className="mono min-w-0 flex-1 rounded border px-2 py-1 text-[11px]"
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-default)",
              color: "var(--text-primary)",
            }}
          />
          <button
            type="submit"
            className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
          >
            打开
          </button>
        </form>
        <button
          type="button"
          onClick={() => {
            void refetch();
            setNonce((n) => n + 1);
          }}
          className="rounded border p-1 hover:bg-[var(--bg-hover)]"
          style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
          title="刷新"
          aria-label="刷新端口预览"
        >
          <RefreshCw size={12} />
        </button>
        {effectiveUrl && (
          <button
            type="button"
            onClick={() => window.open(effectiveUrl, "_blank", "noopener,noreferrer")}
            className="rounded border p-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
            title="新窗口打开"
            aria-label="新窗口打开"
          >
            <ExternalLink size={12} />
          </button>
        )}
      </div>
      {effectiveUrl ? (
        <iframe
          key={`${effectiveUrl}-${nonce}`}
          src={effectiveUrl}
          title={title || "端口预览"}
          className="min-h-0 flex-1 border-0 bg-white"
        />
      ) : (
        <div
          className="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-center text-xs"
          style={{ color: "var(--text-muted)" }}
        >
          <Globe size={20} style={{ color: "var(--accent)" }} />
          <div>选择已转发端口，或输入本地端口号 / URL 进行实时分屏预览</div>
        </div>
      )}
    </div>
  );
};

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
  const conn = useConnection();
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
  const terminalSelection = useRef(new Map<string, string>());
  const terminalDockOpen = useAppStore((s) => s.terminalDockOpen);
  const terminalDockHeight = useAppStore((s) => s.terminalDockHeight);
  const toggleTerminalDock = useAppStore((s) => s.toggleTerminalDock);
  const setTerminalDockOpen = useAppStore((s) => s.setTerminalDockOpen);
  const setTerminalDockHeight = useAppStore((s) => s.setTerminalDockHeight);
  const splitSecondary = useAppStore((s) => s.splitSecondary);
  const setSplitSecondary = useAppStore((s) => s.setSplitSecondary);
  const viewMode = useAppStore((s) => s.viewMode);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const forumUnreadCount = useAppStore((s) => s.forumUnreadCount);
  const toggleStudioFullscreen = useAppStore((s) => s.toggleStudioFullscreen);
  const activeModal = useAppStore((s) => s.activeModal);
  const setActiveModal = useAppStore((s) => s.setActiveModal);
  const openStatusTab = useAppStore((s) => s.openStatusTab);
  const cycleDetailLevel = useAppStore((s) => s.cycleDetailLevel);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const sessionWorkspaces = useAppStore((s) => s.sessionWorkspaces);
  const setSessionWorkspace = useAppStore((s) => s.setSessionWorkspace);
  const setSessionWorkspaces = useAppStore((s) => s.setSessionWorkspaces);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const storeRemoteHost = useAppStore((s) => s.remoteHost);
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const selectSession = useAppStore((s) => s.selectSession);
  const openTerminalTabs = useAppStore((s) => s.openTerminalTabs);
  const activeTerminalTabId = useAppStore((s) => s.activeTerminalTabId);
  const openTerminalTab = useAppStore((s) => s.openTerminalTab);
  const selectTerminalTab = useAppStore((s) => s.selectTerminalTab);
  const updateTerminalTabTitle = useAppStore((s) => s.updateTerminalTabTitle);
  const closeTerminalTab = useAppStore((s) => s.closeTerminalTab);
  const replaceTerminalTab = useAppStore((s) => s.replaceTerminalTab);
  const pruneTerminalTabs = useAppStore((s) => s.pruneTerminalTabs);
  const decisions = useAppStore((s) => s.decisions);
  const openTabs = useAppStore((s) => s.openTabs);
  const pinnedApps = useAppStore((s) => s.pinnedApps);
  const appNotifications = useAppStore((s) => s.appNotifications);
  const hasGlobalBrowserSuspend = useAppStore((s) => s.nativeBrowserSuspendCount > 0);
  const [promptAppsOpen, setPromptAppsOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const shortcutsOpenRef = useRef(shortcutsOpen);
  shortcutsOpenRef.current = shortcutsOpen;
  const [arenaOpen, setArenaOpen] = useState(false);
  const [pinnedAppsOpen, setPinnedAppsOpen] = useState(false);
  const [automationsOpen, setAutomationsOpen] = useState(false);
  const nativeBrowserNonceRef = useRef(0);
  const [nativeBrowserReq, setNativeBrowserReq] = useState<{ url: string; nonce: number } | null>(
    null,
  );
  const handleInitialUrlHandled = useCallback((nonce: number) => {
    setNativeBrowserReq((prev) => (prev && prev.nonce === nonce ? null : prev));
  }, []);
  const [advisorState, setAdvisorState] = useState<{
    open: boolean;
    mode?: "advisor" | "committee";
    prompt?: string;
  }>({ open: false });
  const [advisorMounted, setAdvisorMounted] = useState(false);
  const [handoffState, setHandoffState] = useState<{
    open: boolean;
    sessionId?: string;
    workspace?: string;
  }>({ open: false });
  const [distillState, setDistillState] = useState<{ open: boolean; goal?: string }>({ open: false });
  const [sendImState, setSendImState] = useState<{ open: boolean; title?: string; text: string }>({
    open: false,
    text: "",
  });
  const [splitMenuOpen, setSplitMenuOpen] = useState(false);
  const [subagentTrackOpen, setSubagentTrackOpen] = useState(false);
  const splitMenuRef = useRef<HTMLDivElement | null>(null);
  const [orchestrateOpen, setOrchestrateOpen] = useState(false);
  const orchestrateBtnRef = useRef<HTMLButtonElement | null>(null);
  const orchestratePanelRef = useRef<HTMLDivElement | null>(null);
  const [gitMenuOpen, setGitMenuOpen] = useState(false);
  const gitPillBtnRef = useRef<HTMLButtonElement | null>(null);
  const gitMenuPanelRef = useRef<HTMLDivElement | null>(null);
  const [drawerJumperOpen, setDrawerJumperOpen] = useState(false);
  const drawerJumperBtnRef = useRef<HTMLButtonElement | null>(null);
  const drawerJumperPanelRef = useRef<HTMLDivElement | null>(null);
  const activeDrawerTabRef = useRef<HTMLButtonElement | null>(null);
  const [portPreview, setPortPreview] = useState<{ url: string; label?: string } | null>(null);
  const [portPreviewViewport, setPortPreviewViewport] = useState<ViewportPresetId>("desktop");
  const [portPreviewNonce, setPortPreviewNonce] = useState(1);
  const [digestTriggerSeq, setDigestTriggerSeq] = useState(0);
  const [digestTarget, setDigestTarget] = useState<{ sessionId: string; workspace: string } | null>(
    null,
  );
  const [diffOverrideTarget, setDiffOverrideTarget] = useState<{
    sessionId: string;
    workspace: string;
  } | null>(null);
  const memoryPanelTargetRef = useRef<{ sessionId: string | null; workspace: string }>({
    sessionId: null,
    workspace: "",
  });
  const [chatFileDragging, setChatFileDragging] = useState(false);
  const chatDragDepthRef = useRef(0);

  const orchestratePortalStyle = usePopoverAnchor(
    orchestrateOpen,
    orchestrateBtnRef,
    orchestratePanelRef,
    228,
    () => setOrchestrateOpen(false),
  );
  const gitMenuPortalStyle = usePopoverAnchor(
    gitMenuOpen,
    gitPillBtnRef,
    gitMenuPanelRef,
    220,
    () => setGitMenuOpen(false),
    "left",
  );
  const drawerJumperPortalStyle = usePopoverAnchor(
    drawerJumperOpen,
    drawerJumperBtnRef,
    drawerJumperPanelRef,
    248,
    () => setDrawerJumperOpen(false),
  );

  useEffect(() => {
    if (!rightDrawerOpen || rightDrawerTab !== "memory") {
      setDigestTriggerSeq(0);
    }
  }, [rightDrawerOpen, rightDrawerTab]);

  useEffect(() => {
    if (!chatFileDragging) return;
    const clearDrag = () => {
      chatDragDepthRef.current = 0;
      setChatFileDragging(false);
    };
    window.addEventListener("drop", clearDrag, true);
    window.addEventListener("dragend", clearDrag, true);
    return () => {
      window.removeEventListener("drop", clearDrag, true);
      window.removeEventListener("dragend", clearDrag, true);
    };
  }, [chatFileDragging]);

  useEffect(() => {
    if (!rightDrawerOpen) {
      setDrawerJumperOpen(false);
      return;
    }
    activeDrawerTabRef.current?.scrollIntoView({ inline: "nearest", block: "nearest" });
  }, [rightDrawerOpen, rightDrawerTab]);

  const rightDrawerBodyRef = useRef<HTMLDivElement | null>(null);
  const rightDrawerScrollByTabRef = useRef<Record<string, number>>({});
  const restoringRightDrawerScrollRef = useRef(false);
  useLayoutEffect(() => {
    if (!rightDrawerOpen || !rightDrawerBodyRef.current) return;
    restoringRightDrawerScrollRef.current = true;
    rightDrawerBodyRef.current.scrollTop =
      rightDrawerScrollByTabRef.current[rightDrawerTab] ?? 0;
    const id = requestAnimationFrame(() => {
      restoringRightDrawerScrollRef.current = false;
    });
    return () => {
      cancelAnimationFrame(id);
      restoringRightDrawerScrollRef.current = false;
    };
  }, [rightDrawerTab, rightDrawerOpen]);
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

  const btwSubsRef = useRef<Map<string, { sub: ActiveSubscription | null; gen: number }>>(
    new Map(),
  );
  const desktopBridge = typeof window !== "undefined" ? window.praxisDesktop : undefined;
  const hostLabel = useConnections().find(host => host === conn)?.label;
  const [profileName, setProfileName] = useState(desktopBridge?.profileName);
  useEffect(() => desktopBridge?.onProfileNameChanged(setProfileName), [desktopBridge]);
  const [gatewayStatus, setGatewayStatus] = useState<DesktopGatewayStatus | null>(null);
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  const [desktopSettingsOpen, setDesktopSettingsOpen] = useState(false);
  const [restartingGateway, setRestartingGateway] = useState(false);

  const checkAuth = useCallback(async () => {
    setAuthLoading(true);
    try {
      const st = await fetchAuthStatus();
      if (st.authenticated) {
        const url = new URL(window.location.href);
        const target = url.searchParams.get("desktop_target");
        if (url.searchParams.has("pair") || target) {
          url.searchParams.delete("pair");
          url.searchParams.delete("desktop_target");
          window.history.replaceState(window.history.state, "", url);
          if (target && URL.canParse(target) && new URL(target).origin === url.origin && target !== url.href) {
            window.location.replace(target);
            return;
          }
        }
      }
      setAuth(st);
      conn.store.getState().setGatewayMeta({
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

  // Connect this instance once authenticated; its sync manager lives on the connection.
  useEffect(() => {
    if (!auth?.authenticated) {
      conn.stop();
      return;
    }
    const unsubState = conn.client.onStateChange((st, info) => {
      conn.store.getState().setConnection(st, info);
      if (st !== "connected") {
        // Clear stale in-flight BTW spinners when the underlying WS drops.
        for (const entry of btwSubsRef.current.values()) {
          entry.gen += 1;
          entry.sub = null;
        }
        conn.store.getState().failAllRunningBtw("连接已断开，请重试");
      }
    });
    const unsubAuthLost = conn.client.onAuthLost(() => {
      setAuth((prev) => (prev ? { ...prev, authenticated: false } : prev));
    });
    conn.start();

    return () => {
      conn.stop();
      unsubState();
      unsubAuthLost();
    };
  }, [auth?.authenticated, conn]);

  // Subscribe to active session whenever it changes
  useEffect(() => {
    if (!auth?.authenticated) return;
    void conn.sync.setActiveSession(activeSessionId);
  }, [auth?.authenticated, activeSessionId, conn]);

  const {
    data: directory,
    isFetching: sessionsFetching,
    isSuccess: sessionsSuccess,
  } = useQuery({
    queryKey: ["sessions", "with-archived"],
    queryFn: () => conn.client.call("sessions/list", { all: true, include_archived: true }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected",
  });

  const [route, setRoute] = useState(() => window.location.hash);
  useEffect(() => {
    const update = () => setRoute(window.location.hash);
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  const botsRoute = /^#\/bots(?:\/([^/]+))?$/.exec(route);
  const activeBot = botsRoute?.[1]
    ? directory?.sessions.find((s) => s.session_id === botsRoute[1] && s.bot_instructions != null)
    : undefined;
  const botRoute = botsRoute ? activeBot?.session_id ?? null : undefined;
  React.useLayoutEffect(() => {
    conn.store.setState({ botRoute });
  }, [botRoute]);
  const sessionsData = useMemo(() => directory && ({
    ...directory, sessions: directory.sessions.filter((s) => s.bot_instructions == null),
  }), [directory]);
  const sessionsById = useMemo(() => {
    const map = new Map<string, SessionSummary>();
    for (const s of sessionsData?.sessions ?? []) {
      map.set(s.session_id, s);
    }
    return map;
  }, [sessionsData]);

  const sessionsByIdRef = useRef(sessionsById);
  sessionsByIdRef.current = sessionsById;
  const visibleTabs = useCallback((st: ReturnType<typeof useAppStore.getState>) =>
    computeVisibleTabs({
      openTabs: st.openTabs,
      openTerminalTabs: st.openTerminalTabs,
      pinnedTabs: st.pinnedTabs,
      activeSessionId: st.activeSessionId,
      activeTerminalTabId: st.activeTerminalTabId,
      workspaceScopedTabs: st.workspaceScopedTabs,
      selectedWorkspace: st.selectedWorkspace,
      sessionsById: sessionsByIdRef.current,
      sessionWorkspaces: st.sessionWorkspaces,
    }).visible, []);

  useEffect(() => {
    if (!sessionsData?.sessions?.length) return;
    setSessionWorkspaces(
      sessionsData.sessions.map((s) => ({
        sessionId: s.session_id,
        workspace: s.workspace,
      })),
    );
  }, [sessionsData, setSessionWorkspaces]);

  const lastAutoRefetchSidRef = useRef<string | null>(null);
  useEffect(() => {
    if (
      !auth?.authenticated ||
      connectionState !== "connected" ||
      !sessionsSuccess ||
      sessionsFetching ||
      !sessionsData
    ) {
      return;
    }
    if (
      activeSessionId &&
      !sessionsById.has(activeSessionId) &&
      lastAutoRefetchSidRef.current !== activeSessionId
    ) {
      lastAutoRefetchSidRef.current = activeSessionId;
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      return;
    }
    const hasGhostTab = openTabs.some((id) => !sessionsById.has(id));
    const hasGhostActive = Boolean(activeSessionId && !sessionsById.has(activeSessionId));
    if (hasGhostTab || hasGhostActive) {
      conn.store.getState().pruneDeletedSessions(new Set(sessionsById.keys()));
    }
    if (!activeSessionId || sessionsById.has(activeSessionId)) {
      lastAutoRefetchSidRef.current = null;
    }
  }, [
    auth?.authenticated,
    connectionState,
    sessionsSuccess,
    sessionsFetching,
    sessionsData,
    sessionsById,
    activeSessionId,
    openTabs,
    queryClient,
  ]);

  const initialAutoSelectedRef = useRef(false);

  // Auto-select most recent active session once on initial load if none active
  useEffect(() => {
    if (initialAutoSelectedRef.current) return;
    if (activeSessionId || activeTerminalTabId !== null) {
      initialAutoSelectedRef.current = true;
      return;
    }
    if (!sessionsData?.sessions?.length) return;
    initialAutoSelectedRef.current = true;
    const firstActive = sessionsData.sessions.find((s) => !s.archived_at);
    if (firstActive) {
      selectSession(firstActive.session_id, { workspace: firstActive.workspace });
    }
  }, [activeSessionId, activeTerminalTabId, sessionsData, selectSession]);

  // Global keyboard shortcuts aligned with TUI & modern desktop agents
  useEffect(() => {
    const isEditableTarget = (el: HTMLElement | null): boolean =>
      Boolean(
        el &&
          (el.tagName === "INPUT" ||
            el.tagName === "TEXTAREA" ||
            el.isContentEditable ||
            el.closest(".cm-editor")),
      );
    const onKeyDown = (e: KeyboardEvent) => {
      if (window.location.hash.startsWith("#/bots") || document.querySelector("dialog[open]")) return;
      if (shortcutsOpenRef.current) {
        if (
          e.key === "?" &&
          !e.ctrlKey &&
          !e.metaKey &&
          !e.altKey &&
          !isEditableTarget(document.activeElement as HTMLElement | null)
        ) {
          e.preventDefault();
          setShortcutsOpen(false);
        } else if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "k") {
          e.preventDefault();
        }
        return;
      }
      if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setActiveModal("palette");
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        setActiveModal("search");
      } else if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "b") {
        e.preventDefault();
        const st = conn.store.getState();
        st.setSidebarOpen(!st.sidebarOpen);
      } else if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key === "\\") {
        e.preventDefault();
        const st = conn.store.getState();
        st.setRightDrawerOpen(!st.rightDrawerOpen);
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "m") {
        e.preventDefault();
        const st = conn.store.getState();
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
        const st = conn.store.getState();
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
        setViewMode(conn.store.getState().viewMode === "board" ? "chat" : "board");
      } else if (
        e.altKey &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.shiftKey &&
        (e.key === "/" || e.code === "Slash")
      ) {
        if (!isEditableTarget(document.activeElement as HTMLElement | null)) {
          e.preventDefault();
          const st = conn.store.getState();
          st.switchMruTab(visibleTabs(st).map(tab => tab.key));
        }
      } else if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && /^Digit[1-6]$/.test(e.code)) {
        if (!isEditableTarget(document.activeElement as HTMLElement | null)) {
          const idx = Number(e.code.slice("Digit".length)) - 1;
          const stage = STAGE_VIEWS[idx];
          if (stage) {
            e.preventDefault();
            setViewMode(stage.id);
          }
        }
      } else if (e.altKey && !e.ctrlKey && !e.metaKey && (/^[7-9]$/.test(e.key) || /^Digit[7-9]$/.test(e.code))) {
        if (!isEditableTarget(document.activeElement as HTMLElement | null)) {
          const digit = /^[7-9]$/.test(e.key) ? e.key : e.code.slice("Digit".length);
          const idx = Number(digit) - 1;
          const st = conn.store.getState();
          const target = visibleTabs(st)[idx];
          if (target) {
            e.preventDefault();
            if (target.kind === "session") {
              st.selectSession(target.id);
            } else {
              st.selectTerminalTab(target.id);
            }
          }
        }
      } else if (
        e.key === "?" &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        !isEditableTarget(document.activeElement as HTMLElement | null)
      ) {
        if (Boolean(document.querySelector('[role="dialog"][aria-modal="true"]'))) return;
        e.preventDefault();
        setShortcutsOpen((v) => !v);
      } else if (e.key === "Escape" && conn.store.getState().activeModal) {
        e.preventDefault();
        e.stopPropagation();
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

  const openFileTarget = useAppStore((s) => s.openFileTarget);
  const { data: activeShowRaw } = useQuery({
    queryKey: ["session-show", activeSessionId],
    queryFn: () => conn.client.call("session/show", { session_id: activeSessionId! }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected" && Boolean(activeSessionId),
  });
  const activeShow = (activeShowRaw ?? EMPTY_RECORD) as Record<string, unknown>;
  const activeShowWorkspace =
    typeof activeShow.workspace === "string" && activeShow.workspace.trim()
      ? activeShow.workspace.trim()
      : "";
  useEffect(() => {
    if (activeSessionId && activeShowWorkspace) {
      setSessionWorkspace(activeSessionId, activeShowWorkspace);
    }
  }, [activeSessionId, activeShowWorkspace, setSessionWorkspace]);

  const activeSummary = activeSessionId ? sessionsById.get(activeSessionId) : undefined;
  const isActiveAcp = activeSummary?.backend === "acp" || activeShow?.backend === "acp";
  const activeWorkspace = activeSessionId
    ? (activeSummary?.workspace ||
       sessionWorkspaces[activeSessionId] ||
       activeShowWorkspace ||
       selectedWorkspace ||
       auth?.default_workspace ||
       "")
    : (selectedWorkspace || auth?.default_workspace || "");
  const activeProjectWorkspace = activeSummary?.project || activeWorkspace;
  const memorySessionId = digestTarget?.sessionId ?? activeSessionId;
  const memoryWorkspace = digestTarget?.workspace ?? activeWorkspace;
  memoryPanelTargetRef.current = {
    sessionId: memorySessionId,
    workspace: memoryWorkspace,
  };
  useEffect(() => {
    if (!rightDrawerOpen || rightDrawerTab !== "memory") {
      setDigestTarget(null);
    }
    if (!rightDrawerOpen || rightDrawerTab !== "diff") {
      setDiffOverrideTarget(null);
    }
  }, [rightDrawerOpen, rightDrawerTab]);
  useEffect(() => {
    setDigestTarget(null);
    setDiffOverrideTarget(null);
    setSubagentTrackOpen(false);
  }, [activeSessionId]);

  const ensureWorkspaceVisibleForSession = useCallback((sid: string) => {
    const st = conn.store.getState();
    if (!st.selectedWorkspace) return;
    const summary = sessionsByIdRef.current.get(sid);
    const ws = summary?.workspace || st.sessionWorkspaces[sid];
    const proj = summary?.project;
    if (proj === st.selectedWorkspace || ws === st.selectedWorkspace) return;
    if (summary || ws) {
      st.setSelectedWorkspace(null);
    }
  }, []);

  const prevActiveSessionIdRef = useRef<string | null>(activeSessionId);
  useEffect(() => {
    if (prevActiveSessionIdRef.current === activeSessionId) return;
    prevActiveSessionIdRef.current = activeSessionId;
    if (activeSessionId) {
      ensureWorkspaceVisibleForSession(activeSessionId);
    }
  }, [activeSessionId, ensureWorkspaceVisibleForSession]);

  const [filesTargetWorkspace, setFilesTargetWorkspace] = useState<string | null>(null);
  const [drawerFilesTargetWorkspace, setDrawerFilesTargetWorkspace] = useState<string | null>(null);
  useEffect(() => {
    if (viewMode !== "files") {
      setFilesTargetWorkspace(null);
    } else if (openFileTarget?.workspace) {
      setFilesTargetWorkspace(openFileTarget.workspace);
    }
  }, [viewMode, openFileTarget?.nonce, openFileTarget?.workspace]);
  useEffect(() => {
    if (!rightDrawerOpen || rightDrawerTab !== "files") {
      setDrawerFilesTargetWorkspace(null);
    } else if (openFileTarget?.workspace) {
      setDrawerFilesTargetWorkspace(openFileTarget.workspace);
    }
  }, [rightDrawerOpen, rightDrawerTab, openFileTarget?.nonce, openFileTarget?.workspace]);
  useEffect(() => {
    setFilesTargetWorkspace(null);
    setDrawerFilesTargetWorkspace(null);
    setDigestTriggerSeq(0);
  }, [activeWorkspace]);
  const filesWorkspace =
    viewMode === "files"
      ? openFileTarget?.workspace || filesTargetWorkspace || activeWorkspace
      : activeWorkspace;
  const drawerFilesWorkspace =
    openFileTarget?.workspace || drawerFilesTargetWorkspace || activeWorkspace;

  // Reconcile persisted standalone terminal tabs against live daemon PTYs on connect/reconnect
  useEffect(() => {
    if (!auth?.authenticated || connectionState !== "connected") return;
    const snapshotIds = new Set(conn.store.getState().openTerminalTabs.map((t) => t.id));
    if (snapshotIds.size === 0) return;
    let cancelled = false;
    void conn.client
      .call("terminal/list", {})
      .then((res) => {
        if (cancelled) return;
        const list = res.terminals ?? [];
        const byId = new Map(list.map((t) => [t.terminal_id, t]));
        pruneTerminalTabs(new Set(byId.keys()), snapshotIds);
        for (const tab of conn.store.getState().openTerminalTabs) {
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
        activeWorkspace ||
        selectedWorkspace ||
        defaultWorkspace ||
        auth?.default_workspace ||
        "";
      if (!workspace) {
        conn.store.getState().pushToast("warn", "没有可用工作区，无法创建终端");
        return;
      }
      try {
        const info = await conn.client.call("terminal/create", {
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
        conn.store
          .getState()
          .pushToast("error", `创建终端失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    },
    [activeWorkspace, selectedWorkspace, defaultWorkspace, auth?.default_workspace, openTerminalTab],
  );

  const handleCloseTerminalTab = useCallback(
    (terminalId: string) => {
      closeTerminalTab(terminalId);
      void conn.client.call("terminal/close", { terminal_id: terminalId }).catch(() => {});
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
  const { data: activeUsageRaw } = useQuery({
    queryKey: ["session-usage", activeSessionId],
    queryFn: () => conn.client.call("session/usage", { session_id: activeSessionId! }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected" && Boolean(activeSessionId),
  });
  const { data: activeGitInfo } = useQuery({
    queryKey: ["workspace-git", activeWorkspace],
    queryFn: () => conn.client.call("workspace/git", { workspace: activeWorkspace }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected" && Boolean(activeWorkspace),
  });
  const { data: activeGitStatus, refetch: refetchActiveGitStatus } = useQuery({
    queryKey: ["workspace-git-status", activeWorkspace],
    queryFn: () => conn.client.call("workspace/gitStatus", { workspace: activeWorkspace }),
    enabled: Boolean(auth?.authenticated) && connectionState === "connected" && Boolean(activeWorkspace),
  });
  const [gitMenuBusy, setGitMenuBusy] = useState(false);
  const [unarchiveBusy, setUnarchiveBusy] = useState(false);

  const handleUnarchiveActive = useCallback(async () => {
    if (!activeSessionId || unarchiveBusy) return;
    setUnarchiveBusy(true);
    try {
      await conn.client.call("session/archive", {
        session_id: activeSessionId,
        archived: false,
      });
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      conn.store.getState().pushToast("ok", "已取消归档");
    } catch (err) {
      conn.store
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
        const res = await conn.client.call(
          "workspace/gitAction",
          kind === "pull"
            ? { workspace: activeWorkspace, action: "pull", rebase: false }
            : {
                workspace: activeWorkspace,
                action: "push",
                set_upstream: !activeGitStatus?.upstream,
              },
        );
        conn.store.getState().pushToast("ok", res.summary || `git ${kind} 成功`);
        void refetchActiveGitStatus();
        void queryClient.invalidateQueries({ queryKey: ["workspace-diff", activeWorkspace] });
      } catch (err) {
        conn.store
          .getState()
          .pushToast("error", `git ${kind} 失败: ${err instanceof Error ? err.message : String(err)}`);
      } finally {
        setGitMenuBusy(false);
      }
    },
    [activeWorkspace, activeGitStatus?.upstream, refetchActiveGitStatus, queryClient],
  );
  const activeUsage = (activeUsageRaw ?? EMPTY_RECORD) as Record<string, unknown>;
  const activeMode =
    typeof activeShow.mode === "string" ? activeShow.mode : undefined;
  const { model: activeModel, effort: activeEffort } = sessionModelSettings(activeShow, liveMeta);
  const activePermPreset = derivePermissionsPreset(activeShow.permissions);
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
    usageCtx?.estimated_tokens ?? usageCtx?.measured_input_tokens ?? 0,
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
  const liveBusyIds = useAppStore(
    useShallow((s) => {
      const ids: string[] = [];
      for (const [sid, ls] of Object.entries(s.sessions)) {
        if (ls.busy) ids.push(sid);
      }
      return ids;
    }),
  );
  const hasDraftEdits = useAppStore(
    (s) =>
      Object.values(s.drafts).some(
        (d) =>
          d.text.trim().length > 0 ||
          d.images.length > 0 ||
          (d.files?.length ?? 0) > 0 ||
          (d.comments?.length ?? 0) > 0,
      ) || Object.values(s.sessions).some((ls) => Boolean(ls.btw?.draft?.trim())),
  );
  const [hasUnsavedFileEdits, setHasUnsavedFileEdits] = useState(() =>
    hasAnyUnsavedFileEdits(),
  );

  useEffect(() => {
    setHasUnsavedFileEdits(hasAnyUnsavedFileEdits());
    return subscribeUnsavedFileEdits(() => {
      setHasUnsavedFileEdits(hasAnyUnsavedFileEdits());
    });
  }, []);

  const hasUnsavedEdits = hasDraftEdits || hasUnsavedFileEdits;

  const desktopBusyState = useMemo(() => {
    const busySet = new Set(liveBusyIds);
    const waitingSet = new Set<string>();
    for (const d of Object.values(decisions)) {
      if (d.session_id) waitingSet.add(d.session_id);
    }
    for (const s of sessionsData?.sessions ?? []) {
      if (s.state === "running") busySet.add(s.session_id);
      if (s.waiting) waitingSet.add(s.session_id);
    }

    const activeSessions: DesktopBusySessionSummary[] = [];
    const seen = new Set<string>();
    const pushSession = (sid: string) => {
      if (seen.has(sid)) return;
      seen.add(sid);
      const summary = sessionsById.get(sid);
      const title =
        summary?.title ||
        (summary?.workspace ? shortDir(summary.workspace) : "") ||
        sid.slice(0, 8);
      activeSessions.push({
        id: sid,
        title,
        busy: busySet.has(sid),
        waitingDecision: waitingSet.has(sid),
      });
    };

    for (const sid of waitingSet) pushSession(sid);
    for (const sid of busySet) pushSession(sid);

    return {
      busyCount: busySet.size,
      decisionCount,
      activeSessions: activeSessions.slice(0, 6),
      hasUnsavedEdits,
    };
  }, [liveBusyIds, decisions, sessionsData?.sessions, sessionsById, decisionCount, hasUnsavedEdits]);

  useEffect(() => {
    if (!desktopBridge) return;
    try {
      if (window.localStorage.getItem("praxis-notify") === null) {
        conn.store.getState().setNotificationsEnabled(true);
      }
    } catch {
      // ignore
    }
  }, [desktopBridge]);

  useEffect(() => {
    if (!desktopBridge) return;
    desktopBridge.setBusyState(desktopBusyState);
  }, [desktopBridge, desktopBusyState]);

  useEffect(() => {
    if (!desktopBridge) return;
    return () => {
      const clearedState: DesktopBusyState & { hasUnsavedEdits?: boolean } = {
        busyCount: 0,
        decisionCount: 0,
        activeSessions: [],
        hasUnsavedEdits: false,
      };
      desktopBridge.setBusyState(clearedState);
    };
  }, [desktopBridge]);

  const handleRestartGateway = useCallback(async () => {
    if (!desktopBridge || restartingGateway) return;
    setRestartingGateway(true);
    try {
      const res = await desktopBridge.restartGateway();
      if (!res.ok) {
        conn.store.getState().pushToast("error", res.error || "重启网关失败");
      } else {
        conn.store.getState().pushToast("info", "已请求重启网关");
      }
    } catch (err) {
      conn.store
        .getState()
        .pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setRestartingGateway(false);
    }
  }, [desktopBridge, restartingGateway]);

  const authRef = useRef(auth);
  authRef.current = auth;
  const createStandaloneTerminalRef = useRef(createStandaloneTerminal);
  createStandaloneTerminalRef.current = createStandaloneTerminal;
  const handleCloseTerminalTabRef = useRef(handleCloseTerminalTab);
  handleCloseTerminalTabRef.current = handleCloseTerminalTab;

  useEffect(() => {
    if (!desktopBridge) return;
    return desktopBridge.onAction((action) => {
      const st = conn.store.getState();
      const authenticated = Boolean(authRef.current?.authenticated);
      if (action.type === "gateway-status") {
        setGatewayStatus(action.status);
        if (action.status.state === "running") {
          void checkAuth();
          if (authenticated) {
            conn.client.start();
            void queryClient.invalidateQueries();
          }
        }
        return;
      }
      if (action.type === "browser-state") {
        st.setNativeBrowserState(action.state);
        return;
      }
      if (window.location.hash.startsWith("#/bots")) {
        if (action.type === "close-tab") {
          window.location.hash = window.location.hash === "#/bots" ? "" : "/bots";
          return;
        }
        if (action.type !== "open-bots") window.location.hash = "";
      }
      if (action.type === "close-tab") {
        if (!authenticated) {
          void desktopBridge.closeWindow();
          return;
        }
        if (st.activeTerminalTabId) {
          handleCloseTerminalTabRef.current(st.activeTerminalTabId);
        } else if (st.activeSessionId && st.openTabs.length > 0) {
          st.closeTab(st.activeSessionId);
        } else {
          void desktopBridge.closeWindow();
        }
      } else if (action.type === "open-bots") {
        window.location.hash = "/bots";
      } else if (action.type === "new-tab") {
        if (!authenticated) return;
        if (st.activeTerminalTabId !== null || st.viewMode === "terminal") {
          const activeTerm = st.activeTerminalTabId
            ? st.openTerminalTabs.find((t) => t.id === st.activeTerminalTabId)
            : undefined;
          void createStandaloneTerminalRef.current(activeTerm?.workspace);
          return;
        }
        const summary = st.activeSessionId ? sessionsByIdRef.current.get(st.activeSessionId) : undefined;
        const activeSidWorkspace = st.activeSessionId
          ? st.sessionWorkspaces[st.activeSessionId]
          : "";
        const ws =
          summary?.project ||
          summary?.workspace ||
          activeSidWorkspace ||
          st.selectedWorkspace ||
          st.defaultWorkspace ||
          authRef.current?.default_workspace ||
          "";
        if (!ws) {
          st.pushToast("warn", "没有可用工作区");
          return;
        }
        void conn.client
          .call("session/create", { workspace: ws })
          .then((created) => {
            conn.store.getState().selectSession(created.session_id, {
              workspace: created.workspace || ws,
            });
            void queryClient.invalidateQueries({ queryKey: ["sessions"] });
          })
          .catch((err) => {
            conn.store
              .getState()
              .pushToast(
                "error",
                `创建会话失败: ${err instanceof Error ? err.message : String(err)}`,
              );
          });
      } else if (action.type === "switch-tab") {
        if (!authenticated) return;
        if (action.index < 1) return;
        const idx = action.index - 1;
        if (idx < 0) return;
        const target = visibleTabs(st)[idx];
        if (target) {
          if (target.kind === "session") {
            st.selectSession(target.id);
          } else {
            st.selectTerminalTab(target.id);
          }
        }
      } else if (action.type === "focus-session") {
        if (!authenticated) return;
        ensureWorkspaceVisibleForSession(action.sessionId);
        st.selectSession(action.sessionId);
        st.setViewMode("chat");
      } else if (action.type === "open-workspace") {
        if (!authenticated || !action.workspace) return;
        st.setSelectedWorkspace(action.workspace);
        st.setViewMode("chat");
        const activeSummary = st.activeSessionId
          ? sessionsByIdRef.current.get(st.activeSessionId)
          : undefined;
        const activeInTarget =
          activeSummary?.workspace === action.workspace ||
          activeSummary?.project === action.workspace;
        if (!activeInTarget) {
          const matchingOpenTab = st.openTabs.find((sid) => {
            const s = sessionsByIdRef.current.get(sid);
            return s?.workspace === action.workspace || s?.project === action.workspace;
          });
          if (matchingOpenTab) {
            st.selectSession(matchingOpenTab);
          }
        }
        void queryClient.invalidateQueries({ queryKey: ["workspaces"] });
        void queryClient.invalidateQueries({ queryKey: ["sessions"] });
        st.pushToast("info", `已切换工作区: ${shortDir(action.workspace)}`);
      }
    });
  }, [desktopBridge, queryClient, checkAuth]);

  useEffect(() => {
    if (!desktopBridge || !auth?.authenticated) return;
    desktopBridge.markReady();
  }, [desktopBridge, auth?.authenticated]);

  const cancelBtwFor = useCallback(async (sessionId: string, clearTopic = false) => {
    const entry = btwSubsRef.current.get(sessionId);
    const nextGen = (entry?.gen ?? 0) + 1;
    const oldSub = entry?.sub ?? null;
    btwSubsRef.current.set(sessionId, { sub: null, gen: nextGen });
    const reqId = conn.store.getState().sessions[sessionId]?.btw.requestId;
    if (oldSub) {
      await oldSub.unsubscribe().catch(() => {});
    }
    if (reqId) {
      await conn.client
        .call("session/btwCancel", { session_id: sessionId, request_id: reqId })
        .catch(() => {});
    }
    if (btwSubsRef.current.get(sessionId)?.gen !== nextGen) return;
    if (clearTopic) {
      conn.store.getState().clearBtw(sessionId);
    } else {
      conn.store.getState().failBtwRequest(sessionId, "已取消");
    }
  }, []);

  const startBtwFor = useCallback(
    async (targetSid: string, targetWorkspace: string, question: string, onDone?: () => void) => {
      if (!targetSid) return;
      const store = conn.store.getState();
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

      if (btwSubsRef.current.get(targetSid)?.gen !== gen) return;
      store.startBtwRequest(targetSid, question, reqId);
      let finishedEarly = false;
      try {
        const sub = await conn.client.subscribe(
          "session/btwSubscribe",
          {
            session_id: targetSid,
            workspace: targetWorkspace || undefined,
            question,
            history: prevTurns,
            request_id: reqId,
          },
          (notif) => {
            const curEntry = btwSubsRef.current.get(targetSid);
            if (finishedEarly || !curEntry || curEntry.gen !== gen) return;
            const st = conn.store.getState();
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
              onDone?.();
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
          conn.store
            .getState()
            .failBtwRequest(targetSid, err instanceof Error ? err.message : String(err));
        }
      }
    },
    [],
  );

  const startBtw = useCallback(
    async (question: string, onDone?: () => void) => {
      if (!activeSessionId) return;
      await startBtwFor(activeSessionId, activeWorkspace, question, onDone);
    },
    [activeSessionId, activeWorkspace, startBtwFor],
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
        isAcp: isActiveAcp,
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
        onJumpToSeq: (targetSid, seq) => void conn.sync.jumpToSeq(targetSid, seq),
      }).catch((err) => {
        conn.store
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

  useEffect(() => {
    if (!portPreview) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setPortPreview(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [portPreview]);

  useEffect(() => {
    if (!splitMenuOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (splitMenuRef.current?.contains(e.target as Node)) return;
      setSplitMenuOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        setSplitMenuOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [splitMenuOpen]);

  const pickSecondarySessionId = useCallback(
    (preferredId?: string): string | undefined => {
      if (preferredId) return preferredId;
      const st = conn.store.getState();
      const currentActive = st.activeSessionId;
      const otherTab = st.openTabs.find((id) => id !== currentActive);
      if (otherTab) return otherTab;
      const otherRecent = (sessionsData?.sessions ?? []).find(
        (s) => !s.archived_at && s.session_id !== currentActive,
      );
      return otherRecent?.session_id ?? currentActive ?? undefined;
    },
    [sessionsData?.sessions],
  );

  const pickSecondarySessionIdRef = useRef(pickSecondarySessionId);
  pickSecondarySessionIdRef.current = pickSecondarySessionId;

  const unarchivedSplitSessions = useMemo(
    () => (sessionsData?.sessions ?? []).filter((s) => !s.archived_at),
    [sessionsData?.sessions],
  );

  const resolvedSecondarySessionId = useMemo(() => {
    if (splitSecondary?.kind !== "session") return undefined;
    if (!sessionsData) {
      return splitSecondary.targetId || pickSecondarySessionId();
    }
    const isUnarchived = (sid?: string | null) =>
      Boolean(sid && unarchivedSplitSessions.some((s) => s.session_id === sid));
    if (isUnarchived(splitSecondary.targetId)) {
      return splitSecondary.targetId;
    }
    const picked = pickSecondarySessionId();
    if (isUnarchived(picked)) {
      return picked;
    }
    return unarchivedSplitSessions[0]?.session_id;
  }, [splitSecondary, sessionsData, unarchivedSplitSessions, pickSecondarySessionId]);

  useEffect(() => {
    const onOpenPrompts = () => setPromptAppsOpen(true);
    const onOpenArena = () => setArenaOpen(true);
    const onOpenPinnedApps = () => setPinnedAppsOpen(true);
    const onOpenShortcuts = () => setShortcutsOpen(true);
    const onOpenAdvisor = (e: Event) => {
      const detail = (
        e as CustomEvent<{ mode?: "advisor" | "committee"; prompt?: string } | undefined>
      ).detail;
      setAdvisorMounted(true);
      setAdvisorState({
        open: true,
        mode: detail?.mode,
        prompt: detail?.prompt,
      });
    };
    const onOpenHandoff = (e: Event) => {
      const detail = (
        e as CustomEvent<{ sessionId?: string; workspace?: string } | undefined>
      ).detail;
      const st = conn.store.getState();
      const targetSid = detail?.sessionId || st.activeSessionId;
      if (!targetSid) {
        st.pushToast("warn", "请先选择一个会话再发起交接");
        return;
      }
      const targetSummary = sessionsByIdRef.current.get(targetSid);
      const targetWs =
        targetSummary?.project ||
        detail?.workspace ||
        targetSummary?.workspace ||
        st.selectedWorkspace ||
        authRef.current?.default_workspace ||
        "";
      setHandoffState({ open: true, sessionId: targetSid, workspace: targetWs });
    };
    const onOpenDistill = (e: Event) => {
      const detail = (e as CustomEvent<{ goal?: string }>).detail;
      setDistillState({ open: true, goal: detail?.goal });
    };
    const onOpenSendIm = (e: Event) => {
      const detail = (e as CustomEvent<{ title?: string; text?: string }>).detail;
      if (detail && typeof detail.text === "string") {
        setSendImState({ open: true, title: detail.title, text: detail.text });
        return;
      }
      const sid = conn.store.getState().activeSessionId;
      let fallbackTitle = detail?.title;
      let fallbackText = "";
      if (sid) {
        const events = conn.store.getState().sessions[sid]?.events ?? [];
        for (let i = events.length - 1; i >= 0; i -= 1) {
          const ev = events[i];
          const p = (ev.payload ?? {}) as Record<string, unknown>;
          if (ev.kind === "turn_finished" && typeof p.text === "string" && p.text.trim()) {
            fallbackTitle = fallbackTitle || `Praxis 回复 #${ev.seq}`;
            fallbackText = p.text.trim();
            break;
          }
        }
      }
      setSendImState({ open: true, title: fallbackTitle, text: fallbackText });
    };
    const onOpenTurnDiff = (e: Event) => {
      const detail = (
        e as CustomEvent<{ turnId?: string; sessionId?: string; workspace?: string } | undefined>
      ).detail;
      const st = conn.store.getState();
      const targetSessionId = detail?.sessionId || st.activeSessionId || undefined;
      if (detail?.sessionId && detail.sessionId !== st.activeSessionId) {
        const targetWorkspace =
          detail.workspace ||
          sessionsByIdRef.current.get(detail.sessionId)?.workspace ||
          st.sessionWorkspaces[detail.sessionId] ||
          st.selectedWorkspace ||
          authRef.current?.default_workspace ||
          "";
        setDiffOverrideTarget({ sessionId: detail.sessionId, workspace: targetWorkspace });
      } else {
        setDiffOverrideTarget(null);
      }
      if (detail?.turnId) {
        st.openTurnDiff(detail.turnId, targetSessionId);
      } else {
        st.openRightTab("diff");
      }
    };
    const onToggleSplit = (e: Event) => {
      const detail = (e as CustomEvent<Partial<SplitSecondaryState> | undefined>).detail;
      const st = conn.store.getState();
      if (detail?.kind) {
        const nextKind = detail.kind;
        const nextTargetId =
          nextKind === "session"
            ? pickSecondarySessionIdRef.current(detail.targetId)
            : detail.targetId;
        st.setSplitSecondary({
          kind: nextKind,
          targetId: nextTargetId,
          url: detail.url,
          title: detail.title,
        });
        st.setViewMode("chat");
        return;
      }
      if (st.splitSecondary) {
        st.setSplitSecondary(null);
        return;
      }
      const candidateSid = pickSecondarySessionIdRef.current();
      const useSession = Boolean(candidateSid && candidateSid !== st.activeSessionId);
      st.setSplitSecondary(
        useSession
          ? { kind: "session", targetId: candidateSid }
          : { kind: "terminal" },
      );
      st.setViewMode("chat");
    };
    const onOpenPortPreview = (e: Event) => {
      const detail = (e as CustomEvent<{ url?: string; label?: string }>).detail;
      if (!detail?.url) return;
      setPortPreview({ url: detail.url, label: detail.label });
      setPortPreviewNonce((n) => n + 1);
    };
    const onOpenAutomations = () => setAutomationsOpen(true);
    const onOpenNativeBrowser = (e: Event) => {
      const detail = (e as CustomEvent<{ url?: string; label?: string } | undefined>).detail;
      if (detail?.url) {
        const nextNonce = ++nativeBrowserNonceRef.current;
        setNativeBrowserReq({
          url: detail.url,
          nonce: nextNonce,
        });
      }
      conn.store.getState().openRightTab("browser");
    };
    const onTriggerDigest = (e: Event) => {
      const detail = (
        e as CustomEvent<{ sessionId?: string; workspace?: string } | undefined>
      ).detail;
      const st = conn.store.getState();
      const targetSid = detail?.sessionId || st.activeSessionId;
      st.openRightTab("memory");
      if (!targetSid) {
        st.pushToast("warn", "请先选择一个会话再提取记忆");
        return;
      }
      const targetSummary = sessionsByIdRef.current.get(targetSid);
      const targetWs =
        targetSummary?.project ||
        detail?.workspace ||
        targetSummary?.workspace ||
        st.selectedWorkspace ||
        authRef.current?.default_workspace ||
        "";
      const win = window as Window & { __praxisMemoryPanelMounted?: boolean };
      const cur = memoryPanelTargetRef.current;
      if (
        win.__praxisMemoryPanelMounted &&
        cur.sessionId === targetSid &&
        cur.workspace === targetWs
      ) {
        return;
      }
      if (win.__praxisMemoryPanelMounted) {
        e.stopImmediatePropagation();
      }
      setDigestTarget(
        detail?.sessionId || detail?.workspace
          ? { sessionId: targetSid, workspace: targetWs }
          : null,
      );
      setDigestTriggerSeq((n) => n + 1);
    };

    window.addEventListener("praxis:open-prompts", onOpenPrompts);
    window.addEventListener("praxis:open-arena", onOpenArena);
    window.addEventListener("praxis:open-pinned-apps", onOpenPinnedApps);
    window.addEventListener("praxis:open-shortcuts", onOpenShortcuts);
    window.addEventListener("praxis:open-advisor", onOpenAdvisor);
    window.addEventListener("praxis:open-handoff", onOpenHandoff);
    window.addEventListener("praxis:open-distill", onOpenDistill);
    window.addEventListener("praxis:open-send-im", onOpenSendIm);
    window.addEventListener("praxis:open-turn-diff", onOpenTurnDiff);
    window.addEventListener("praxis:toggle-split", onToggleSplit);
    window.addEventListener("praxis:open-port-preview", onOpenPortPreview);
    window.addEventListener("praxis:open-automations", onOpenAutomations);
    window.addEventListener("praxis:open-native-browser", onOpenNativeBrowser);
    window.addEventListener("praxis:trigger-memory-digest", onTriggerDigest, true);
    return () => {
      window.removeEventListener("praxis:open-prompts", onOpenPrompts);
      window.removeEventListener("praxis:open-arena", onOpenArena);
      window.removeEventListener("praxis:open-pinned-apps", onOpenPinnedApps);
      window.removeEventListener("praxis:open-shortcuts", onOpenShortcuts);
      window.removeEventListener("praxis:open-advisor", onOpenAdvisor);
      window.removeEventListener("praxis:open-handoff", onOpenHandoff);
      window.removeEventListener("praxis:open-distill", onOpenDistill);
      window.removeEventListener("praxis:open-send-im", onOpenSendIm);
      window.removeEventListener("praxis:open-turn-diff", onOpenTurnDiff);
      window.removeEventListener("praxis:toggle-split", onToggleSplit);
      window.removeEventListener("praxis:open-port-preview", onOpenPortPreview);
      window.removeEventListener("praxis:open-automations", onOpenAutomations);
      window.removeEventListener("praxis:open-native-browser", onOpenNativeBrowser);
      window.removeEventListener("praxis:trigger-memory-digest", onTriggerDigest, true);
    };
  }, []);

  const handleSpawnWithProfile = useCallback(
    async (profile: SavedAgentProfile) => {
      if (profile.backend === "acp" && !profile.acpProfile?.trim()) {
        conn.store
          .getState()
          .pushToast("warn", `角色「${profile.name}」未配置 ACP Profile，请删除后重新选择`);
        return;
      }
      const ws = activeWorkspace || selectedWorkspace || auth?.default_workspace || "";
      if (!ws) {
        conn.store.getState().pushToast("warn", "没有可用工作区");
        return;
      }
      try {
        const created = await conn.client.call(
          "session/create",
          profile.backend === "acp" && profile.acpProfile
            ? {
                workspace: ws,
                backend: "acp",
                profile: profile.acpProfile,
                effort: profile.effort,
              }
            : {
                workspace: ws,
                model: profile.model,
                effort: profile.effort,
              },
        );
        if (profile.backend === "native" && profile.mode) {
          await conn.client
            .call("control/apply", {
              session_id: created.session_id,
              workspace: created.workspace || ws,
              control: { set_mode: profile.mode as Mode },
            })
            .catch(() => {});
        }
        if (profile.systemHint?.trim()) {
          conn.store
            .getState()
            .setDraftText(created.session_id, `${profile.systemHint.trim()}\n\n`);
        }
        selectSession(created.session_id, { workspace: created.workspace || ws });
        setViewMode("chat");
        if (window.innerWidth < 1024) {
          setRightDrawerOpen(false);
        }
        void queryClient.invalidateQueries({ queryKey: ["sessions"] });
        conn.store.getState().pushToast("ok", `已按角色「${profile.name}」创建新会话`);
      } catch (err) {
        conn.store
          .getState()
          .pushToast("error", `创建失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    },
    [
      activeWorkspace,
      selectedWorkspace,
      auth?.default_workspace,
      selectSession,
      setViewMode,
      setRightDrawerOpen,
      queryClient,
    ],
  );

  const handleLogout = useCallback(async () => {
    try {
      await logout();
      setAuth((prev) => (prev ? { ...prev, authenticated: false } : prev));
    } catch (err) {
      conn.store
        .getState()
        .pushToast("error", `退出登录失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  }, []);

  const { data: promptSkillsData } = useQuery({
    queryKey: ["skills-list", activeWorkspace],
    queryFn: () => conn.client.call("skills/list", { workspace: activeWorkspace || undefined }),
    enabled:
      promptAppsOpen &&
      Boolean(auth?.authenticated) &&
      connectionState === "connected",
    staleTime: 60_000,
  });

  const availablePromptSkills = useMemo(() => {
    const raw = (promptSkillsData as { skills?: Array<Record<string, unknown>> } | undefined)?.skills;
    if (!Array.isArray(raw)) return [];
    return raw
      .map((s) => ({
        name: String(s.name ?? "").trim(),
        description: typeof s.description === "string" ? s.description : undefined,
      }))
      .filter((s) => s.name.length > 0);
  }, [promptSkillsData]);

  const handleRunPromptApp = useCallback(
    async (
      promptText: string,
      opts?: { model?: string; mode?: string; autoSend?: boolean },
    ) => {
      const st = conn.store.getState();
      const sid = st.activeSessionId;
      if (!sid) {
        st.pushToast("warn", "请先选择一个会话");
        return;
      }
      const ws =
        sessionsByIdRef.current.get(sid)?.workspace ||
        st.selectedWorkspace ||
        st.defaultWorkspace ||
        authRef.current?.default_workspace ||
        "";
      st.setViewMode("chat");

      if (opts?.mode || opts?.model) {
        try {
          if (opts.mode) {
            await conn.client.call("control/apply", {
              session_id: sid,
              workspace: ws,
              control: { set_mode: opts.mode as Mode },
            });
          }
          if (opts.model) {
            await conn.client.call("control/apply", {
              session_id: sid,
              workspace: ws,
              control: { set_model: opts.model },
            });
          }
          void queryClient.invalidateQueries({ queryKey: ["session-show", sid] });
        } catch (err) {
          void queryClient.invalidateQueries({ queryKey: ["session-show", sid] });
          const msg = err instanceof Error ? err.message : String(err);
          if (opts?.autoSend) {
            st.pushToast("error", `切换会话参数失败，已中止自动发送: ${msg}`);
            st.setDraftText(sid, promptText);
            return;
          }
          st.pushToast("warn", `切换会话参数失败: ${msg}`);
        }
      }

      if (opts?.autoSend) {
        try {
          const isBusy = Boolean(conn.store.getState().sessions[sid]?.busy);
          if (isBusy) {
            await conn.client.call("inbox/queue", {
              session_id: sid,
              workspace: ws,
              text: promptText,
              client_msg_id: newClientMsgId(),
            });
            st.pushToast("ok", "已加入当前会话发送队列");
          } else {
            await conn.client.call("turn/start", {
              workspace: ws,
              session_id: sid,
              turn: { message: promptText },
              client_msg_id: newClientMsgId(),
            });
          }
        } catch (err) {
          st.pushToast("error", `发送失败: ${err instanceof Error ? err.message : String(err)}`);
        }
      } else {
        st.setDraftText(sid, promptText);
      }
    },
    [queryClient],
  );

  const visibleChatId = useAppStore(selectVisibleChatId);
  useEffect(() => {
    if (!visibleChatId || connectionState !== "connected") return;
    const markRead = () => conn.sync.markVisibleRead(visibleChatId);
    markRead();
    document.addEventListener("visibilitychange", markRead);
    return () => document.removeEventListener("visibilitychange", markRead);
  }, [visibleChatId, connectionState]);

  const unreadDone = useMemo(() => {
    const set = new Set<string>();
    for (const s of sessionsData?.sessions ?? []) {
      if (s.unread_count > 0 && s.session_id !== visibleChatId) {
        set.add(s.session_id);
      }
    }
    for (const n of appNotifications) {
      if (!n.read && n.kind === "done" && n.sessionId) {
        set.add(n.sessionId);
      }
    }
    return set;
  }, [sessionsData?.sessions, visibleChatId, appNotifications]);

  const [phoneTools, setPhoneTools] = useState(false);
  useEffect(() => setPhoneTools(false), [activeSessionId, viewMode]);

  const isChatStageActive =
    Boolean(botsRoute?.[1]) || (!activeTerminalTab && viewMode === "chat" && Boolean(activeSessionId && activeLive));

  useLayoutEffect(() => {
    const viewport = window.visualViewport;
    if (!isChatStageActive || !viewport) return;
    const root = document.documentElement;
    // Mobile browser bars and keyboards can resize the visible area before 100dvh updates.
    const syncHeight = () => {
      if (viewport.scale !== 1) return;
      root.style.setProperty("--chat-visible-height", `${viewport.height + viewport.offsetTop}px`);
    };
    syncHeight();
    viewport.addEventListener("resize", syncHeight);
    viewport.addEventListener("scroll", syncHeight);
    return () => {
      viewport.removeEventListener("resize", syncHeight);
      viewport.removeEventListener("scroll", syncHeight);
      root.style.removeProperty("--chat-visible-height");
    };
  }, [isChatStageActive]);

  useEffect(() => {
    if (!isChatStageActive) {
      chatDragDepthRef.current = 0;
      setChatFileDragging(false);
    }
  }, [isChatStageActive]);

  if (authLoading) {
    return (
      <div className="flex h-full items-center justify-center text-xs" style={{ color: "var(--text-muted)" }}>
        正在连接 Praxis Web...
      </div>
    );
  }

  const desktopTitleBar = desktopBridge && (desktopBridge.titleBarInset || desktopBridge.titleBarOverlay) && (
    <div
      className={`glass-surface flex h-9 min-h-9 shrink-0 items-center justify-between border-b text-xs ${
        desktopBridge.titleBarInset
          ? "desktop-drag-region pl-[76px] pr-2.5"
          : "desktop-drag-region pl-2.5 pr-[144px]"
      }`}
      style={{
        borderColor: "var(--border-subtle)",
        color: "var(--text-secondary)",
      }}
    >
      <span className="truncate font-medium">
        Praxis · {profileName}
      </span>
      {desktopBridge.profileKind !== "local" && (
        <button
          type="button"
          onClick={() => void desktopBridge.openHub()}
          className="rounded px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
          style={{ color: "var(--text-secondary)" }}
        >
          连接中心
        </button>
      )}
    </div>
  );

  if (!auth?.authenticated) {
    return (
      <div
        className={`flex h-full min-h-0 w-full flex-col overflow-hidden ${
          desktopBridge?.titleBarOverlay ? "border" : ""
        }`}
        style={{
          borderColor: desktopBridge?.titleBarOverlay ? "var(--border-subtle)" : undefined,
        }}
      >
        {desktopTitleBar}
        {desktopBridge && gatewayStatus && (
          <Suspense fallback={null}>
            <DesktopGatewayBanner
              status={gatewayStatus}
              restarting={restartingGateway}
              onViewLogs={() => setDiagnosticsOpen(true)}
              onRestart={() => void handleRestartGateway()}
              onOpenHub={() => void desktopBridge.openHub()}
            />
          </Suspense>
        )}
        <div className="min-h-0 flex-1">
          <LoginView
            version={auth?.version}
            remote={auth?.remote}
            onAuthenticated={() => void checkAuth()}
          />
        </div>
        {desktopBridge && (
          <Suspense fallback={null}>
            <DesktopDiagnosticsModal
              open={diagnosticsOpen}
              desktopBridge={desktopBridge}
              onClose={() => setDiagnosticsOpen(false)}
            />
          </Suspense>
        )}
      </div>
    );
  }

  const connColor =
    connectionState === "connected"
      ? "var(--ok)"
      : connectionState === "reconnecting" || connectionState === "connecting"
        ? "var(--warn)"
        : "var(--danger)";

  const drawerTabs: Array<{
    id: RightDrawerTab;
    label: string;
    icon: React.ReactNode;
    badge?: number;
    badgeNode?: React.ReactNode;
  }> = [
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
    { id: "memory", label: "记忆", icon: <BookOpen size={13} /> },
    { id: "ports", label: "端口", icon: <Radio size={13} /> },
    ...(desktopBridge?.supportsNativeBrowser
      ? [
          {
            id: "browser" as RightDrawerTab,
            label: "浏览器",
            icon: <AppWindow size={13} />,
            badgeNode: <NativeBrowserErrorBadge />,
          },
        ]
      : []),
    { id: "trace", label: "轨迹", icon: <Activity size={13} /> },
    { id: "scripts", label: "脚本", icon: <Play size={13} /> },
  ];

  const nativeBrowserSuspended =
    hasGlobalBrowserSuspend ||
    gitMenuOpen ||
    orchestrateOpen ||
    splitMenuOpen ||
    activeModal !== null ||
    automationsOpen ||
    promptAppsOpen ||
    arenaOpen ||
    pinnedAppsOpen ||
    diagnosticsOpen ||
    desktopSettingsOpen ||
    shortcutsOpen ||
    advisorState.open ||
    handoffState.open ||
    distillState.open ||
    sendImState.open ||
    Boolean(portPreview) ||
    drawerJumperOpen;

  const gitDirtyCount =
    (activeGitStatus?.staged?.length ?? 0) +
    (activeGitStatus?.unstaged?.length ?? 0) +
    (activeGitStatus?.untracked?.length ?? 0);

  const navigation = <WorkbenchNav
    bots={Boolean(botsRoute)} host={profileName || (conn.key === "local" ? auth.remote || location.host : hostLabel || conn.label)}
    count={decisionCount} gateway={!auth.no_auth && conn.key === "local"}
    onChat={() => setViewMode("chat")} openHub={desktopBridge ? () => void desktopBridge.openHub() : undefined}
    chrome={desktopBridge?.titleBarInset ? "desktop-drag-region pl-[76px] pr-2" : desktopBridge?.titleBarOverlay ? "desktop-drag-region pl-2 pr-[144px]" : "px-2"}
  />;

  if (botsRoute) {
    const bots = directory?.sessions.filter((s) => s.bot_instructions != null) ?? [];
    const active = activeBot;
    return (
      <div className="flex h-full min-h-0 flex-col">
        {navigation}
        <BotsView
          chats={sessionsData?.sessions ?? []}
          onJump={(sid, seq) => void conn.sync.jumpWithinSession(sid, seq)}
          bots={bots}
          active={active}
          workspace={activeWorkspace}
        >
          {(openPermissions) => active && (
            <SplitSecondarySessionPane
              onOpenPermissions={openPermissions}
              sessionId={active.session_id}
              fallbackWorkspace={active.workspace}
              summary={active}
              onLoadOlder={(sid) => void conn.sync.loadOlderPage(sid)}
              onReloadLatest={(sid) => void conn.sync.reloadLatestPage(sid)}
              onStartBtw={startBtwFor}
              onCancelBtw={(sid, clear) => void cancelBtwFor(sid, clear)}
              onJumpToSeq={(sid, seq) => void conn.sync.jumpWithinSession(sid, seq)}
            />
          )}
        </BotsView>
        <Toaster theme={theme} position={isMobile ? "top-center" : "bottom-right"} />
      </div>
    );
  }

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
      data-phone-chat={(isChatStageActive && !phoneTools) || undefined}
      className={`flex h-full min-h-0 w-full flex-col overflow-hidden ${
        desktopBridge?.titleBarOverlay ? "border" : ""
      }`}
      style={{
        background: "var(--bg-shell)",
        borderColor: desktopBridge?.titleBarOverlay ? "var(--border-subtle)" : undefined,
      }}
    >
      {navigation}
      <header className="glass-surface relative z-30 flex min-h-9 shrink-0 items-center justify-between gap-1.5 border-b border-[var(--border-subtle)] px-2 text-xs sm:gap-2 sm:px-2.5">
        <div className="flex min-w-0 flex-1 items-center gap-1">
          <button
            type="button"
            onClick={() => setSidebarOpen(!sidebarOpen)}
            className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:h-6 sm:w-6"
            style={{ color: sidebarOpen ? "var(--signal)" : "var(--text-secondary)" }}
            title="收起/展开左侧栏 (Cmd/Ctrl+B)"
            aria-label="切换左侧栏"
          >
            <PanelLeft size={15} />
          </button>

          {isChatStageActive && (
            <button
              type="button"
              className={`flex h-9 min-w-0 items-center justify-center gap-1 text-sm font-medium sm:hidden ${phoneTools ? "w-8 shrink-0" : "flex-1"}`}
              aria-label="会话与工作区工具"
              aria-expanded={phoneTools}
              onClick={() => setPhoneTools(!phoneTools)}
            >
              {!phoneTools && (
                <span className="truncate">{activeSummary?.name || activeSummary?.title || "对话"}</span>
              )}
              <ChevronDown size={16} className={phoneTools ? "rotate-180" : ""} />
            </button>
          )}
          <div className="phone-tabs contents">
            <TabBar
              sessionsById={sessionsById}
              decisions={decisions}
              onCreateTerminal={() => void createStandaloneTerminal()}
              onCloseTerminalTab={handleCloseTerminalTab}
            />
          </div>
        </div>

        {/* Right toolbar controls (compact stage switcher + high-frequency actions + overflow menu) */}
        <div className="flex shrink-0 items-center gap-1">
          {decisionCount > 0 && (
            <button
              type="button"
              onClick={() => openRightTab("decisions")}
              className="inline-flex h-7 min-w-7 items-center justify-center gap-1 rounded-md border px-1.5 font-medium sm:h-6 sm:min-w-0"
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
              <span className="hidden sm:inline">待决定</span>
            </button>
          )}

          <DesktopStageNav
            viewMode={viewMode}
            hasActiveTerminalTab={Boolean(activeTerminalTab)}
            forumUnreadCount={forumUnreadCount}
            gitDirtyCount={gitDirtyCount}
            onSelectView={setViewMode}
          />

          <div className="phone-extra contents">
            <HeaderToolsMenu
              pinnedAppsCount={pinnedApps.length}
              onOpenPrompts={() => setPromptAppsOpen(true)}
              onOpenArena={() => setArenaOpen(true)}
              onOpenPinnedApps={() => setPinnedAppsOpen(true)}
              onOpenAutomations={() => setAutomationsOpen(true)}
            />

            <button
              type="button"
              onClick={() => setActiveModal("palette")}
              className="inline-flex h-7 w-7 items-center justify-center gap-1 rounded border hover:bg-[var(--bg-hover)] sm:h-6 sm:w-auto sm:px-1.5"
              style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
              title="命令面板 (Cmd+K)"
              aria-label="命令面板"
            >
              <Command size={12} />
              <span className="hidden sm:inline">K</span>
            </button>
          </div>

          <NotificationCenter
            sessions={sessionsData?.sessions ?? []}
            openTabs={openTabs}
            decisions={decisions}
            unreadDone={unreadDone}
            activeSessionId={activeSessionId}
            onJumpToSession={(sid, openDecisions) => {
              ensureWorkspaceVisibleForSession(sid);
              selectSession(sid);
              setViewMode("chat");
              if (openDecisions) {
                openRightTab("decisions");
              }
            }}
          />

          <HeaderOverflowMenu
            connectionState={connectionState}
            connColor={connColor}
            activeSessionId={activeSessionId}
            onOpenOutline={() => setActiveModal("outline")}
            onOpenAuth={() => openStatusTab("auth")}
            onOpenStatus={() => setActiveModal("status")}
            onOpenHelp={() => setShortcutsOpen(true)}
            onLogout={!auth.no_auth ? handleLogout : undefined}
          />

          <button
            type="button"
            onClick={() => setRightDrawerOpen(!rightDrawerOpen)}
            className="inline-flex h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)] sm:h-6 sm:w-6"
            style={{ color: rightDrawerOpen ? "var(--accent)" : "var(--text-secondary)" }}
            title="收起/展开右侧工作台 (Cmd/Ctrl+\)"
            aria-label="切换右侧工作台"
          >
            <PanelRight size={14} />
          </button>
        </div>
      </header>

      {desktopBridge && gatewayStatus && (
        <Suspense fallback={null}>
          <DesktopGatewayBanner
            status={gatewayStatus}
            restarting={restartingGateway}
            onViewLogs={() => setDiagnosticsOpen(true)}
            onRestart={() => void handleRestartGateway()}
            onOpenHub={() => void desktopBridge.openHub()}
          />
        </Suspense>
      )}

      {/* Mobile & Tablet Workspace Stage Switcher (< 1024px) */}
      <nav
        aria-label="移动端视图切换"
        className="phone-stage glass-surface flex shrink-0 items-center border-b px-2 py-1 text-xs lg:hidden"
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
      <div className="relative flex min-h-0 flex-1 overflow-hidden md:p-1 md:gap-1.5">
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
          className="praxis-stage-frame relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden md:rounded-[14px] md:border"
          style={{ borderColor: "var(--border-subtle)" }}
          onDragEnter={(e) => {
            if (!isChatStageActive || !e.dataTransfer?.types?.includes("Files")) return;
            e.preventDefault();
            chatDragDepthRef.current += 1;
            setChatFileDragging(true);
          }}
          onDragOver={(e) => {
            if (!isChatStageActive || !e.dataTransfer?.types?.includes("Files")) return;
            e.preventDefault();
            e.dataTransfer.dropEffect = "copy";
          }}
          onDragLeave={(e) => {
            if (!isChatStageActive || !e.dataTransfer?.types?.includes("Files")) return;
            e.preventDefault();
            chatDragDepthRef.current = Math.max(0, chatDragDepthRef.current - 1);
            if (chatDragDepthRef.current === 0) {
              setChatFileDragging(false);
            }
          }}
          onDrop={(e) => {
            chatDragDepthRef.current = 0;
            setChatFileDragging(false);
            if (!isChatStageActive || e.defaultPrevented) return;
            const files = e.dataTransfer?.files ? Array.from(e.dataTransfer.files) : [];
            if (files.length === 0) return;
            e.preventDefault();
            e.stopPropagation();
            const targetEl = e.target as HTMLElement | null;
            const secondaryPane = targetEl?.closest<HTMLElement>('[data-drop-pane="secondary"]');
            const targetSessionId = secondaryPane?.dataset.dropSessionId || activeSessionId;
            const targetIsPrimary = !secondaryPane;
            window.dispatchEvent(
              new CustomEvent("praxis:drop-files", {
                detail: { files, sessionId: targetSessionId, isPrimary: targetIsPrimary },
              }),
            );
          }}
        >
          {isChatStageActive && chatFileDragging && (
            <div
              className="pointer-events-none absolute inset-3 z-40 flex flex-col items-center justify-center gap-2 rounded-xl border-2 border-dashed backdrop-blur-xs"
              style={{
                borderColor: "var(--accent)",
                background: "color-mix(in srgb, var(--bg-surface) 88%, transparent)",
                color: "var(--text-primary)",
              }}
            >
              <Upload size={28} style={{ color: "var(--accent)" }} />
              <div className="text-sm font-semibold">松开以上传文件到当前会话</div>
              <div className="text-xs" style={{ color: "var(--text-secondary)" }}>
                文件将自动附加到输入框发送队列
              </div>
            </div>
          )}
          {openTerminalTabs.map((t) => {
            const isActive = activeTerminalTab?.id === t.id;
            return (
              <div
                key={t.id}
                className={isActive ? "flex min-h-0 flex-1 flex-col" : "hidden"}
              >
                <Suspense fallback={<PanelFallback />}>
                  <TerminalPanel
                    workspace={t.workspace}
                    sessionId={activeSessionId}
                    standaloneTerminalId={t.id}
                    fullScreen
                    visible={isActive}
                    onStandaloneClosed={(id) => handleCloseTerminalTab(id)}
                    onStandaloneReplaced={(oldId, info) => {
                      const replaced = replaceTerminalTab(oldId, {
                        id: info.terminal_id,
                        title: info.title || shortShell(info.shell),
                        workspace: info.workspace,
                      });
                      if (!replaced) {
                        void conn.client.call("terminal/close", { terminal_id: info.terminal_id }).catch(() => {});
                      }
                    }}
                  />
                </Suspense>
              </div>
            );
          })}
          {!activeTerminalTab &&
            (viewMode === "forum" ? (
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
                key={`fs-${filesWorkspace}`}
                sessionId={activeSessionId ?? ""}
                workspace={filesWorkspace}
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
                key={`fullscreen-terminal-${activeWorkspace}`}
                selectionRef={terminalSelection}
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
              {/* Floating Session Identity Strip + Compact Git Pill & Orchestration Popover */}
              <div className="phone-session-strip relative z-10 shrink-0">
                <div
                  className="flex items-center justify-between gap-2 px-2.5 py-1 text-xs"
                  style={{ background: "var(--bg-canvas)" }}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span className="truncate font-semibold tracking-tight sm:hidden">
                      {activeSummary?.name || activeSummary?.title || "新对话"}
                    </span>
                    {activeGitStatus?.is_repo && activeGitStatus.branch && (
                      <>
                        <button
                          ref={gitPillBtnRef}
                          type="button"
                          onClick={() => setGitMenuOpen((v) => !v)}
                          className="mono inline-flex h-6 min-w-0 shrink-0 items-center gap-1 rounded-full border px-2 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor: gitMenuOpen
                              ? "var(--accent-border)"
                              : gitDirtyCount > 0
                                ? "var(--signal-border)"
                                : "var(--border-subtle)",
                            background: gitMenuOpen
                              ? "var(--accent-soft)"
                              : gitDirtyCount > 0
                                ? "var(--signal-soft)"
                                : "var(--bg-surface)",
                            color: gitMenuOpen
                              ? "var(--accent)"
                              : gitDirtyCount > 0
                                ? "var(--signal)"
                                : "var(--text-secondary)",
                          }}
                          title="Git 分支操作与 Diff 控制中心"
                          aria-expanded={gitMenuOpen}
                        >
                          <GitBranch size={11} className="shrink-0" />
                          <span className="max-w-[84px] truncate sm:max-w-[180px]">
                            {activeGitStatus.branch}
                          </span>
                          {gitDirtyCount > 0 && <span className="tabular">· {gitDirtyCount}</span>}
                          {(activeGitStatus.ahead > 0 || activeGitStatus.behind > 0) && (
                            <span className="tabular">
                              ↑{activeGitStatus.ahead}↓{activeGitStatus.behind}
                            </span>
                          )}
                          <ChevronDown size={10} className="shrink-0 opacity-70" />
                        </button>
                        {gitMenuOpen &&
                          gitMenuPortalStyle &&
                          typeof document !== "undefined" &&
                          createPortal(
                            <div
                              ref={gitMenuPanelRef}
                              className="praxis-animate-in z-50 rounded-xl border p-1.5 text-xs"
                              style={{
                                ...gitMenuPortalStyle,
                                background: "var(--bg-surface)",
                                borderColor: "var(--border-strong)",
                                boxShadow: "var(--shadow-popover)",
                              }}
                            >
                              <button
                                type="button"
                                onClick={() => {
                                  setGitMenuOpen(false);
                                  setViewMode("git");
                                }}
                                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
                                style={{ color: "var(--text-primary)" }}
                              >
                                <FileDiff size={13} style={{ color: "var(--signal)" }} />
                                <span>打开 Git & Diff 控制中心</span>
                              </button>
                              <button
                                type="button"
                                disabled={gitMenuBusy}
                                onClick={() => {
                                  setGitMenuOpen(false);
                                  void quickGitOp("pull");
                                }}
                                className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)] disabled:opacity-45"
                                style={{ color: "var(--text-primary)" }}
                              >
                                <span className="flex items-center gap-2">
                                  <ArrowDownToLine size={13} style={{ color: "var(--accent)" }} />
                                  <span>Git Pull</span>
                                </span>
                                {activeGitStatus.behind > 0 && (
                                  <span className="mono tabular text-[10px]" style={{ color: "var(--text-muted)" }}>
                                    ↓{activeGitStatus.behind}
                                  </span>
                                )}
                              </button>
                              <button
                                type="button"
                                disabled={gitMenuBusy}
                                onClick={() => {
                                  setGitMenuOpen(false);
                                  void quickGitOp("push");
                                }}
                                className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)] disabled:opacity-45"
                                style={{ color: "var(--text-primary)" }}
                              >
                                <span className="flex items-center gap-2">
                                  <ArrowUpFromLine size={13} style={{ color: "var(--accent)" }} />
                                  <span>Git Push</span>
                                </span>
                                {activeGitStatus.ahead > 0 && (
                                  <span className="mono tabular text-[10px]" style={{ color: "var(--text-muted)" }}>
                                    ↑{activeGitStatus.ahead}
                                  </span>
                                )}
                              </button>
                            </div>,
                            document.body,
                          )}
                      </>
                    )}
                    <SubagentTrackPill
                      parentSessionId={activeSessionId}
                      sessions={sessionsData?.sessions ?? []}
                      decisions={decisions}
                      expanded={subagentTrackOpen}
                      onToggle={() => setSubagentTrackOpen((v) => !v)}
                    />
                  </div>
                  <div className="flex shrink-0 items-center gap-0.5">
                    <button
                      ref={orchestrateBtnRef}
                      type="button"
                      onClick={() => setOrchestrateOpen((v) => !v)}
                      className="inline-flex h-6 items-center justify-center gap-1 rounded-md px-1.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{
                        background: orchestrateOpen ? "var(--accent-soft)" : "transparent",
                        color: orchestrateOpen ? "var(--accent)" : "var(--text-secondary)",
                      }}
                      title="多 Agent 编排：顾问 / 会诊 / 交接 / 沉淀 / 推送"
                      aria-label="编排"
                      aria-expanded={orchestrateOpen}
                    >
                      <Sparkles size={12} style={{ color: "var(--accent)" }} />
                      <span>编排</span>
                      <ChevronDown size={10} style={{ color: "var(--text-muted)" }} />
                    </button>
                    {orchestrateOpen &&
                      orchestratePortalStyle &&
                      typeof document !== "undefined" &&
                      createPortal(
                        <div
                          ref={orchestratePanelRef}
                          className="praxis-animate-in z-50 rounded-xl border p-1.5 text-xs"
                          style={{
                            ...orchestratePortalStyle,
                            background: "var(--bg-surface)",
                            borderColor: "var(--border-strong)",
                            boxShadow: "var(--shadow-popover)",
                          }}
                        >
                          <button
                            type="button"
                            onClick={() => {
                              setOrchestrateOpen(false);
                              setAdvisorMounted(true);
                              setAdvisorState({ open: true, mode: "advisor" });
                            }}
                            className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
                            style={{ color: "var(--text-primary)" }}
                          >
                            <span className="flex items-center gap-2">
                              <Users size={13} style={{ color: "var(--accent)" }} />
                              <span>顾问审查 (Advisor)</span>
                            </span>
                            <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                              /advisor
                            </span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setOrchestrateOpen(false);
                              setAdvisorMounted(true);
                              setAdvisorState({ open: true, mode: "committee" });
                            }}
                            className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
                            style={{ color: "var(--text-primary)" }}
                          >
                            <span className="flex items-center gap-2">
                              <Users size={13} style={{ color: "var(--signal)" }} />
                              <span>双专家会诊 (Committee)</span>
                            </span>
                            <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                              /committee
                            </span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setOrchestrateOpen(false);
                              setHandoffState({
                                open: true,
                                sessionId: activeSessionId ?? undefined,
                                workspace: activeProjectWorkspace,
                              });
                            }}
                            className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
                            style={{ color: "var(--text-primary)" }}
                          >
                            <span className="flex items-center gap-2">
                              <Share2 size={13} style={{ color: "var(--signal)" }} />
                              <span>交接并直开新会话</span>
                            </span>
                            <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                              /handoff
                            </span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setOrchestrateOpen(false);
                              setDistillState({ open: true });
                            }}
                            className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
                            style={{ color: "var(--text-primary)" }}
                          >
                            <span className="flex items-center gap-2">
                              <Wand2 size={13} style={{ color: "var(--accent)" }} />
                              <span>沉淀为技能 / 模板</span>
                            </span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setOrchestrateOpen(false);
                              window.dispatchEvent(new CustomEvent("praxis:open-send-im"));
                            }}
                            className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
                            style={{ color: "var(--text-primary)" }}
                          >
                            <span className="flex items-center gap-2">
                              <MessageSquareShare size={13} style={{ color: "var(--text-secondary)" }} />
                              <span>推送回复到飞书 / IM</span>
                            </span>
                          </button>
                        </div>,
                        document.body,
                      )}
                    <div ref={splitMenuRef} className="relative">
                      <button
                        type="button"
                        onClick={() => setSplitMenuOpen((v) => !v)}
                        className="inline-flex h-6 items-center justify-center gap-1 rounded-md px-1.5 text-[11px] hover:bg-[var(--bg-hover)]"
                        style={{
                          background: splitSecondary ? "var(--accent-soft)" : "transparent",
                          color: splitSecondary ? "var(--accent)" : "var(--text-secondary)",
                        }}
                        title="双栏分屏工作台 (/split)"
                        aria-label="分屏"
                        aria-expanded={splitMenuOpen}
                      >
                        <Columns2 size={12} />
                        <span className="hidden sm:inline">分屏</span>
                        <ChevronDown size={10} style={{ color: "var(--text-muted)" }} />
                      </button>
                      {splitMenuOpen && (
                        <div
                          className="praxis-animate-in absolute right-0 top-full z-50 mt-1 w-44 rounded-lg border p-1 text-xs shadow-xl"
                          style={{
                            background: "var(--bg-surface)",
                            borderColor: "var(--border-strong)",
                            boxShadow: "var(--shadow-popover)",
                          }}
                        >
                          <button
                            type="button"
                            onClick={() => {
                              setSplitSecondary({
                                kind: "session",
                                targetId: pickSecondarySessionId(),
                              });
                              setSplitMenuOpen(false);
                            }}
                            className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                            style={{
                              color:
                                splitSecondary?.kind === "session"
                                  ? "var(--accent)"
                                  : "var(--text-primary)",
                            }}
                          >
                            <MessageSquare size={12} />
                            <span>并排会话</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setSplitSecondary({ kind: "terminal" });
                              setSplitMenuOpen(false);
                            }}
                            className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                            style={{
                              color:
                                splitSecondary?.kind === "terminal"
                                  ? "var(--accent)"
                                  : "var(--text-primary)",
                            }}
                          >
                            <Terminal size={12} />
                            <span>分屏终端</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setSplitSecondary({ kind: "files" });
                              setSplitMenuOpen(false);
                            }}
                            className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                            style={{
                              color:
                                splitSecondary?.kind === "files"
                                  ? "var(--accent)"
                                  : "var(--text-primary)",
                            }}
                          >
                            <FileCode2 size={12} />
                            <span>工作区文件</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setSplitSecondary({ kind: "port", url: splitSecondary?.url });
                              setSplitMenuOpen(false);
                            }}
                            className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                            style={{
                              color:
                                splitSecondary?.kind === "port"
                                  ? "var(--accent)"
                                  : "var(--text-primary)",
                            }}
                          >
                            <Globe size={12} />
                            <span>端口实时预览</span>
                          </button>
                          {splitSecondary && (
                            <button
                              type="button"
                              onClick={() => {
                                setSplitSecondary(null);
                                setSplitMenuOpen(false);
                              }}
                              className="mt-1 flex w-full items-center gap-2 border-t px-2 py-1.5 text-left hover:bg-[var(--danger-soft)]"
                              style={{
                                borderColor: "var(--border-subtle)",
                                color: "var(--danger)",
                              }}
                            >
                              <X size={12} />
                              <span>关闭分屏</span>
                            </button>
                          )}
                        </div>
                      )}
                    </div>
                    <button
                      type="button"
                      onClick={() => window.dispatchEvent(new CustomEvent("praxis:open-timeline-search"))}
                      className="inline-flex h-6 items-center justify-center gap-1 rounded-md px-1.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{ color: "var(--text-secondary)" }}
                      title="搜本会话 (Cmd/Ctrl+F)"
                      aria-label="搜本会话"
                    >
                      <Search size={12} />
                      <span className="hidden sm:inline">搜本会话</span>
                    </button>
                    {activeSessionId && <ExportChatButton key={`export-${activeSessionId}`} sessionId={activeSessionId} />}
                    <button
                      type="button"
                      onClick={() => setViewMode("files")}
                      className="hidden h-6 items-center justify-center gap-1 rounded-md px-1.5 text-[11px] hover:bg-[var(--bg-hover)] lg:inline-flex"
                      style={{ color: "var(--text-secondary)" }}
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

              <SplitPaneWorkspace
                enabled={Boolean(splitSecondary)}
                secondaryKind={splitSecondary?.kind ?? "session"}
                onCloseSecondary={() => setSplitSecondary(null)}
                secondaryHeader={(() => {
                  if (!splitSecondary) return null;
                  const kindButtons = (
                    <div className="inline-flex shrink-0 items-center gap-0.5 rounded border p-0.5 text-[10px]" style={{ borderColor: "var(--border-subtle)" }}>
                      {(
                        [
                          ["session", "会话"],
                          ["terminal", "终端"],
                          ["files", "文件"],
                          ["port", "端口"],
                        ] as const
                      ).map(([k, lbl]) => (
                        <button
                          key={k}
                          type="button"
                          onClick={() =>
                            setSplitSecondary({
                              kind: k,
                              targetId:
                                k === "session"
                                  ? pickSecondarySessionId(resolvedSecondarySessionId)
                                  : undefined,
                              url: k === "port" ? splitSecondary.url : undefined,
                            })
                          }
                          className="rounded px-1.5 py-0.5"
                          style={
                            splitSecondary.kind === k
                              ? { background: "var(--accent-soft)", color: "var(--accent)" }
                              : { color: "var(--text-muted)" }
                          }
                        >
                          {lbl}
                        </button>
                      ))}
                    </div>
                  );
                  if (splitSecondary.kind === "session") {
                    const secSid = resolvedSecondarySessionId;
                    return (
                      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                        <SplitSessionPicker
                          sessions={unarchivedSplitSessions}
                          current={secSid}
                          primary={activeSessionId}
                          onSelect={(targetId) => setSplitSecondary({ ...splitSecondary, targetId })}
                        />
                        {secSid && secSid !== activeSessionId && (
                          <button
                            type="button"
                            onClick={() => {
                              selectSession(secSid);
                              setViewMode("chat");
                            }}
                            className="inline-flex shrink-0 items-center gap-0.5 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                            style={{
                              borderColor: "var(--border-default)",
                              color: "var(--text-secondary)",
                            }}
                            title="在主栏打开此会话"
                          >
                            <ArrowUpRight size={10} />
                            <span>主栏</span>
                          </button>
                        )}
                        {kindButtons}
                      </div>
                    );
                  }
                  return (
                    <div className="flex flex-wrap items-center justify-between gap-1.5">
                      <span className="truncate text-[11px]" style={{ color: "var(--text-secondary)" }}>
                        {splitSecondary.title ||
                          (splitSecondary.kind === "terminal"
                            ? shortDir(activeWorkspace || "终端")
                            : splitSecondary.kind === "files"
                              ? shortDir(activeWorkspace || "工作区文件")
                              : splitSecondary.url || "本地端口预览")}
                      </span>
                      {kindButtons}
                    </div>
                  );
                })()}
                primary={
                  <>
                    <SubagentTrack
                      parentSessionId={activeSessionId}
                      sessions={sessionsData?.sessions ?? []}
                      decisions={decisions}
                      collapsed={!subagentTrackOpen}
                      onCollapsedChange={(nextCollapsed) => setSubagentTrackOpen(!nextCollapsed)}
                      hideWhenCollapsed
                      onOpenAsTab={(sid) => {
                        selectSession(sid);
                        setViewMode("chat");
                      }}
                      onJumpToDecision={(sid) => {
                        selectSession(sid);
                        openRightTab("decisions");
                      }}
                    />
                    <Timeline
                      key={`timeline-${activeSessionId}`}
                      sessionId={activeSessionId}
                      workspace={activeWorkspace}
                      isPrimary
                      isAcp={isActiveAcp}
                      onStartBtw={startBtw}
                      onLoadOlder={() => void conn.sync.loadOlderPage(activeSessionId)}
                      onReloadLatest={() => void conn.sync.reloadLatestPage(activeSessionId)}
                    />
                    <BtwDrawer
                      key={`btw-${activeSessionId}`}
                      sessionId={activeSessionId}
                      workspace={activeWorkspace}
                      btw={activeLive.btw}
                      onAsk={(q) => void startBtw(q)}
                      onCancel={() => void cancelBtwFor(activeSessionId, false)}
                      onClear={() => void cancelBtwFor(activeSessionId, true)}
                    />
                    <Composer
                      key={`composer-${activeSessionId}`}
                      sessionId={activeSessionId}
                      workspace={activeWorkspace}
                      isPrimary
                      isAcp={isActiveAcp}
                      currentMode={activeMode}
                      live={activeLive}
                      activeShow={activeShow as Record<string, unknown> | null}
                      activeUsage={activeUsage as Record<string, unknown> | null}
                      onStartBtw={startBtw}
                      onJumpToSeq={(sid, seq) => void conn.sync.jumpToSeq(sid, seq)}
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
                  </>
                }
                secondary={(() => {
                  if (!splitSecondary) return null;
                  if (splitSecondary.kind === "terminal") {
                    return (
                      <Suspense fallback={<PanelFallback />}>
                        <TerminalPanel
                          key={`split-terminal-${activeWorkspace}`}
                          workspace={activeWorkspace}
                          sessionId={activeSessionId}
                          autoSpawnIfEmpty
                        />
                      </Suspense>
                    );
                  }
                  if (splitSecondary.kind === "files") {
                    return (
                      <Suspense fallback={<PanelFallback />}>
                        <FileWorkbenchPanel
                          key={`split-fs-${activeWorkspace}`}
                          sessionId={activeSessionId}
                          workspace={activeWorkspace}
                        />
                      </Suspense>
                    );
                  }
                  if (splitSecondary.kind === "port") {
                    return (
                      <SplitSecondaryPortPane
                        url={splitSecondary.url}
                        title={splitSecondary.title}
                        onChangeTarget={(nextUrl, nextTitle) =>
                          setSplitSecondary({
                            ...splitSecondary,
                            kind: "port",
                            url: nextUrl,
                            title: nextTitle,
                          })
                        }
                      />
                    );
                  }
                  const secSid = resolvedSecondarySessionId;
                  if (!secSid) {
                    return (
                      <div
                        className="flex flex-1 items-center justify-center p-6 text-xs"
                        style={{ color: "var(--text-muted)" }}
                      >
                        暂无可分屏的会话。
                      </div>
                    );
                  }
                  return (
                    <SplitSecondarySessionPane
                      sessionId={secSid}
                      fallbackWorkspace={activeWorkspace}
                      summary={sessionsById.get(secSid)}
                      onLoadOlder={(sid) => void conn.sync.loadOlderPage(sid)}
                      onReloadLatest={(sid) => void conn.sync.reloadLatestPage(sid)}
                      onStartBtw={startBtwFor}
                      onCancelBtw={(sid, clear) => void cancelBtwFor(sid, clear)}
                      onJumpToSeq={(sid, seq) => void conn.sync.jumpToSeq(sid, seq)}
                    />
                  );
                })()}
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
                        key={`dock-terminal-${activeWorkspace}`}
                        selectionRef={terminalSelection}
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
                className="phone-status flex min-h-7 shrink-0 items-center justify-between gap-3 border-t px-3 py-1 pb-[max(0.25rem,env(safe-area-inset-bottom))] text-[11px] sm:py-0 sm:pb-[env(safe-area-inset-bottom)]"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                <div className="flex min-w-0 items-center gap-2.5 overflow-hidden">
                  {desktopBridge && (
                    <Suspense fallback={null}>
                      <DesktopHostCapsule
                        desktopBridge={desktopBridge}
                        onOpenDiagnostics={() => setDiagnosticsOpen(true)}
                        onOpenSettings={() => setDesktopSettingsOpen(true)}
                      />
                    </Suspense>
                  )}
                  {remoteHost && (
                    <span
                      className="mono inline-flex max-w-[104px] shrink-0 items-center truncate rounded border px-1.5 py-0 text-[10px] leading-4 sm:max-w-[150px]"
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
                      权限 {activePermPreset === "low" ? "低权限模式" : activePermPreset}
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
                        key={`dock-terminal-${activeWorkspace}`}
                        selectionRef={terminalSelection}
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
          ))}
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
                className="flex items-center justify-between gap-1 border-b px-2 py-1.5 text-xs"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <div className="flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto">
                  {drawerTabs.map((tab) => {
                    const active = rightDrawerTab === tab.id;
                    return (
                      <button
                        key={tab.id}
                        ref={active ? activeDrawerTabRef : undefined}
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
                        {tab.badgeNode ??
                          (tab.badge ? (
                            <span
                              className="tabular rounded-full px-1.5 text-[10px]"
                              style={{ background: "var(--warn)", color: "var(--text-inverse)" }}
                            >
                              {tab.badge}
                            </span>
                          ) : null)}
                      </button>
                    );
                  })}
                </div>
                <div className="flex shrink-0 items-center gap-0.5">
                  <button
                    ref={drawerJumperBtnRef}
                    type="button"
                    onClick={() => setDrawerJumperOpen((v) => !v)}
                    className="inline-flex min-h-9 min-w-9 shrink-0 items-center justify-center rounded p-1.5 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-1"
                    style={{
                      background: drawerJumperOpen ? "var(--accent-soft)" : "transparent",
                      color: drawerJumperOpen ? "var(--accent)" : "var(--text-secondary)",
                    }}
                    title={`全部工作台面板 (${drawerTabs.length} 项直达)`}
                    aria-label="展开所有工作台标签"
                    aria-expanded={drawerJumperOpen}
                  >
                    <ChevronDown size={14} />
                  </button>
                  {drawerJumperOpen &&
                    drawerJumperPortalStyle &&
                    typeof document !== "undefined" &&
                    createPortal(
                      <div
                        ref={drawerJumperPanelRef}
                        className="praxis-animate-in z-50 rounded-xl border p-1.5 text-xs"
                        style={{
                          ...drawerJumperPortalStyle,
                          background: "var(--bg-surface)",
                          borderColor: "var(--border-strong)",
                          boxShadow: "var(--shadow-popover)",
                        }}
                      >
                        <div
                          className="mb-1 px-1.5 py-0.5 text-[10px] font-medium"
                          style={{ color: "var(--text-muted)" }}
                        >
                          工作台面板直达
                        </div>
                        <div className="grid grid-cols-2 gap-1">
                          {drawerTabs.map((tab) => {
                            const active = rightDrawerTab === tab.id;
                            return (
                              <button
                                key={tab.id}
                                type="button"
                                onClick={() => {
                                  setRightDrawerTab(tab.id);
                                  setDrawerJumperOpen(false);
                                }}
                                className="flex items-center justify-between gap-1.5 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                                style={{
                                  background: active ? "var(--accent-soft)" : "transparent",
                                  color: active ? "var(--accent)" : "var(--text-primary)",
                                }}
                              >
                                <span className="flex min-w-0 items-center gap-1.5 font-medium">
                                  <span className="shrink-0">{tab.icon}</span>
                                  <span className="truncate">{tab.label}</span>
                                </span>
                                {tab.badgeNode ??
                                  (tab.badge ? (
                                    <span
                                      className="tabular shrink-0 rounded-full px-1.5 text-[10px]"
                                      style={{ background: "var(--warn)", color: "var(--text-inverse)" }}
                                    >
                                      {tab.badge}
                                    </span>
                                  ) : null)}
                              </button>
                            );
                          })}
                        </div>
                      </div>,
                      document.body,
                    )}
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
              </div>

              <div
                ref={rightDrawerBodyRef}
                onScroll={(e) => {
                  if (restoringRightDrawerScrollRef.current) return;
                  rightDrawerScrollByTabRef.current[rightDrawerTab] = e.currentTarget.scrollTop;
                }}
                className="praxis-right-drawer-body overscroll-contain min-h-0 flex-1 overflow-y-auto"
              >
                <Suspense fallback={<PanelFallback />}>
                  {rightDrawerTab === "decisions" ? (
                    <DecisionPanel />
                  ) : rightDrawerTab === "memory" ? (
                    <MemoryPanel
                      key={`mem-${memoryWorkspace}`}
                      workspace={memoryWorkspace}
                      sessionId={memorySessionId}
                      digestTriggerSeq={digestTriggerSeq}
                      onDigestTriggered={() => setDigestTriggerSeq(0)}
                      onOpenFile={(path) => {
                        if (memoryWorkspace) {
                          conn.store.getState().openWorkspaceFile({
                            workspace: memoryWorkspace,
                            path,
                            mode: "preview",
                          });
                        }
                      }}
                    />
                  ) : rightDrawerTab === "ports" ? (
                    <PortsPanel sessionId={activeSessionId} workspace={activeWorkspace} />
                  ) : rightDrawerTab === "browser" && desktopBridge?.supportsNativeBrowser ? (
                    <NativeBrowserPanel
                      sessionId={activeSessionId}
                      desktopBridge={desktopBridge}
                      initialUrl={nativeBrowserReq?.url}
                      initialUrlNonce={nativeBrowserReq?.nonce}
                      onInitialUrlHandled={handleInitialUrlHandled}
                      suspended={nativeBrowserSuspended}
                    />
                  ) : rightDrawerTab === "scripts" ? (
                    <WorkspaceScriptsPanel
                      workspace={activeWorkspace}
                      sessionId={activeSessionId}
                      onOpenTerminalTab={(terminalId) => {
                        selectTerminalTab(terminalId);
                        if (window.innerWidth < 1024) {
                          setRightDrawerOpen(false);
                        }
                      }}
                      onSpawnWithProfile={(profile) => handleSpawnWithProfile(profile)}
                    />
                  ) : rightDrawerTab === "files" && drawerFilesWorkspace ? (
                    <FileWorkbenchPanel
                      key={`drawer-${drawerFilesWorkspace}`}
                      sessionId={activeSessionId ?? ""}
                      workspace={drawerFilesWorkspace}
                      onToggleFullScreen={() => toggleStudioFullscreen("files")}
                    />
                  ) : rightDrawerTab === "diff" && (diffOverrideTarget || activeSessionId) ? (
                    <DiffPanel
                      workspace={diffOverrideTarget?.workspace ?? activeWorkspace}
                      sessionId={diffOverrideTarget?.sessionId ?? activeSessionId}
                      onToggleFullScreen={() => toggleStudioFullscreen("git")}
                    />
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
                  ) : rightDrawerTab === "jobs" ? (
                    <JobsArtifactsPanel key={activeSessionId} sessionId={activeSessionId} />
                  ) : rightDrawerTab === "trace" ? (
                    <TraceDrawerHost
                      sessionId={activeSessionId}
                      usage={activeUsage}
                      onJumpToSeq={(seq) => void conn.sync.jumpToSeq(activeSessionId, seq)}
                    />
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
            onJumpToSeq={(sid, seq) => void conn.sync.jumpToSeq(sid, seq)}
            onRunSlashCommand={runSlashFromPalette}
          />
        </Suspense>
      )}

      {promptAppsOpen && (
        <Suspense fallback={null}>
          <PromptAppsModal
            open={promptAppsOpen}
            onClose={() => setPromptAppsOpen(false)}
            availableSkills={availablePromptSkills}
            onRun={(promptText, opts) => void handleRunPromptApp(promptText, opts)}
            onInsert={(promptText) => {
              const st = conn.store.getState();
              if (!st.activeSessionId) {
                st.pushToast("warn", "请先选择一个会话");
                return;
              }
              st.appendToDraft(st.activeSessionId, promptText);
              st.setViewMode("chat");
            }}
          />
        </Suspense>
      )}

      {shortcutsOpen && (
        <Suspense fallback={null}>
          <ShortcutsModal open={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />
        </Suspense>
      )}

      {arenaOpen && (
        <Suspense fallback={null}>
          <ArenaCompareModal
            open={arenaOpen}
            workspace={activeProjectWorkspace}
            onClose={() => setArenaOpen(false)}
          />
        </Suspense>
      )}

      {pinnedAppsOpen && (
        <PinnedAppsModal open={pinnedAppsOpen} onClose={() => setPinnedAppsOpen(false)} />
      )}

      {automationsOpen && (
        <Suspense fallback={null}>
          <AutomationsModal
            open={automationsOpen}
            onClose={() => setAutomationsOpen(false)}
            activeSessionId={activeSessionId}
            sessions={sessionsData?.sessions ?? []}
            onJumpToSession={(sid) => {
              selectSession(sid);
              setViewMode("chat");
            }}
          />
        </Suspense>
      )}

      {desktopBridge && (
        <Suspense fallback={null}>
          <DesktopDiagnosticsModal
            open={diagnosticsOpen}
            desktopBridge={desktopBridge}
            onClose={() => setDiagnosticsOpen(false)}
          />
          <DesktopSettingsModal
            open={desktopSettingsOpen}
            desktopBridge={desktopBridge}
            onClose={() => setDesktopSettingsOpen(false)}
          />
        </Suspense>
      )}

      {(advisorState.open || advisorMounted) && (
        <Suspense fallback={null}>
          <AdvisorCommitteeModal
            open={advisorState.open}
            onClose={() => setAdvisorState((prev) => ({ ...prev, open: false }))}
            sessionId={activeSessionId}
            workspace={activeProjectWorkspace}
            initialMode={advisorState.mode}
            initialPrompt={advisorState.prompt}
            onInsertToDraft={(text) => {
              const st = conn.store.getState();
              if (!st.activeSessionId) {
                st.pushToast("warn", "请先选择一个会话");
                return;
              }
              st.appendToDraft(st.activeSessionId, text);
              st.setViewMode("chat");
            }}
            onOpenSessionTab={(sid) => {
              selectSession(sid);
              setViewMode("chat");
            }}
          />
        </Suspense>
      )}

      {handoffState.open && (handoffState.sessionId || activeSessionId) && (
        <Suspense fallback={null}>
          <HandoffLaunchModal
            open={handoffState.open}
            onClose={() => setHandoffState((prev) => ({ ...prev, open: false }))}
            sessionId={handoffState.sessionId || activeSessionId!}
            workspace={
              (handoffState.sessionId
                ? sessionsById.get(handoffState.sessionId)?.project
                : undefined) ||
              activeSummary?.project ||
              handoffState.workspace ||
              activeProjectWorkspace
            }
            onLaunched={(newSid) => {
              selectSession(newSid);
              setViewMode("chat");
            }}
          />
        </Suspense>
      )}

      {distillState.open && (
        <Suspense fallback={null}>
          <DistillWizardModal
            open={distillState.open}
            onClose={() => setDistillState({ open: false })}
            sessionId={activeSessionId}
            workspace={activeWorkspace}
            defaultGoal={
              distillState.goal ??
              (typeof (activeShow.goal as { text?: unknown } | undefined)?.text === "string"
                ? String((activeShow.goal as { text?: unknown }).text)
                : undefined)
            }
          />
        </Suspense>
      )}

      {sendImState.open && (
        <Suspense fallback={null}>
          <SendToImModal
            open={sendImState.open}
            onClose={() => setSendImState((prev) => ({ ...prev, open: false }))}
            defaultTitle={sendImState.title}
            defaultText={sendImState.text}
            workspace={activeWorkspace}
            sessionId={activeSessionId}
          />
        </Suspense>
      )}

      {portPreview &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            role="dialog"
            aria-modal="true"
            aria-label={portPreview.label || "端口预览"}
            className="fixed inset-0 z-[105] flex items-center justify-center bg-black/75 p-3 backdrop-blur-xs sm:p-5"
            onClick={() => setPortPreview(null)}
          >
            <div
              className="flex h-[90dvh] w-full max-w-6xl flex-col overflow-hidden rounded-xl border shadow-2xl"
              style={{
                background: "var(--bg-surface)",
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
              }}
              onClick={(e) => e.stopPropagation()}
            >
              <div
                className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-3 py-2 text-xs"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <div className="flex min-w-0 items-center gap-2">
                  <Globe size={14} style={{ color: "var(--accent)" }} />
                  <span className="truncate font-semibold">
                    {portPreview.label || "端口预览"}
                  </span>
                  <span
                    className="mono hidden truncate rounded px-1.5 py-0.5 text-[10px] sm:inline"
                    style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                  >
                    {portPreview.url}
                  </span>
                </div>
                <div className="flex flex-wrap items-center gap-1">
                  <ResponsiveViewportBar
                    value={portPreviewViewport}
                    onChange={setPortPreviewViewport}
                  />
                  <button
                    type="button"
                    onClick={() => {
                      conn.store.getState().pinApp({
                        title: portPreview.label || portPreview.url,
                        kind: "port",
                        url: portPreview.url,
                      });
                      conn.store.getState().pushToast("ok", "已固定到微应用");
                    }}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                    title="固定为微应用"
                  >
                    <Pin size={12} />
                    <span>固定为微应用</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setPortPreviewNonce((n) => n + 1)}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                    title="重新加载"
                  >
                    <RefreshCw size={12} />
                    <span>刷新</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => window.open(portPreview.url, "_blank", "noopener,noreferrer")}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    <ExternalLink size={12} />
                    <span>新窗口打开</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setPortPreview(null)}
                    className="rounded border p-1 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                    title="关闭 (Esc)"
                    aria-label="关闭端口预览"
                  >
                    <X size={14} />
                  </button>
                </div>
              </div>
              <div
                className={`min-h-0 flex-1 overflow-auto ${portPreviewViewport !== "desktop" ? "p-3" : ""}`}
                style={{
                  background: portPreviewViewport === "desktop" ? "#ffffff" : "var(--bg-shell)",
                }}
              >
                <div
                  className="h-full overflow-hidden rounded bg-white transition-[width]"
                  style={{
                    ...viewportContainerStyle(portPreviewViewport),
                    boxShadow:
                      portPreviewViewport !== "desktop"
                        ? "0 8px 28px rgba(0,0,0,0.28)"
                        : undefined,
                  }}
                >
                  <iframe
                    key={`${portPreview.url}-${portPreviewNonce}`}
                    src={portPreview.url}
                    title={portPreview.label || "Port Preview"}
                    className="h-full w-full border-0"
                  />
                </div>
              </div>
            </div>
          </div>,
          document.body,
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
