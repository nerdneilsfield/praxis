import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Activity,
  Blocks,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronsLeftRight,
  Bot,
  Command,
  Clock,
  Columns2,
  FileCode2,
  FileDiff,
  HelpCircle,
  LayoutGrid,
  ListTree,
  LogOut,
  MessageSquare,
  MessageSquareText,
  Moon,
  Settings,
  Sparkles,
  Sun,
  Terminal,
} from "lucide-react";
import type { ConnectionState } from "../rpc/client";
import {
  DETAIL_PRESET_META,
  JAPANESE_PALETTES,
  useAppStore,
  useSuspendNativeBrowser,
  type DensityMode,
  type FontScale,
  type ViewMode,
} from "../stores/app";

export const STAGE_VIEWS: ReadonlyArray<{
  id: ViewMode;
  label: string;
  shortcut: string;
}> = [
  { id: "chat", label: "对话", shortcut: "Alt+1" },
  { id: "forum", label: "论坛", shortcut: "Alt+2" },
  { id: "files", label: "文件", shortcut: "Alt+3" },
  { id: "git", label: "Git", shortcut: "Alt+4" },
  { id: "terminal", label: "终端", shortcut: "Alt+5" },
  { id: "board", label: "看板", shortcut: "Alt+6" },
];

export function renderStageIcon(id: ViewMode, size = 13): React.ReactNode {
  switch (id) {
    case "chat":
      return <MessageSquare size={size} />;
    case "forum":
      return <MessageSquareText size={size} />;
    case "files":
      return <FileCode2 size={size} />;
    case "git":
      return <FileDiff size={size} />;
    case "terminal":
      return <Terminal size={size} />;
    case "board":
      return <LayoutGrid size={size} />;
  }
}

export function usePopoverAnchor(
  open: boolean,
  triggerRef: React.RefObject<HTMLElement | null>,
  panelRef: React.RefObject<HTMLElement | null>,
  preferredWidth: number,
  onClose: () => void,
  align: "right" | "left" | "above" = "right",
): React.CSSProperties | null {
  const [pos, setPos] = useState<React.CSSProperties | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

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
      const width = Math.min(preferredWidth, vw - 16);
      const rawLeft = align === "right" ? rect.right - width : rect.left;
      const left = Math.max(8, Math.min(rawLeft, vw - width - 8));
      const top = Math.min(rect.bottom + 6, Math.max(8, vh - 120));
      const above = align === "above";
      setPos({
        position: "fixed",
        ...(above ? { bottom: vh - rect.top + 6 } : { top }),
        left: `${left}px`,
        width: `${width}px`,
        maxHeight: above ? rect.top - 14 : vh - top - 8,
        overflowY: "auto",
        overscrollBehavior: "contain",
      });
    };
    update();
    window.addEventListener("resize", update);
    window.addEventListener("scroll", update, true);
    return () => {
      window.removeEventListener("resize", update);
      window.removeEventListener("scroll", update, true);
    };
  }, [open, preferredWidth, triggerRef, align]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (triggerRef.current?.contains(target) || panelRef.current?.contains(target)) {
        return;
      }
      onCloseRef.current();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onCloseRef.current();
      }
    };
    document.addEventListener("pointerdown", onDown);
    window.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [open, triggerRef, panelRef]);

  return pos;
}

export interface HeaderToolsMenuProps {
  onCommand: () => void;
  pinnedAppsCount: number;
  onOpenPrompts: () => void;
  onOpenArena: () => void;
  onOpenPinnedApps: () => void;
  onOpenAutomations: () => void;
}

export const HeaderToolsMenu: React.FC<HeaderToolsMenuProps> = ({
  onCommand,
  pinnedAppsCount,
  onOpenPrompts,
  onOpenArena,
  onOpenPinnedApps,
  onOpenAutomations,
}) => {
  const [open, setOpen] = useState(false);
  useSuspendNativeBrowser(open);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);

  const portalStyle = usePopoverAnchor(open, triggerRef, panelRef, 248, () => setOpen(false));

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="relative inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-xs hover:bg-[var(--bg-hover)]"
        style={{
          background: open ? "var(--accent-soft)" : "transparent",
          color: open ? "var(--accent)" : "var(--text-secondary)",
        }}
        title="工作流工具：Prompt Apps / Arena / 微应用 / 定时与自动化"
        aria-label="工具菜单"
        aria-expanded={open}
      >
        <Blocks size={16} />
      </button>

      {open &&
        portalStyle &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={panelRef}
            className="praxis-animate-in z-50 rounded-xl border p-1.5 text-xs"
            style={{
              ...portalStyle,
              background: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
            <button type="button" onClick={() => { setOpen(false); onCommand(); }}
              className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 hover:bg-[var(--bg-hover)]">
              <Command size={13} />命令面板<span className="ml-auto text-[var(--text-muted)]">⌘ / Ctrl K</span>
            </button>
            <button
              type="button"
              onClick={() => {
                setOpen(false);
                onOpenPrompts();
              }}
              className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-primary)" }}
            >
              <span className="flex items-center gap-2 font-medium">
                <Blocks size={13} style={{ color: "var(--accent)" }} />
                <span>Prompt Apps 模板</span>
              </span>
              <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                /prompts
              </span>
            </button>
            <button
              type="button"
              onClick={() => {
                setOpen(false);
                onOpenArena();
              }}
              className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-primary)" }}
            >
              <span className="flex items-center gap-2 font-medium">
                <Columns2 size={13} style={{ color: "var(--signal)" }} />
                <span>Arena 双模型对比</span>
              </span>
            </button>
            <button
              type="button"
              onClick={() => {
                setOpen(false);
                onOpenPinnedApps();
              }}
              className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-primary)" }}
            >
              <span className="flex items-center gap-2 font-medium">
                <Sparkles size={13} style={{ color: "var(--accent)" }} />
                <span>微应用中心</span>
              </span>
              {pinnedAppsCount > 0 && (
                <span
                  className="mono tabular rounded-full px-1.5 text-[10px] font-semibold leading-4"
                  style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                >
                  {pinnedAppsCount}
                </span>
              )}
            </button>
            <button
              type="button"
              onClick={() => {
                setOpen(false);
                onOpenAutomations();
              }}
              className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-primary)" }}
            >
              <span className="flex items-center gap-2 font-medium">
                <Clock size={13} style={{ color: "var(--signal)" }} />
                <span>定时与自动化 (Automations)</span>
              </span>
            </button>
          </div>,
          document.body,
        )}
    </>
  );
};

export interface DesktopStageNavProps {
  viewMode: ViewMode;
  hasActiveTerminalTab: boolean;
  forumUnreadCount: number;
  gitDirtyCount: number;
  onSelectView: (view: ViewMode) => void;
}

export const DesktopStageNav: React.FC<DesktopStageNavProps> = ({
  viewMode,
  hasActiveTerminalTab,
  forumUnreadCount,
  gitDirtyCount,
  onSelectView,
}) => {
  const stageNavExpanded = useAppStore((s) => s.stageNavExpanded);
  const setStageNavExpanded = useAppStore((s) => s.setStageNavExpanded);

  const getBadge = (id: ViewMode) =>
    id === "forum" ? forumUnreadCount : id === "git" ? gitDirtyCount : 0;

  const getTooltip = (id: ViewMode, label: string, shortcut: string, badge: number) => {
    if (id === "forum" && badge > 0) return `${label} (${badge} 条未读) · ${shortcut}`;
    if (id === "git" && badge > 0) return `${label} (${badge} 项变更) · ${shortcut}`;
    return `${label} · ${shortcut}`;
  };

  return (
    <nav aria-label="主工作台视图切换" className="stage-rail hidden shrink-0 flex-col items-center lg:flex" data-expanded={stageNavExpanded}>
      {STAGE_VIEWS.map(item => {
        const active = item.id === (hasActiveTerminalTab ? "terminal" : viewMode);
        const badge = getBadge(item.id);
        return (
          <button key={item.id} type="button" onClick={() => onSelectView(item.id)}
            title={getTooltip(item.id, item.label, item.shortcut, badge)} aria-label={item.label}
            aria-current={active ? "page" : undefined}>
            {renderStageIcon(item.id, 17)}
            {stageNavExpanded && item.label}
            {badge > 0 && <span className="tabular">{badge > 99 ? "99+" : badge}</span>}
          </button>
        );
      })}
      <a href="#/bots" aria-label="Bots" title="Bots" className="mt-2"><Bot size={18}/>{stageNavExpanded && "Bots"}</a>
      <button type="button" className="mt-auto" onClick={() => setStageNavExpanded(!stageNavExpanded)}
        title={stageNavExpanded ? "收起视图名称" : "显示视图名称"} aria-expanded={stageNavExpanded}>
        {stageNavExpanded ? <ChevronLeft size={15}/> : <ChevronsLeftRight size={15}/>}
      </button>
    </nav>
  );
};

export interface HeaderOverflowMenuProps {
  connectionState: ConnectionState;
  connColor: string;
  activeSessionId: string | null;
  onOpenOutline: () => void;
  onOpenAuth: () => void;
  onOpenStatus: () => void;
  onOpenHelp: () => void;
  onLogout?: () => Promise<void> | void;
}

const DETAIL_TIERS = [
  { id: "compact", label: "精简" },
  { id: "folded", label: "标准" },
  { id: "full", label: "完整" },
] as const;

function connectionLabel(state: ConnectionState): string {
  switch (state) {
    case "connected":
      return "已连接";
    case "reconnecting":
      return "重连中";
    case "connecting":
      return "连接中";
    default:
      return "已断开";
  }
}

export const HeaderOverflowMenu: React.FC<HeaderOverflowMenuProps> = ({
  connectionState,
  connColor,
  activeSessionId,
  onOpenOutline,
  onOpenAuth,
  onOpenStatus,
  onOpenHelp,
  onLogout,
}) => {
  const detailConfig = useAppStore((s) => s.detailConfig);
  const setDetailPreset = useAppStore((s) => s.setDetailPreset);
  const palette = useAppStore((s) => s.palette);
  const theme = useAppStore((s) => s.theme);
  const density = useAppStore((s) => s.density);
  const fontScale = useAppStore((s) => s.fontScale);
  const chatWide = useAppStore((s) => s.chatWide);
  const setPalette = useAppStore((s) => s.setPalette);
  const toggleTheme = useAppStore((s) => s.toggleTheme);
  const setDensity = useAppStore((s) => s.setDensity);
  const setFontScale = useAppStore((s) => s.setFontScale);
  const setChatWide = useAppStore((s) => s.setChatWide);

  const [open, setOpen] = useState(false);
  useSuspendNativeBrowser(open);
  const [confirmLogout, setConfirmLogout] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) setConfirmLogout(false);
  }, [open]);

  const portalStyle = usePopoverAnchor(open, triggerRef, panelRef, 312, () => setOpen(false));

  const connText = connectionLabel(connectionState);
  const presetHint =
    detailConfig.preset === "custom"
      ? "当前: 自定义"
      : detailConfig.preset === "text-only" || detailConfig.preset === "light"
        ? `当前: ${DETAIL_PRESET_META[detailConfig.preset].label}`
        : null;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="relative inline-flex h-7 w-7 shrink-0 items-center justify-center rounded hover:bg-[var(--bg-hover)]"
        style={{
          color: open ? "var(--signal)" : "var(--text-secondary)",
        }}
        title="工具、显示与设置"
        aria-label="工具与设置"
        aria-expanded={open}
      >
        <Settings size={15} />
      </button>

      {open &&
        portalStyle &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={panelRef}
            className="praxis-animate-in z-50 max-h-[calc(100dvh-64px)] overflow-y-auto overscroll-contain rounded-xl border p-3 text-xs"
            style={{
              ...portalStyle,
              background: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
            {/* 1. 显示粒度 */}
            <div>
              <div className="mb-1.5 flex items-center justify-between">
                <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
                  显示粒度
                </span>
                <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                  {presetHint ? `${presetHint} · Ctrl+O` : "Ctrl+O"}
                </span>
              </div>
              <div
                className="grid grid-cols-3 gap-0.5 rounded-lg border p-0.5"
                style={{
                  background: "var(--bg-shell)",
                  borderColor: "var(--border-default)",
                }}
              >
                {DETAIL_TIERS.map((tier) => {
                  const active = detailConfig.preset === tier.id;
                  return (
                    <button
                      key={tier.id}
                      type="button"
                      onClick={() => setDetailPreset(tier.id)}
                      className="rounded-md py-1 text-[11px] font-medium transition-colors"
                      style={{
                        background: active ? "var(--bg-surface)" : "transparent",
                        color: active ? "var(--accent)" : "var(--text-secondary)",
                        boxShadow: active ? "0 1px 2px rgba(0,0,0,0.08)" : "none",
                      }}
                    >
                      {tier.label}
                    </button>
                  );
                })}
              </div>
            </div>

            {/* 2. 界面主题 */}
            <div
              className="mt-3 border-t pt-2.5"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <div className="mb-1.5 flex items-center justify-between">
                <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
                  界面主题
                </span>
                <button
                  type="button"
                  onClick={toggleTheme}
                  className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: "var(--border-default)",
                    color: "var(--text-secondary)",
                  }}
                  title="快速切换明暗"
                >
                  {theme === "dark" ? <Sun size={11} /> : <Moon size={11} />}
                  <span>{theme === "dark" ? "切至浅色" : "切至深色"}</span>
                </button>
              </div>
              <div className="grid grid-cols-3 gap-1.5">
                {JAPANESE_PALETTES.map((p) => {
                  const active = p.id === palette;
                  const shortName = p.name.split(" · ")[0];
                  return (
                    <button
                      key={p.id}
                      type="button"
                      onClick={() => setPalette(p.id)}
                      title={`${p.name} — ${p.desc}`}
                      className="flex flex-col items-start rounded-md border p-1.5 text-left hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: active ? "var(--signal)" : "var(--border-subtle)",
                        background: active ? "var(--signal-soft)" : "var(--bg-canvas)",
                      }}
                    >
                      <div className="flex w-full items-center justify-between gap-1">
                        <span
                          className="truncate text-[11px] font-medium"
                          style={{ color: "var(--text-primary)" }}
                        >
                          {shortName}
                        </span>
                        {active && <Check size={11} style={{ color: "var(--signal)" }} />}
                      </div>
                      <div className="mt-1 flex w-full items-center gap-0.5">
                        {p.swatches.map((hex, i) => (
                          <span
                            key={i}
                            className="inline-block h-2 flex-1 rounded-sm border"
                            style={{ background: hex, borderColor: "var(--border-default)" }}
                          />
                        ))}
                      </div>
                    </button>
                  );
                })}
              </div>

              <div className="mt-2 grid grid-cols-2 gap-2">
                <div>
                  <div className="mb-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
                    排版密度
                  </div>
                  <div className="grid grid-cols-3 gap-1">
                    {(
                      [
                        ["compact", "紧凑"],
                        ["comfortable", "标准"],
                        ["spacious", "舒展"],
                      ] as Array<[DensityMode, string]>
                    ).map(([id, label]) => (
                      <button
                        key={id}
                        type="button"
                        onClick={() => setDensity(id)}
                        className="rounded border py-0.5 text-[10px]"
                        style={{
                          borderColor: density === id ? "var(--accent)" : "var(--border-subtle)",
                          background: density === id ? "var(--accent-soft)" : "transparent",
                          color: density === id ? "var(--accent)" : "var(--text-secondary)",
                        }}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>
                <div>
                  <div className="mb-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
                    阅读字号
                  </div>
                  <div className="grid grid-cols-3 gap-1">
                    {(
                      [
                        ["sm", "小"],
                        ["md", "中"],
                        ["lg", "大"],
                      ] as Array<[FontScale, string]>
                    ).map(([id, label]) => (
                      <button
                        key={id}
                        type="button"
                        onClick={() => setFontScale(id)}
                        className="rounded border py-0.5 text-[10px]"
                        style={{
                          borderColor: fontScale === id ? "var(--accent)" : "var(--border-subtle)",
                          background: fontScale === id ? "var(--accent-soft)" : "transparent",
                          color: fontScale === id ? "var(--accent)" : "var(--text-secondary)",
                        }}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>
              </div>

              <div className="mt-2">
                <div className="mb-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
                  对话栏宽度
                </div>
                <div className="grid grid-cols-2 gap-1">
                  {(
                    [
                      [false, "标准宽度"],
                      [true, "宽体模式"],
                    ] as Array<[boolean, string]>
                  ).map(([wideVal, label]) => (
                    <button
                      key={String(wideVal)}
                      type="button"
                      onClick={() => setChatWide(wideVal)}
                      className="rounded border py-0.5 text-[10px]"
                      style={{
                        borderColor: chatWide === wideVal ? "var(--accent)" : "var(--border-subtle)",
                        background: chatWide === wideVal ? "var(--accent-soft)" : "transparent",
                        color: chatWide === wideVal ? "var(--accent)" : "var(--text-secondary)",
                      }}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              </div>
            </div>

            {/* 3. 快捷入口列表 */}
            <div
              className="mt-3 space-y-0.5 border-t pt-2"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              {activeSessionId && (
                <button
                  type="button"
                  onClick={() => {
                    setOpen(false);
                    onOpenOutline();
                  }}
                  className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                  style={{ color: "var(--text-primary)" }}
                >
                  <span className="flex items-center gap-2">
                    <ListTree size={13} style={{ color: "var(--text-secondary)" }} />
                    <span>回复大纲</span>
                  </span>
                  <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                    /outline
                  </span>
                </button>
              )}
              <button
                type="button"
                onClick={() => {
                  setOpen(false);
                  onOpenAuth();
                }}
                className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-primary)" }}
              >
                <span className="flex items-center gap-2">
                  <Settings size={13} style={{ color: "var(--text-secondary)" }} />
                  <span>Provider 与账户设置</span>
                </span>
                <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                  /auth
                </span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setOpen(false);
                  onOpenStatus();
                }}
                className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-primary)" }}
              >
                <span className="flex items-center gap-2">
                  <Activity size={13} style={{ color: connColor }} />
                  <span>系统状态与日志</span>
                </span>
                <span className="inline-flex items-center gap-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
                  <span
                    className="inline-block h-1.5 w-1.5 rounded-full"
                    style={{ background: connColor }}
                  />
                  <span>{connText}</span>
                </span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setOpen(false);
                  onOpenHelp();
                }}
                className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-primary)" }}
              >
                <span className="flex items-center gap-2">
                  <HelpCircle size={13} style={{ color: "var(--text-secondary)" }} />
                  <span>快捷键与帮助</span>
                </span>
                <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                  ?
                </span>
              </button>
              {onLogout && (
                <button
                  type="button"
                  onClick={() => {
                    if (!confirmLogout) {
                      setConfirmLogout(true);
                      return;
                    }
                    setOpen(false);
                    void onLogout();
                  }}
                  className="mt-1 flex w-full items-center justify-between rounded-lg border-t px-2 py-1.5 pt-2 text-left hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: "var(--border-subtle)",
                    color: confirmLogout ? "var(--danger)" : "var(--text-secondary)",
                    background: confirmLogout ? "var(--danger-soft)" : "transparent",
                  }}
                >
                  <span className="flex items-center gap-2">
                    <LogOut size={13} />
                    <span>{confirmLogout ? "确认退出登录？" : "退出登录"}</span>
                  </span>
                </button>
              )}
            </div>
          </div>,
          document.body,
        )}
    </>
  );
};
