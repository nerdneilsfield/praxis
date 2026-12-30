import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Activity,
  Bot,
  Command,
  QrCode,
  ChevronRight,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronsLeftRight,
  BriefcaseBusiness,
  Clock,
  Columns2,
  Fingerprint,
  FileCode2,
  FileDiff,
  HelpCircle,
  LayoutGrid,
  Palette,
  LogOut,
  MessageSquare,
  MessageSquareText,
  Moon,
  Settings,
  SlidersHorizontal,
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
  FONT_SCALES,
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
      const above = align === "above" || (rect.bottom > vh - 240 && rect.top > vh / 2);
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

export interface DesktopStageNavProps {
  viewMode: ViewMode;
  hasActiveTerminalTab: boolean;
  botUnreadCount: number;
  forumUnreadCount: number;
  gitDirtyCount: number;
  onSelectView: (view: ViewMode) => void;
}

export const DesktopStageNav: React.FC<DesktopStageNavProps> = ({
  viewMode,
  hasActiveTerminalTab,
  botUnreadCount,
  forumUnreadCount,
  gitDirtyCount,
  onSelectView,
}) => {
  const inBot = useAppStore((s) => Boolean(s.botRoute));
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
    <nav aria-label="主工作台视图切换" className="stage-rail hidden shrink-0 lg:flex" data-expanded={stageNavExpanded}>
      {STAGE_VIEWS.map(item => {
        const active = !inBot && item.id === (hasActiveTerminalTab ? "terminal" : viewMode);
        const badge = getBadge(item.id);
        return (
          <React.Fragment key={item.id}>
            <button type="button" onClick={() => onSelectView(item.id)}
              title={getTooltip(item.id, item.label, item.shortcut, badge)} aria-label={item.label}
              aria-current={active ? "page" : undefined}>
              {renderStageIcon(item.id, 17)}
              {stageNavExpanded && <span>{item.label}</span>}
              {badge > 0 && <span className="stage-count tabular">{badge > 99 ? "99+" : badge}</span>}
            </button>
            {item.id === "chat" && (
              <button type="button" aria-current={inBot ? "page" : undefined} onClick={() => { window.location.hash = "/bots"; }}
                title={botUnreadCount ? `Bots · ${botUnreadCount} 条未读` : "Bots"} aria-label="Bots">
                <Bot size={17} />
                {stageNavExpanded && <span>Bots</span>}
                {botUnreadCount > 0 && <span className="stage-count tabular">{botUnreadCount > 99 ? "99+" : botUnreadCount}</span>}
              </button>
            )}
          </React.Fragment>
        );
      })}
      <button type="button" className="mt-auto" onClick={() => setStageNavExpanded(!stageNavExpanded)}
        title={stageNavExpanded ? "收起视图名称" : "显示视图名称"} aria-expanded={stageNavExpanded}>
        {stageNavExpanded ? <ChevronLeft size={15}/> : <ChevronsLeftRight size={15}/>}
      </button>
    </nav>
  );
};

function AppearanceOptions() {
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

  return (
      <div
        className="space-y-2"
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
        {[false,true].map(high=><section key={String(high)}>
          <h4 className="mb-1.5 text-xs font-medium text-[var(--text-secondary)]">{high ? "高对比" : "经典"}</h4>
          <div className="grid grid-cols-3 gap-1.5">
          {JAPANESE_PALETTES.filter(p=>!!p.pair===high).map((p) => {
            const active = p.id === palette;
            const shortName = p.name.split(" · ")[0];
            return (
              <button
                key={p.id}
                type="button"
                aria-pressed={active}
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
        </section>)}
        <div className="rounded-lg border border-[var(--border-default)] bg-[var(--bg-canvas)] p-2 text-sm leading-relaxed">
          纸上有墨，窗外有光。<br/><code className="font-mono text-[var(--code-size)] text-[var(--accent)]">0O 1Il · 文件_02.ts</code>
        </div>
        <div className="mt-2 grid grid-cols-1 gap-2">
          <div>
            <div className="mb-1 text-[length:var(--meta-size)]" style={{ color: "var(--text-muted)" }}>
              阅读与列表密度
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
                  className="rounded border py-0.5 text-[length:var(--meta-size)]"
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
            <div className="mb-1 text-[length:var(--meta-size)]" style={{ color: "var(--text-muted)" }}>
              阅读字号
            </div>
            <div className="grid grid-cols-5 gap-1">
              {FONT_SCALES.map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  aria-pressed={fontScale === id}
                  onClick={() => setFontScale(id)}
                  className="rounded border py-0.5 text-[length:var(--meta-size)]"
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
          <div className="mb-1 text-[length:var(--meta-size)]" style={{ color: "var(--text-muted)" }}>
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
                className="rounded border py-0.5 text-[length:var(--meta-size)]"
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
  );
}

interface WorkbenchMenuProps {
  onCommand: () => void;
  onPair: () => void;
  onTerminal: () => void;
  onOpenPrompts: () => void;
  onOpenArena: () => void;
  onOpenPinnedApps: () => void;
  onOpenAutomations: () => void;
  pinnedAppsCount: number;
  connectionState: ConnectionState;
  connColor: string;
  onOpenConfig: () => void;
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

export const WorkbenchMenu: React.FC<WorkbenchMenuProps> = ({
  onCommand, onPair, onTerminal, onOpenPrompts, onOpenArena, onOpenPinnedApps, onOpenAutomations, pinnedAppsCount,
  connectionState,
  connColor,
  onOpenConfig,
  onOpenAuth,
  onOpenStatus,
  onOpenHelp,
  onLogout,
}) => {
  const setActiveModal = useAppStore(s => s.setActiveModal);
  const detailConfig = useAppStore((s) => s.detailConfig);
  const setDetailPreset = useAppStore((s) => s.setDetailPreset);
  const [open, setOpen] = useState(false);
  useSuspendNativeBrowser(open);
  const [confirmLogout, setConfirmLogout] = useState(false);
  const [appearance, setAppearance] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) { setConfirmLogout(false); setAppearance(false); }
  }, [open]);

  const portalStyle = usePopoverAnchor(open, triggerRef, panelRef, 320, () => setOpen(false), "left");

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
        title="工作台菜单"
        aria-label="工作台菜单"
        aria-expanded={open}
      >
        <Settings size={16} /><span>工作台菜单</span>
      </button>

      {open &&
        portalStyle &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={panelRef}
            role="dialog" aria-label="工作台菜单"
            className="workbench-popover praxis-animate-in z-50 max-h-[calc(100dvh-64px)] overflow-y-auto overscroll-contain rounded-xl border p-3 text-xs"
            style={{
              ...portalStyle,
              background: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
            {appearance ? <>
              <button type="button" className="menu-row" onClick={() => setAppearance(false)}><ChevronLeft size={15}/>返回工作台菜单</button>
              <AppearanceOptions />
              <div className="my-3 border-t border-[var(--border-subtle)]"/>

            <div>
              <div className="mb-1.5 flex items-center justify-between">
                <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
                  显示粒度
                </span>
                <span className="mono text-[length:var(--meta-size)]" style={{ color: "var(--text-muted)" }}>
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

            </> : <>
              <button className="menu-row" onClick={() => {setOpen(false);onCommand()}}><Command size={15} />命令面板<kbd>⌘ / Ctrl K</kbd></button>
              <button className="menu-row" onClick={() => setAppearance(true)}><Palette size={15} />配色与外观<ChevronRight size={15} className="ml-auto" /></button>
              <h3>工具箱</h3>
              <button className="menu-row" onClick={() => {setOpen(false); setActiveModal("toolbox");}}><BriefcaseBusiness size={15}/>全部工具与收藏<kbd>/toolbox</kbd></button>
              {[
                {icon: Terminal, label:"新建终端标签", run:onTerminal},
                {icon: MessageSquareText, label:"提示词库", run:onOpenPrompts},
                {icon: Columns2, label:"Arena 双模型对比", run:onOpenArena},
                {icon: Fingerprint, label:"模型指纹", run:() => setActiveModal("fingerprint")},
                {icon: Sparkles, label:"微应用中心", run:onOpenPinnedApps, count:pinnedAppsCount},
                {icon: Clock, label:"自动化任务", run:onOpenAutomations},
              ].map(({icon: Icon, label, run, count}) => <button type="button" className="menu-row" key={label}
                onClick={() => { setOpen(false);run() }}><Icon size={15}/>{label}{!!count && <span className="ml-auto">{count}</span>}</button>)}
              <h3>连接与系统</h3>
              <button className="menu-row" onClick={() => {setOpen(false);onPair()}}><QrCode size={15}/>配对设备</button>
              <button className="menu-row" onClick={() => { setOpen(false); onOpenConfig(); }}>
                <SlidersHorizontal size={15}/>模型与全局配置
                <span className="mono ml-auto text-[length:var(--meta-size)] text-[var(--text-muted)]">/config</span>
              </button>
              <div>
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
                <span className="mono text-[length:var(--meta-size)]" style={{ color: "var(--text-muted)" }}>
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
                <span className="inline-flex items-center gap-1 text-[length:var(--meta-size)]" style={{ color: "var(--text-muted)" }}>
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
                <span className="mono text-[length:var(--meta-size)]" style={{ color: "var(--text-muted)" }}>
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
            </>}
          </div>,
          document.body,
        )}
    </>
  );
};
