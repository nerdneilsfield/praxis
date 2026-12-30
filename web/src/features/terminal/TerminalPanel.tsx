import { PresetPicker, useToolShelf, type ShelfItem } from "../../components/ToolShelf";
import { copyText } from "../../utils/clipboard";
import { base64ToBytes } from "../../utils/base64";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Terminal as XTerm, type ITheme } from "@xterm/xterm";
import { SearchAddon } from "@xterm/addon-search";
import { FitAddon } from "@xterm/addon-fit";
import { WebLinksAddon } from "@xterm/addon-web-links";
import "@xterm/xterm/css/xterm.css";
import {
  ArrowDown,
  ArrowUp,
  Search,
  Eraser,
  Keyboard,
  Maximize2,
  Minimize2,
  Plus,
  Quote,
  RefreshCw,
  RotateCcw,
  Terminal as TerminalIcon,
  X,
} from "lucide-react";
import {
  EMPTY_TERMINAL_SIZE_CLAIM,
  blurTerminalSizeClaim,
  focusTerminalSizeClaim,
  isTerminalSizeClaimCurrent,
  planTerminalSizeClaim,
  terminalSizeNeedsClaim,
  type TerminalSize,
  type TerminalSizeClaimState,
} from "./terminalSizeClaim";
import TerminalKeybar, {
  applyTerminalModifiers,
  type ModifierState,
} from "./TerminalKeybar";
import { rpc } from "../../rpc/connection";
import { type ActiveSubscription } from "../../rpc/client";
import {
  useAppStore,
  type FontScale,
  type JapanesePaletteId,
  type ThemeMode,
} from "../../stores/app";

import type {
  TerminalInfo,
  TerminalOutputNotification,
} from "../../rpc/types.generated";

export interface TerminalLastCommand {
  command?: string;
  exitCode?: number;
  durationMs?: number;
}

type TerminalRpcMethodMap = {
  "terminal/create": {
    params: {
      workspace?: string;
      session_id?: string;
      cols?: number;
      rows?: number;
      title?: string;
    };
    result: TerminalInfo;
  };
  "terminal/list": {
    params: { workspace?: string };
    result: { terminals: TerminalInfo[] };
  };
  "terminal/write": {
    params: { terminal_id: string; data_base64: string };
    result: Record<string, never>;
  };
  "terminal/resize": {
    params: { terminal_id: string; cols: number; rows: number };
    result: Record<string, never>;
  };
  "terminal/close": {
    params: { terminal_id: string };
    result: Record<string, never>;
  };
};

type TerminalRpcClient = {
  call: <M extends keyof TerminalRpcMethodMap>(
    method: M,
    params: TerminalRpcMethodMap[M]["params"],
  ) => Promise<TerminalRpcMethodMap[M]["result"]>;
  subscribe: (
    method: string,
    params: { terminal_id: string },
    handler: (notif: TerminalOutputNotification) => void,
  ) => Promise<ActiveSubscription>;
};

const terminalRpc = rpc as unknown as TerminalRpcClient;

const utf8Encoder = new TextEncoder();
const MAX_CHUNK = 32 * 1024;
// A paste must finish in order even when its xterm view is remounted.
const pendingWrites = new Map<string, Promise<void>>();

function bytesToBase64(bytes: Uint8Array): string {
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

function shortShell(shell: string): string {
  const clean = shell.replace(/\/+$/, "");
  const parts = clean.split("/");
  return parts[parts.length - 1] || shell || "shell";
}

function shortDir(path: string): string {
  const parts = path.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] || path;
}

function extractOsc133Command(
  term: XTerm,
  startPos: { absY: number; col: number } | null,
): string | undefined {
  const buf = term.buffer.active;
  const endAbsY = buf.baseY + buf.cursorY;
  if (!startPos || startPos.absY > endAbsY) return undefined;
  const parts: string[] = [];
  for (let y = startPos.absY; y <= endAbsY; y += 1) {
    const line = buf.getLine(y);
    if (!line) continue;
    const text =
      y === startPos.absY
        ? line.translateToString(true, startPos.col)
        : line.translateToString(true);
    parts.push(text);
  }
  const cmd = parts.join(" ").replace(/\s+/g, " ").trim();
  return cmd || undefined;
}

export function formatTerminalCommandMeta(
  cmd: TerminalLastCommand | undefined,
): string | null {
  if (!cmd) return null;
  const metaParts: string[] = [];
  if (cmd.command) {
    const compact = cmd.command.replace(/\s+/g, " ").trim();
    if (compact) {
      metaParts.push(
        `cmd: ${compact.length > 100 ? `${compact.slice(0, 99)}…` : compact}`,
      );
    }
  }
  if (cmd.exitCode !== undefined) {
    metaParts.push(`exit ${cmd.exitCode}`);
  }
  if (cmd.durationMs !== undefined) {
    const dur =
      cmd.durationMs < 1000
        ? `${cmd.durationMs}ms`
        : `${(cmd.durationMs / 1000).toFixed(1)}s`;
    metaParts.push(dur);
  }
  if (metaParts.length === 0) return null;
  return `[终端 · ${metaParts.join(" · ")}]`;
}

function readCssVar(styles: CSSStyleDeclaration, name: string, fallback: string): string {
  const v = styles.getPropertyValue(name).trim();
  return v || fallback;
}

function fontSizeForScale(scale: FontScale, compactMobile = false): number {
  const base = { xs: 12, sm: 13, md: 14, lg: 16, xl: 18 }[scale];
  return compactMobile ? base - 1 : base;
}

function isCoarseOrNarrowViewport(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return (
    window.matchMedia("(pointer: coarse)").matches ||
    window.matchMedia("(max-width: 767.98px)").matches
  );
}

function isNarrowMobileViewport(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia("(max-width: 639.98px)").matches;
}

function extractRecentTerminalOutput(term: XTerm, maxLines = 30): string {
  const buf = term.buffer.active;
  const lines: string[] = [];
  for (let y = buf.length - 1; y >= 0 && lines.length < maxLines; y -= 1) {
    const line = buf.getLine(y);
    if (!line) continue;
    const text = line.translateToString(true);
    if (text.trim().length === 0) continue;
    lines.push(text);
  }
  lines.reverse();
  return lines.join("\n");
}

function resolveMonoFontFamily(): string {
  if (typeof document === "undefined") {
    return '"JetBrains Mono", "SF Mono", "Fira Code", Menlo, Monaco, Consolas, monospace';
  }
  const styles = getComputedStyle(document.documentElement);
  return readCssVar(
    styles,
    "--font-mono",
    '"JetBrains Mono", "SF Mono", "Fira Code", Menlo, Monaco, Consolas, monospace',
  );
}

function buildTerminalTheme(palette: JapanesePaletteId, theme: ThemeMode): ITheme {
  const styles =
    typeof document !== "undefined" ? getComputedStyle(document.documentElement) : null;
  const isLight = theme === "light";

  const bg = styles
    ? readCssVar(styles, "--bg-code", isLight ? "#f5f3ec" : "#14171c")
    : isLight
      ? "#f5f3ec"
      : "#14171c";
  const fg = styles
    ? readCssVar(styles, "--text-primary", isLight ? "#262626" : "#f2f0ea")
    : isLight
      ? "#262626"
      : "#f2f0ea";
  const muted = styles
    ? readCssVar(styles, "--text-muted", isLight ? "#7a7977" : "#7f838c")
    : isLight
      ? "#7a7977"
      : "#7f838c";
  const accent = styles
    ? readCssVar(styles, "--accent", isLight ? "#165e83" : "#6fb3d2")
    : isLight
      ? "#165e83"
      : "#6fb3d2";
  const signal = styles
    ? readCssVar(styles, "--signal", isLight ? "#eb6101" : "#f08354")
    : isLight
      ? "#eb6101"
      : "#f08354";
  const ok = styles
    ? readCssVar(styles, "--ok", isLight ? "#006e54" : "#68be8d")
    : isLight
      ? "#006e54"
      : "#68be8d";
  const warn = styles
    ? readCssVar(styles, "--warn", isLight ? "#b77712" : "#e9b95a")
    : isLight
      ? "#b77712"
      : "#e9b95a";
  const danger = styles
    ? readCssVar(styles, "--danger", isLight ? "#d7003a" : "#f0778f")
    : isLight
      ? "#d7003a"
      : "#f0778f";
  const purple = styles
    ? readCssVar(styles, "--user-bar", isLight ? "#745399" : "#b7a8d6")
    : isLight
      ? "#745399"
      : "#b7a8d6";

  const selectionBackground = accent + (isLight ? "38" : "47");

  if (isLight) {
    return {
      background: bg,
      foreground: fg,
      cursor: signal,
      cursorAccent: bg,
      selectionBackground,
      selectionForeground: fg,
      black: "#262626",
      red: danger,
      green: ok,
      yellow: warn,
      blue: accent,
      magenta: purple,
      cyan: palette === "seiji" ? "#197278" : "#1c7288",
      white: "#d5d1c6",
      brightBlack: muted,
      brightRed: signal,
      brightGreen: "#1c8566",
      brightYellow: "#c4841d",
      brightBlue: "#2678a3",
      brightMagenta: "#8a68b0",
      brightCyan: "#228b96",
      brightWhite: "#fbfaf5",
    };
  }

  return {
    background: bg,
    foreground: fg,
    cursor: signal,
    cursorAccent: bg,
    selectionBackground,
    selectionForeground: fg,
    black: "#1b1f27",
    red: danger,
    green: ok,
    yellow: warn,
    blue: accent,
    magenta: purple,
    cyan: palette === "kintsugi" ? "#77c2b3" : "#6fc3c7",
    white: "#d4d2cc",
    brightBlack: muted,
    brightRed: signal,
    brightGreen: "#8ad4a8",
    brightYellow: "#f3cd7a",
    brightBlue: "#93cce8",
    brightMagenta: "#cdbde6",
    brightCyan: "#92dbde",
    brightWhite: "#f7f5ef",
  };
}

export interface TerminalPanelProps {
  workspace: string;
  sessionId?: string | null;
  standaloneTerminalId?: string | null;
  selectionRef?: React.RefObject<Map<string, string>>;
  fullScreen?: boolean;
  visible?: boolean;
  autoSpawnIfEmpty?: boolean;
  onToggleFullScreen?: () => void;
  onCloseDock?: () => void;
  onStandaloneClosed?: (terminalId: string) => void;
  onStandaloneReplaced?: (oldId: string, newInfo: TerminalInfo) => void;
}

export const TerminalPanel: React.FC<TerminalPanelProps> = ({
  workspace,
  sessionId,
  standaloneTerminalId = null,
  selectionRef,
  fullScreen = false,
  visible = true,
  autoSpawnIfEmpty = false,
  onToggleFullScreen,
  onCloseDock,
  onStandaloneClosed,
  onStandaloneReplaced,
}) => {
  const queryClient = useQueryClient();
  const palette = useAppStore((s) => s.palette);
  const theme = useAppStore((s) => s.theme);
  const fontScale = useAppStore((s) => s.fontScale);
  const connectionState = useAppStore((s) => s.connectionState);
  const pushToast = useAppStore((s) => s.pushToast);

  const [terminals, setTerminals] = useState<TerminalInfo[]>([]);
  const [activeTerminalId, setActiveTerminalId] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [spawning, setSpawning] = useState(false);
  const [hasSelection, setHasSelection] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [autoShowKeybar, setAutoShowKeybar] = useState<boolean>(isCoarseOrNarrowViewport);
  const [keybarOverride, setKeybarOverride] = useState<boolean | null>(null);
  const [isNarrowPhone, setIsNarrowPhone] = useState<boolean>(isNarrowMobileViewport);
  const [keyboardInset, setKeyboardInset] = useState(0);
  const [ctrlState, setCtrlState] = useState<ModifierState>("off");
  const [altState, setAltState] = useState<ModifierState>("off");

  const showKeybar = keybarOverride ?? autoShowKeybar;

  const containerRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<XTerm | null>(null);
  const searchRef = useRef<SearchAddon | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [found, setFound] = useState(true);

  const openSearch = useCallback(() => {
    setSearchOpen(true);
    searchInput.current?.select();
    searchInput.current?.focus();
  }, []);

  useEffect(() => {
    if (searchOpen) searchInput.current?.focus();
  }, [searchOpen]);

  function closeSearch() {
    setSearchOpen(false);
    if (query) termRef.current?.clearSelection();
    setQuery("");
    setFound(true);
    termRef.current?.focus();
  }

  function find(previous: boolean) {
    const addon = searchRef.current;
    if (!addon || !query) return;
    setFound(previous ? addon.findPrevious(query) : addon.findNext(query));
  }

  const fitAddonRef = useRef<FitAddon | null>(null);
  const autoSpawnedKeyRef = useRef<string | null>(null);
  const lastCmdByTerminalRef = useRef<Record<string, TerminalLastCommand>>({});
  const replayingRef = useRef(false);
  const refreshTerminalsRef = useRef<(allowAutoSpawn?: boolean) => Promise<void>>(async () => {});
  const ctrlStateRef = useRef<ModifierState>("off");
  const altStateRef = useRef<ModifierState>("off");
  const writeToPtyRef = useRef<((data: string) => void) | null>(null);
  const fitAndScheduleResizeRef = useRef<
    ((options?: { immediate?: boolean; passive?: boolean }) => void) | null
  >(null);
  const claimSizeRef = useRef<(() => void) | null>(null);
  const resizeClaimRef = useRef<TerminalSizeClaimState>(EMPTY_TERMINAL_SIZE_CLAIM);
  const resizeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const suppressProgrammaticFocusRef = useRef(false);
  const pendingClaimTerminalRef = useRef<string | null>(null);
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const savedViewportRef = useRef<{ atBottom: boolean; line: number }>({
    atBottom: true,
    line: 0,
  });

  const updateCtrlState = useCallback((next: ModifierState) => {
    ctrlStateRef.current = next;
    setCtrlState(next);
  }, []);

  const updateAltState = useCallback((next: ModifierState) => {
    altStateRef.current = next;
    setAltState(next);
  }, []);

  const cancelPendingResize = useCallback(() => {
    if (resizeTimerRef.current) {
      clearTimeout(resizeTimerRef.current);
      resizeTimerRef.current = null;
    }
  }, []);

  const focusProgrammatically = useCallback(() => {
    const term = termRef.current;
    if (!term) return;
    suppressProgrammaticFocusRef.current = true;
    term.focus();
    queueMicrotask(() => {
      suppressProgrammaticFocusRef.current = false;
    });
  }, []);

  const handleTerminalFocus = useCallback(() => {
    if (suppressProgrammaticFocusRef.current) {
      suppressProgrammaticFocusRef.current = false;
      return;
    }
    if (!resizeClaimRef.current.focused) {
      claimSizeRef.current?.();
    }
  }, []);

  const handleTerminalBlur = useCallback(
    (event: React.FocusEvent<HTMLDivElement>) => {
      const container = containerRef.current;
      if (
        container &&
        typeof Node !== "undefined" &&
        event.relatedTarget instanceof Node &&
        container.contains(event.relatedTarget)
      ) {
        return;
      }
      cancelPendingResize();
      resizeClaimRef.current = blurTerminalSizeClaim(resizeClaimRef.current);
    },
    [cancelPendingResize],
  );

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onWindowBlur = () => {
      cancelPendingResize();
      resizeClaimRef.current = blurTerminalSizeClaim(resizeClaimRef.current);
    };
    const onWindowFocus = () => {
      const container = containerRef.current;
      const active =
        typeof document !== "undefined" ? document.activeElement : null;
      if (container && active && container.contains(active)) {
        claimSizeRef.current?.();
      }
    };
    const onVisibilityChange = () => {
      if (typeof document === "undefined") return;
      if (document.visibilityState === "hidden") onWindowBlur();
      else onWindowFocus();
    };
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("focus", onWindowFocus);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("focus", onWindowFocus);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [cancelPendingResize]);

  const isStandalone = Boolean(standaloneTerminalId);
  const effectiveTerminalId = standaloneTerminalId || activeTerminalId;
  const effectiveTerminalIdRef = useRef<string | null>(effectiveTerminalId);
  effectiveTerminalIdRef.current = effectiveTerminalId;

  const activeTerminal = useMemo(
    () => terminals.find((t) => t.terminal_id === effectiveTerminalId) ?? null,
    [terminals, effectiveTerminalId],
  );
  const terminalMounted = Boolean(effectiveTerminalId && activeTerminal);

  useEffect(() => {
    if (selectionRef && activeTerminalId) selectionRef.current.set(workspace, activeTerminalId);
  }, [activeTerminalId, selectionRef, workspace]);

  const commands = useToolShelf<ShelfItem>("terminal",activeTerminal?.workspace || workspace);
  const [showCommands,setShowCommands] = useState(false);
  const [snippet,setSnippet] = useState("");
  useEffect(() => {setSnippet("");setShowCommands(false);}, [effectiveTerminalId]);
  // A standalone PTY does not change when the background chat changes.
  const spawnSessionId = isStandalone ? undefined : sessionId;
  const createTerminal = useCallback(async () => {
    if (!workspace && !spawnSessionId) {
      pushToast("warn", "没有可用工作区，无法创建终端");
      return;
    }
    setSpawning(true);
    setError(null);
    try {
      const dims = fitAddonRef.current?.proposeDimensions();
      const cols = dims && dims.cols >= 20 ? dims.cols : 100;
      const rows = dims && dims.rows >= 6 ? dims.rows : 28;
      const info = await terminalRpc.call("terminal/create", {
        workspace: workspace || undefined,
        session_id: spawnSessionId || undefined,
        cols,
        rows,
      });
      pendingClaimTerminalRef.current = info.terminal_id;
      setTerminals((prev) => {
        const rest = prev.filter((t) => t.terminal_id !== info.terminal_id);
        return [...rest, info];
      });
      setActiveTerminalId(info.terminal_id);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setError(msg);
      pushToast("error", `创建终端失败: ${msg}`);
    } finally {
      setSpawning(false);
    }
  }, [workspace, spawnSessionId, pushToast]);

  const refreshTerminals = useCallback(
    async (allowAutoSpawn = false) => {
      if (standaloneTerminalId) {
        if (connectionState === "disconnected") {
          setTerminals([]);
          return;
        }
        if (connectionState !== "connected") {
          return;
        }
        setLoading(true);
        setError(null);
        try {
          const res = await queryClient.fetchQuery({
            queryKey: ["terminal-list", "standalone"],
            queryFn: () => terminalRpc.call("terminal/list", {}),
            staleTime: 0,
            retry: false,
          });
          const found = (res.terminals ?? []).find((t) => t.terminal_id === standaloneTerminalId);
          setTerminals(found ? [found] : []);
          if (!found) {
            setError("该终端在守护进程中已不存在");
          }
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          setError(msg);
        } finally {
          setLoading(false);
        }
        return;
      }

      if (!workspace || connectionState === "disconnected") {
        setTerminals([]);
        setActiveTerminalId(null);
        return;
      }
      if (connectionState !== "connected") {
        // Keep existing terminals & active tab intact during transient reconnects.
        return;
      }
      setLoading(true);
      setError(null);
      try {
        const res = await terminalRpc.call("terminal/list", { workspace });
        const list = res.terminals ?? [];
        setTerminals(list);
        const saved = selectionRef?.current.get(workspace);
        setActiveTerminalId((cur) => {
          const preferred = cur ?? saved;
          if (preferred && list.some((t) => t.terminal_id === preferred)) return preferred;
          const alive = list.find((t) => t.alive);
          return alive?.terminal_id ?? list[0]?.terminal_id ?? null;
        });
        const spawnKey = `${workspace}::${spawnSessionId ?? ""}`;
        if (
          allowAutoSpawn &&
          autoSpawnIfEmpty &&
          list.length === 0 &&
          autoSpawnedKeyRef.current !== spawnKey
        ) {
          autoSpawnedKeyRef.current = spawnKey;
          await createTerminal();
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setError(msg);
      } finally {
        setLoading(false);
      }
    },
    [standaloneTerminalId, connectionState, workspace, spawnSessionId, autoSpawnIfEmpty, createTerminal, selectionRef, queryClient],
  );

  const restartStandaloneTerminal = useCallback(async () => {
    if (!standaloneTerminalId || spawning) return;
    const targetWs = activeTerminal?.workspace || workspace;
    if (!targetWs) {
      pushToast("warn", "没有可用工作区，无法重启终端");
      return;
    }
    setSpawning(true);
    setError(null);
    try {
      const dims = fitAddonRef.current?.proposeDimensions();
      const cols = dims && dims.cols >= 20 ? dims.cols : 120;
      const rows = dims && dims.rows >= 6 ? dims.rows : 32;
      const newInfo = await terminalRpc.call("terminal/create", {
        workspace: targetWs,
        cols,
        rows,
      });
      pendingClaimTerminalRef.current = newInfo.terminal_id;
      void terminalRpc.call("terminal/close", { terminal_id: standaloneTerminalId }).catch(() => {});
      onStandaloneReplaced?.(standaloneTerminalId, newInfo);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setError(msg);
      pushToast("error", `重启终端失败: ${msg}`);
    } finally {
      setSpawning(false);
    }
  }, [
    standaloneTerminalId,
    spawning,
    activeTerminal?.workspace,
    workspace,
    pushToast,
    onStandaloneReplaced,
  ]);

  // Fetch terminals on mount, workspace change, or reconnect
  useEffect(() => {
    refreshTerminalsRef.current = refreshTerminals;
  }, [refreshTerminals]);

  useEffect(() => {
    void refreshTerminals(true);
  }, [refreshTerminals]);

  const closeTerminal = useCallback(
    async (terminalId: string) => {
      try {
        await terminalRpc.call("terminal/close", { terminal_id: terminalId });
      } catch (err) {
        pushToast("error", `关闭终端失败: ${err instanceof Error ? err.message : String(err)}`);
      } finally {
        delete lastCmdByTerminalRef.current[terminalId];
        setTerminals((prev) => {
          const next = prev.filter((t) => t.terminal_id !== terminalId);
          setActiveTerminalId((cur) => {
            if (cur !== terminalId) return cur;
            const alive = next.find((t) => t.alive);
            return alive?.terminal_id ?? next[next.length - 1]?.terminal_id ?? null;
          });
          return next;
        });
      }
    },
    [pushToast],
  );

  // Mount xterm.js instance for the active terminal tab (kept alive across transient reconnects)
  useEffect(() => {
    const container = containerRef.current;
    if (!effectiveTerminalId || !terminalMounted || !container) {
      setHasSelection(false);
      return;
    }

    let disposed = false;
    resizeClaimRef.current = EMPTY_TERMINAL_SIZE_CLAIM;
    cancelPendingResize();
    suppressProgrammaticFocusRef.current = false;

    const st = useAppStore.getState();
    const term = new XTerm({
      cursorBlink: true,
      cursorStyle: "bar",
      fontFamily: resolveMonoFontFamily(),
      fontSize: fontSizeForScale(st.fontScale, isNarrowMobileViewport()),
      lineHeight: 1.4,
      minimumContrastRatio: 4.5,
      scrollback: 5000,
      theme: buildTerminalTheme(st.palette, st.theme),
    });
    const fitAddon = new FitAddon();
    const webLinksAddon = new WebLinksAddon();
    const search = new SearchAddon();
    searchRef.current = search;
    term.loadAddon(search);
    term.attachCustomKeyEventHandler((event) => {
      if (!event.altKey && !event.isComposing && event.key.toLowerCase() === "c" && (event.ctrlKey || event.metaKey)) {
        const selection = term.getSelection();
        // Bare Ctrl+C without a selection is the terminal's interrupt.
        if (!selection && !event.shiftKey && !event.metaKey) return true;
        event.preventDefault();
        event.stopPropagation();
        if (event.type === "keydown" && !event.repeat && selection) {
          void copyText(selection).then(ok => {
            if (!ok) pushToast("error", "无法写入剪贴板");
          });
        }
        return false;
      }
      if (event.key.toLowerCase() !== "f" || event.altKey ||
          !((event.metaKey && !event.shiftKey) || (event.ctrlKey && event.shiftKey && !event.metaKey))) return true;
      event.preventDefault();
      event.stopPropagation();
      if (event.type === "keydown") openSearch();
      return false;
    });
    term.loadAddon(fitAddon);
    term.loadAddon(webLinksAddon);
    term.open(container);
    try {
      if (container.clientWidth > 0 && container.clientHeight > 0) {
        fitAddon.fit();
      }
    } catch {
      // Initial fit may fail before layout settles; rAF below retries.
    }

    termRef.current = term;
    fitAddonRef.current = fitAddon;
    setHasSelection(false);

    const sendTerminalSize = (size: TerminalSize, force: boolean) => {
      if (disposed || size.cols <= 0 || size.rows <= 0) return;
      if (useAppStore.getState().connectionState !== "connected") return;
      if (typeof document !== "undefined") {
        if (document.visibilityState !== "visible") return;
        // Explicit focus/tap claims may arrive before the window gains focus;
        // background layout updates only apply while this window is active.
        if (!force && !document.hasFocus()) return;
      }
      const plan = planTerminalSizeClaim(resizeClaimRef.current, {
        size,
        force,
      });
      resizeClaimRef.current = plan.state;
      if (!plan.send) return;
      void terminalRpc
        .call("terminal/resize", {
          terminal_id: effectiveTerminalId,
          cols: plan.send.cols,
          rows: plan.send.rows,
        })
        .catch(() => {
          // Terminal may have already exited.
        });
    };

    const fitTerminal = (
      options: { immediate?: boolean; passive?: boolean } = {},
    ) => {
      if (disposed || container.clientWidth === 0 || container.clientHeight === 0) return;
      try {
        fitAddon.fit();
      } catch {
        return;
      }
      if (options.passive || !resizeClaimRef.current.focused) return;
      if (options.immediate) {
        cancelPendingResize();
        sendTerminalSize({ cols: term.cols, rows: term.rows }, false);
        return;
      }
      cancelPendingResize();
      const generation = resizeClaimRef.current.generation;
      resizeTimerRef.current = setTimeout(() => {
        resizeTimerRef.current = null;
        if (
          disposed ||
          !isTerminalSizeClaimCurrent(resizeClaimRef.current, generation)
        ) {
          return;
        }
        if (container.clientWidth === 0 || container.clientHeight === 0) return;
        try {
          fitAddon.fit();
        } catch {
          return;
        }
        sendTerminalSize({ cols: term.cols, rows: term.rows }, false);
      }, 80);
    };
    fitAndScheduleResizeRef.current = fitTerminal;
    // Xterm caches cell measurements taken before the webfont finishes loading.
    void document.fonts.load(`${term.options.fontSize}px "Praxis Mono"`).then(() => {
      if (disposed) return;
      term.options.fontFamily = resolveMonoFontFamily();
      term.refresh(0, term.rows - 1);
      fitTerminal();
    });

    const claimCurrentSize = () => {
      if (
        disposed ||
        container.clientWidth === 0 ||
        container.clientHeight === 0
      ) {
        return;
      }
      cancelPendingResize();
      resizeClaimRef.current = focusTerminalSizeClaim(resizeClaimRef.current);
      try {
        fitAddon.fit();
      } catch {
        return;
      }
      sendTerminalSize({ cols: term.cols, rows: term.rows }, true);
    };
    claimSizeRef.current = claimCurrentSize;

    // Initial fit on next animation frame so container layout is settled.
    // Mounting and autofocus are passive: fit locally without resizing the PTY.
    const rafId = requestAnimationFrame(() => {
      fitTerminal({ immediate: true, passive: true });
      if (!disposed && visibleRef.current && !searchInput.current) {
        suppressProgrammaticFocusRef.current = true;
        term.focus();
        queueMicrotask(() => {
          suppressProgrammaticFocusRef.current = false;
        });
      }
      if (
        !disposed &&
        visibleRef.current &&
        pendingClaimTerminalRef.current === effectiveTerminalId
      ) {
        pendingClaimTerminalRef.current = null;
        claimCurrentSize();
      }
    });

    const resizeObserver = new ResizeObserver(() => {
      fitTerminal();
    });
    resizeObserver.observe(container);

    const selDisposable = term.onSelectionChange(() => {
      if (!disposed) {
        setHasSelection(term.hasSelection());
      }
    });

    const scrollDisposable = term.onScroll(() => {
      if (disposed || !visibleRef.current || container.clientHeight === 0) return;
      const buf = term.buffer.active;
      savedViewportRef.current = {
        atBottom: buf.viewportY >= buf.baseY,
        line: buf.viewportY,
      };
    });

    // Lightweight OSC 133 shell integration (A: prompt start, B: input start, C: exec start, D;code: done)
    let promptEndPos: { absY: number; col: number } | null = null;
    let activeCommand: { command?: string; startedAt?: number } | null = null;
    replayingRef.current = false;
    const osc133Disposable = term.parser.registerOscHandler(133, (data) => {
      const parts = data.split(";");
      const marker = parts[0];
      if (marker === "A") {
        promptEndPos = null;
        return true;
      }
      if (marker === "B") {
        const buf = term.buffer.active;
        promptEndPos = { absY: buf.baseY + buf.cursorY, col: buf.cursorX };
        return true;
      }
      if (marker === "C") {
        const command = extractOsc133Command(term, promptEndPos);
        promptEndPos = null;
        const startedAt = replayingRef.current ? undefined : Date.now();
        activeCommand = { command, startedAt };
        if (command) {
          lastCmdByTerminalRef.current[effectiveTerminalId] = { command };
        }
        return true;
      }
      if (marker === "D") {
        const rawCode = parts[1];
        const parsedCode =
          rawCode !== undefined && rawCode !== "" && /^-?\d+$/.test(rawCode)
            ? Number(rawCode)
            : undefined;
        const durationMs =
          !replayingRef.current && activeCommand?.startedAt !== undefined
            ? Math.max(0, Date.now() - activeCommand.startedAt)
            : undefined;
        const entry: TerminalLastCommand = {
          command: activeCommand?.command,
          exitCode: parsedCode,
          durationMs,
        };
        if (
          entry.command !== undefined ||
          entry.exitCode !== undefined ||
          entry.durationMs !== undefined
        ) {
          lastCmdByTerminalRef.current[effectiveTerminalId] = entry;
        }
        activeCommand = null;
        return true;
      }
      return false;
    });

    let lastWriteErrMsg: string | null = null;
    let lastWriteErrAt = 0;

    const reportWriteError = (err: unknown) => {
      const msg = err instanceof Error ? err.message : String(err);
      const now = Date.now();
      if (msg === lastWriteErrMsg && now - lastWriteErrAt < 3000) return;
      lastWriteErrMsg = msg;
      lastWriteErrAt = now;
      useAppStore.getState().pushToast("error", `终端写入失败: ${msg}`);
    };

    const enqueueWrite = (data: string) => {
      if (disposed || !data) return;
      if (useAppStore.getState().connectionState !== "connected") return;
      const bytes = utf8Encoder.encode(data);
      const chunks: Uint8Array[] = [];
      for (let offset = 0; offset < bytes.length; offset += MAX_CHUNK) {
        chunks.push(bytes.subarray(offset, offset + MAX_CHUNK));
      }
      const previous = pendingWrites.get(effectiveTerminalId) ?? Promise.resolve();
      const write = previous.then(async () => {
        for (const chunk of chunks) {
          try {
            await terminalRpc.call("terminal/write", {
              terminal_id: effectiveTerminalId,
              data_base64: bytesToBase64(chunk),
            });
          } catch (err) {
            reportWriteError(err);
            return;
          }
        }
      });
      pendingWrites.set(effectiveTerminalId, write);
      void write.finally(() => {
        if (pendingWrites.get(effectiveTerminalId) === write) pendingWrites.delete(effectiveTerminalId);
      });
    };
    writeToPtyRef.current = enqueueWrite;

    const dataDisposable = term.onData((data) => {
      if (disposed || !data) return;
      if (
        terminalSizeNeedsClaim(resizeClaimRef.current, {
          cols: term.cols,
          rows: term.rows,
        })
      ) {
        claimSizeRef.current?.();
      }
      const { out, consumeCtrl, consumeAlt } = applyTerminalModifiers(
        data,
        ctrlStateRef.current,
        altStateRef.current,
      );
      if (consumeCtrl) {
        ctrlStateRef.current = "off";
        setCtrlState("off");
      }
      if (consumeAlt) {
        altStateRef.current = "off";
        setAltState("off");
      }
      enqueueWrite(out);
    });

    return () => {
      disposed = true;
      cancelAnimationFrame(rafId);
      cancelPendingResize();
      resizeObserver.disconnect();
      selDisposable.dispose();
      scrollDisposable.dispose();
      osc133Disposable.dispose();
      dataDisposable.dispose();
      replayingRef.current = false;
      if (writeToPtyRef.current === enqueueWrite) writeToPtyRef.current = null;
      if (claimSizeRef.current === claimCurrentSize) claimSizeRef.current = null;
      if (fitAndScheduleResizeRef.current === fitTerminal) {
        fitAndScheduleResizeRef.current = null;
      }
      resizeClaimRef.current = blurTerminalSizeClaim(resizeClaimRef.current);
      term.dispose();
      searchRef.current = null;
      setSearchOpen(false);
      setQuery("");
      setFound(true);
      if (termRef.current === term) termRef.current = null;
      if (fitAddonRef.current === fitAddon) fitAddonRef.current = null;
      setHasSelection(false);
    };
  }, [effectiveTerminalId, terminalMounted]);

  // Subscribe & re-subscribe terminal output stream whenever connected
  useEffect(() => {
    const term = termRef.current;
    if (!effectiveTerminalId || !terminalMounted || !term || connectionState !== "connected") {
      return;
    }

    let cancelled = false;
    let activeSub: ActiveSubscription | null = null;

    if (resizeClaimRef.current.focused) {
      claimSizeRef.current?.();
    }

    void terminalRpc
      .subscribe("terminal/subscribe", { terminal_id: effectiveTerminalId }, (notif) => {
        if (cancelled) return;
        if (notif.replay) {
          term.reset();
        }
        if (notif.data_base64) {
          const bytes = base64ToBytes(notif.data_base64);
          if (notif.replay) {
            replayingRef.current = true;
            term.write(bytes, () => {
              replayingRef.current = false;
            });
          } else {
            term.write(bytes);
          }
        }
        if (notif.exited) {
          const codeLabel =
            notif.exit_code !== undefined && notif.exit_code !== null
              ? `code=${notif.exit_code}`
              : "signal";
          term.write(`\r\n\x1b[2m[进程已退出 (${codeLabel})]\x1b[0m\r\n`);
          setTerminals((prev) =>
            prev.map((t) =>
              t.terminal_id === effectiveTerminalId
                ? { ...t, alive: false, exit_code: notif.exit_code ?? null }
                : t,
            ),
          );
          void refreshTerminalsRef.current(false);
        }
      })
      .then((sub) => {
        if (cancelled) {
          void sub.unsubscribe().catch(() => {});
          return;
        }
        activeSub = sub;
      })
      .catch((err) => {
        if (cancelled) return;
        const msg = err instanceof Error ? err.message : String(err);
        term.write(`\r\n\x1b[31m[订阅终端输出失败: ${msg}]\x1b[0m\r\n`);
      });

    return () => {
      cancelled = true;
      replayingRef.current = false;
      if (activeSub) {
        void activeSub.unsubscribe().catch(() => {});
        activeSub = null;
      }
    };
  }, [effectiveTerminalId, terminalMounted, connectionState]);

  // Track responsive viewport & pointer coarse state for keybar visibility and font size
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const coarseMq = window.matchMedia("(pointer: coarse)");
    const narrowKeybarMq = window.matchMedia("(max-width: 767.98px)");
    const narrowPhoneMq = window.matchMedia("(max-width: 639.98px)");

    const syncMedia = () => {
      setAutoShowKeybar(coarseMq.matches || narrowKeybarMq.matches);
      setIsNarrowPhone(narrowPhoneMq.matches);
    };
    syncMedia();

    coarseMq.addEventListener("change", syncMedia);
    narrowKeybarMq.addEventListener("change", syncMedia);
    narrowPhoneMq.addEventListener("change", syncMedia);
    return () => {
      coarseMq.removeEventListener("change", syncMedia);
      narrowKeybarMq.removeEventListener("change", syncMedia);
      narrowPhoneMq.removeEventListener("change", syncMedia);
    };
  }, []);

  // Sync visualViewport height when mobile soft keyboard opens/closes
  useEffect(() => {
    if (typeof window === "undefined" || !window.visualViewport) return;
    const vv = window.visualViewport;
    const update = () => {
      const next = Math.max(
        0,
        Math.round(window.innerHeight - vv.height - vv.offsetTop),
      );
      setKeyboardInset((prev) => (prev === next ? prev : next));
      fitAndScheduleResizeRef.current?.({ immediate: true });
    };
    update();
    vv.addEventListener("resize", update);
    vv.addEventListener("scroll", update);
    return () => {
      vv.removeEventListener("resize", update);
      vv.removeEventListener("scroll", update);
    };
  }, []);

  // Re-fit terminal after keyboard inset or keybar layout changes settle
  useEffect(() => {
    const id = requestAnimationFrame(() => {
      fitAndScheduleResizeRef.current?.({ immediate: true });
    });
    return () => cancelAnimationFrame(id);
  }, [keyboardInset, showKeybar]);

  // Re-fit, restore viewport scroll (display:none resets .xterm-viewport.scrollTop in Chromium), and focus when visible again
  useEffect(() => {
    if (!visible || !termRef.current) return;
    const id = requestAnimationFrame(() => {
      fitAndScheduleResizeRef.current?.({ immediate: true, passive: true });
      const term = termRef.current;
      if (!term) return;
      const saved = savedViewportRef.current;
      if (saved.atBottom) {
        term.scrollToBottom();
      } else {
        term.scrollToLine(saved.line);
      }
      focusProgrammatically();
      if (
        pendingClaimTerminalRef.current !== null &&
        pendingClaimTerminalRef.current === effectiveTerminalIdRef.current
      ) {
        pendingClaimTerminalRef.current = null;
        claimSizeRef.current?.();
      }
    });
    return () => cancelAnimationFrame(id);
  }, [visible, focusProgrammatically]);

  // Live theme & font-scale sync without recreating PTY session
  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    term.options.theme = buildTerminalTheme(palette, theme);
    term.options.fontSize = fontSizeForScale(fontScale, isNarrowPhone);
    fitAndScheduleResizeRef.current?.({});
  }, [palette, theme, fontScale, isNarrowPhone]);

  const quoteOutputToChat = useCallback(() => {
    const term = termRef.current;
    if (!term || !effectiveTerminalId) return;
    if (!sessionId) {
      pushToast("warn", "请先选择一个对话会话");
      return;
    }
    const selecting = term.hasSelection();
    const raw = selecting
      ? term.getSelection().replace(/\s+$/, "")
      : extractRecentTerminalOutput(term, 30);
    if (!raw.trim()) {
      pushToast("warn", "终端暂无可引用的输出内容");
      return;
    }
    const lastCmd = lastCmdByTerminalRef.current[effectiveTerminalId];
    const meta = formatTerminalCommandMeta(lastCmd);
    const body = meta ? `${meta}\n${raw}` : raw;
    const snippet = `\`\`\`terminal\n${body}\n\`\`\``;
    const store = useAppStore.getState();
    const prevText = store.drafts[sessionId]?.text ?? "";
    const nextText = prevText.trim().length > 0 ? `${prevText}\n${snippet}` : snippet;
    store.setDraftText(sessionId, nextText);
    pushToast(
      "ok",
      selecting ? "已引用终端选中内容到对话输入框" : "已引用最近终端输出到对话输入框",
    );
  }, [sessionId, effectiveTerminalId, pushToast]);

  const handleClear = useCallback(() => {
    termRef.current?.clear();
    termRef.current?.focus();
  }, []);

  return (
    <section
      aria-label="集成终端"
      className="flex h-full min-h-0 w-full flex-col overflow-hidden"
      style={{
        background: "var(--bg-code)",
        paddingBottom:
          keyboardInset > 0
            ? `${keyboardInset}px`
            : "env(safe-area-inset-bottom, 0px)",
      }}
    >
      {/* Architectural Hairline Terminal Tab Bar */}
      <div
        className="stage-toolbar flex h-10 sm:h-9 shrink-0 items-center justify-between gap-2 border-b px-2 text-xs"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-subtle)",
        }}
      >
        {isStandalone ? (
          <div className="flex min-w-0 flex-1 items-center gap-2 overflow-hidden">
            <span
              className="inline-block h-2 w-2 shrink-0 rounded-full"
              style={{
                background: activeTerminal?.alive
                  ? "var(--ok)"
                  : loading
                    ? "var(--warn)"
                    : "var(--text-muted)",
              }}
              title={activeTerminal?.alive ? "运行中" : loading ? "连接中" : "已退出"}
            />
            <TerminalIcon size={13} className="shrink-0" style={{ color: "var(--accent)" }} />
            <span
              className="mono truncate text-xs font-medium"
              style={{ color: "var(--text-primary)" }}
            >
              {activeTerminal?.title ||
                (activeTerminal ? shortShell(activeTerminal.shell) : "独立终端")}
            </span>
            {activeTerminal?.shell &&
              activeTerminal.title !== shortShell(activeTerminal.shell) && (
                <span
                  className="mono hidden shrink-0 rounded px-1.5 py-0.5 text-[10px] sm:inline"
                  style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                >
                  {shortShell(activeTerminal.shell)}
                </span>
              )}
            {(activeTerminal?.workspace || workspace) && (
              <span
                className="mono hidden truncate text-[11px] sm:inline"
                style={{ color: "var(--text-muted)" }}
                title={activeTerminal?.workspace || workspace}
              >
                {shortDir(activeTerminal?.workspace || workspace)}
              </span>
            )}
            {activeTerminal && !activeTerminal.alive && (
              <span
                className="shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium"
                style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
              >
                已退出{activeTerminal.exit_code != null ? ` (${activeTerminal.exit_code})` : ""}
              </span>
            )}
          </div>
        ) : (
          <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
            {terminals.map((t) => {
              const active = t.terminal_id === activeTerminalId;
              return (
                <div
                  key={t.terminal_id}
                  className={`group flex max-w-[180px] shrink-0 items-center gap-1.5 rounded-md border px-2 py-0.5 ${active ? "praxis-tab-active" : ""}`}
                  style={{
                    background: active ? "var(--bg-code)" : "transparent",
                    borderColor: active ? "var(--border-default)" : "transparent",
                    color: active ? "var(--text-primary)" : "var(--text-secondary)",
                  }}
                >
                  <button
                    type="button"
                    onClick={() => setActiveTerminalId(t.terminal_id)}
                    className="flex min-w-0 items-center gap-1.5 truncate text-left"
                    title={`${t.title || shortShell(t.shell)} · ${t.workspace}${t.alive ? "" : ` (已退出${t.exit_code != null ? ` ${t.exit_code}` : ""})`}`}
                  >
                    <span
                      className="inline-block h-1.5 w-1.5 shrink-0 rounded-full"
                      style={{ background: t.alive ? "var(--ok)" : "var(--text-muted)" }}
                    />
                    <span className="mono truncate text-[11px] font-medium">
                      {t.title || shortShell(t.shell)}
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      void closeTerminal(t.terminal_id);
                    }}
                    className="inline-flex h-8 w-8 sm:h-4 sm:w-4 items-center justify-center rounded opacity-60 hover:bg-[var(--bg-hover)] hover:opacity-100"
                    title="关闭此终端"
                    aria-label="关闭终端"
                  >
                    <X size={11} />
                  </button>
                </div>
              );
            })}

            <button
              type="button"
              disabled={spawning || (!workspace && !sessionId)}
              onClick={() => void createTerminal()}
              className="inline-flex h-8 min-w-8 sm:h-6 sm:min-w-0 shrink-0 items-center justify-center gap-1 rounded-md px-2 sm:px-1.5 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40"
              style={{ color: "var(--accent)" }}
              title="新建终端标签"
              aria-label="新建终端"
            >
              <Plus size={13} />
              {terminals.length === 0 && <span>新建终端</span>}
            </button>
          </div>
        )}

        {/* Right Terminal Actions */}
        <div className="flex shrink-0 items-center gap-1">
          <button aria-label="常用命令" title="常用命令" aria-expanded={showCommands} onClick={()=>setShowCommands(!showCommands)} className="inline-flex size-7 items-center justify-center rounded-md hover:bg-[var(--bg-hover)] aria-expanded:bg-[var(--accent-soft)]"><TerminalIcon size={14}/></button>
          {connectionState === "reconnecting" && (
            <span
              className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[11px]"
              style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
              title="连接暂时中断，正在自动重连并保留终端画面"
            >
              <RefreshCw size={10} className="animate-spin" />
              <span>重连中…</span>
            </span>
          )}

          {!isStandalone && workspace && (
            <span
              className="mono hidden max-w-[160px] truncate px-1.5 text-[10px] lg:inline"
              style={{ color: "var(--text-muted)" }}
              title={workspace}
            >
              {shortDir(workspace)}
            </span>
          )}

          {isStandalone && !loading && (!activeTerminal || !activeTerminal.alive) && (
            <button
              type="button"
              disabled={spawning || !(activeTerminal?.workspace || workspace)}
              onClick={() => void restartStandaloneTerminal()}
              className="inline-flex h-8 min-w-8 sm:h-6 sm:min-w-0 items-center justify-center gap-1 rounded-md border px-2 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40"
              style={{
                borderColor: "var(--signal-border)",
                background: "var(--signal-soft)",
                color: "var(--signal)",
              }}
              title="在同工作区重建新 PTY 终端"
              aria-label="重启终端"
            >
              <RotateCcw size={12} className={spawning ? "animate-spin" : ""} />
              <span>重启</span>
            </button>
          )}

          {(!isStandalone || Boolean(sessionId)) && (
            <button
              type="button"
              disabled={!activeTerminal || !sessionId}
              onClick={quoteOutputToChat}
              className="inline-flex h-8 min-w-8 sm:h-6 sm:min-w-0 items-center justify-center gap-1 rounded-md border px-2 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:cursor-not-allowed disabled:opacity-40"
              style={{
                borderColor: hasSelection && sessionId ? "var(--signal-border)" : "var(--border-subtle)",
                background: hasSelection && sessionId ? "var(--signal-soft)" : "transparent",
                color: hasSelection && sessionId ? "var(--signal)" : "var(--text-secondary)",
              }}
              title={
                !sessionId
                  ? "请先选择一个对话会话"
                  : !activeTerminal
                    ? "当前没有激活终端"
                    : hasSelection
                      ? "将终端选中文本插入对话草稿"
                      : "引用最近终端输出（最多 30 行）到对话草稿"
              }
              aria-label={hasSelection ? "引用选中到对话" : "引用最近输出"}
            >
              <Quote size={12} />
              <span className="hidden sm:inline">
                {hasSelection ? "引用选中到对话" : "引用最近输出"}
              </span>
            </button>
          )}

          <button
            type="button"
            disabled={!activeTerminal}
            onClick={openSearch}
            className="inline-flex h-8 w-8 items-center justify-center rounded-md hover:bg-[var(--bg-hover)] disabled:opacity-35 sm:h-6 sm:w-6"
            title="搜索终端 (⌘F / Ctrl+Shift+F)"
            aria-label="搜索终端"
          >
            <Search size={13} />
          </button>

          <button
            type="button"
            onClick={() => setKeybarOverride((prev) => !(prev ?? autoShowKeybar))}
            className="inline-flex h-8 w-8 sm:h-6 sm:w-6 items-center justify-center rounded-md hover:bg-[var(--bg-hover)]"
            style={{
              background: showKeybar ? "var(--accent-soft)" : "transparent",
              color: showKeybar ? "var(--accent)" : "var(--text-secondary)",
            }}
            title={showKeybar ? "隐藏终端快捷键栏" : "显示终端快捷键栏"}
            aria-label={showKeybar ? "隐藏终端快捷键栏" : "显示终端快捷键栏"}
            aria-pressed={showKeybar}
          >
            <Keyboard size={13} />
          </button>

          <button
            type="button"
            disabled={!activeTerminal}
            onClick={handleClear}
            className="inline-flex h-8 w-8 sm:h-6 sm:w-6 items-center justify-center rounded-md hover:bg-[var(--bg-hover)] disabled:opacity-35"
            style={{ color: "var(--text-secondary)" }}
            title="清屏"
            aria-label="清屏"
          >
            <Eraser size={13} />
          </button>

          {!isStandalone && (
            <button
              type="button"
              disabled={loading}
              onClick={() => void refreshTerminals(false)}
              className="inline-flex h-8 w-8 sm:h-6 sm:w-6 items-center justify-center rounded-md hover:bg-[var(--bg-hover)] disabled:opacity-35"
              style={{ color: "var(--text-secondary)" }}
              title="刷新终端列表"
              aria-label="刷新终端列表"
            >
              <RefreshCw size={13} className={loading ? "animate-spin" : ""} />
            </button>
          )}

          {!isStandalone && onToggleFullScreen && (
            <button
              type="button"
              onClick={onToggleFullScreen}
              className="inline-flex h-8 w-8 sm:h-6 sm:w-6 items-center justify-center rounded-md hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-secondary)" }}
              title={fullScreen ? "切换到底部停靠终端" : "展开全屏终端"}
              aria-label={fullScreen ? "切换到底部停靠终端" : "展开全屏终端"}
            >
              {fullScreen ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
            </button>
          )}

          {!fullScreen && onCloseDock && (
            <button
              type="button"
              onClick={onCloseDock}
              className="inline-flex h-8 w-8 sm:h-6 sm:w-6 items-center justify-center rounded-md hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-secondary)" }}
              title="收起底部终端 (Ctrl+` / ⌘J)"
              aria-label="收起底部终端"
            >
              <X size={14} />
            </button>
          )}
        </div>
      </div>

      {showCommands && <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2 text-xs">
        <div className="min-w-0 max-w-full flex-[1_1_180px]">
          <PresetPicker label="常用命令" shelf={commands} item={snippet.trim()?{id:snippet,name:snippet}:null} onPick={x=>setSnippet(x.id)} />
        </div>
        <input className="mono h-8 min-w-0 flex-[2_1_180px] rounded-md border border-[var(--border-default)] bg-[var(--bg-input)] px-2" placeholder="输入常用命令，不含密钥" value={snippet} onChange={e=>setSnippet(e.target.value)}/>
        <button className="min-h-8 px-1 text-[var(--accent)] disabled:opacity-40" disabled={!activeTerminal?.alive || !snippet.trim()} onClick={()=>{
          termRef.current?.paste(snippet); termRef.current?.focus();
        }}>填入终端</button>
      </div>}

      {/* Terminal Viewport or Architectural Empty State */}
      <div className="relative min-h-0 flex-1 overflow-hidden">
        {searchOpen && activeTerminal && (
          <div
            className="absolute right-2 top-2 z-10 flex max-w-[calc(100%-1rem)] items-center gap-2 rounded-md border bg-[var(--bg-surface)] p-2 text-xs text-[var(--text-primary)] shadow"
            onKeyDown={(event) => {
              event.stopPropagation();
              if (event.nativeEvent.isComposing) return;
              if (event.key === "Escape") {
                event.preventDefault();
                closeSearch();
              }
            }}
          >
            <input
              ref={searchInput}
              className="min-w-0 rounded bg-[var(--bg-code)] px-2 py-1"
              placeholder="搜索终端"
              aria-label="搜索终端内容"
              value={query}
              onChange={(event) => {
                const value = event.target.value;
                setQuery(value);
                if (!value) termRef.current?.clearSelection();
                setFound(!value || !!searchRef.current?.findNext(value, { incremental: true }));
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.nativeEvent.isComposing) {
                  event.preventDefault();
                  find(event.shiftKey);
                }
              }}
            />
            {!found && <span className="shrink-0">无匹配</span>}
            <button type="button" aria-label="上一个匹配" onClick={() => find(true)}><ArrowUp size={15} /></button>
            <button type="button" aria-label="下一个匹配" onClick={() => find(false)}><ArrowDown size={15} /></button>
            <button type="button" aria-label="关闭搜索" onClick={closeSearch}><X size={15} /></button>
          </div>
        )}
        {activeTerminal ? (
          <div
            ref={containerRef}
            className="praxis-xterm-host h-full w-full overflow-hidden"
            onPointerDown={() => claimSizeRef.current?.()}
            onFocus={handleTerminalFocus}
            onBlur={handleTerminalBlur}
            onClick={() => termRef.current?.focus()}
          />
        ) : (
          <div className="praxis-studio-canvas flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
            <div
              className="flex h-10 w-10 items-center justify-center rounded-xl border"
              style={{
                background: "var(--bg-surface)",
                borderColor: "var(--border-default)",
                color: "var(--accent)",
              }}
            >
              <TerminalIcon size={18} />
            </div>
            <div className="space-y-1">
              <div className="text-xs font-semibold" style={{ color: "var(--text-primary)" }}>
                {loading || spawning
                  ? "正在准备 PTY 终端..."
                  : isStandalone
                    ? "该独立终端已退出或不可用"
                    : !workspace
                      ? "尚未选择工作区"
                      : "当前工作区暂无活动终端"}
              </div>
              {workspace && (
                <div className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                  {workspace}
                </div>
              )}
              {error && (
                <div className="text-[11px]" style={{ color: "var(--danger)" }}>
                  {error}
                </div>
              )}
            </div>
            {isStandalone ? (
              <div className="flex flex-wrap items-center justify-center gap-2">
                <button
                  type="button"
                  disabled={spawning || !workspace}
                  onClick={() => void restartStandaloneTerminal()}
                  className="inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  style={{
                    background: "var(--signal-soft)",
                    borderColor: "var(--signal-border)",
                    color: "var(--signal)",
                  }}
                >
                  <RotateCcw size={13} className={spawning ? "animate-spin" : ""} />
                  <span>重启同工作区终端</span>
                </button>
                {onStandaloneClosed && standaloneTerminalId && (
                  <button
                    type="button"
                    onClick={() => onStandaloneClosed(standaloneTerminalId)}
                    className="inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-xs font-medium hover:bg-[var(--bg-hover)]"
                    style={{
                      background: "var(--bg-surface)",
                      borderColor: "var(--border-default)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    <X size={13} />
                    <span>关闭标签页</span>
                  </button>
                )}
              </div>
            ) : (
              <button
                type="button"
                disabled={spawning || (!workspace && !sessionId)}
                onClick={() => void createTerminal()}
                className="inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{
                  background: "var(--accent-soft)",
                  borderColor: "var(--accent-border)",
                  color: "var(--accent)",
                }}
              >
                <Plus size={13} />
                <span>新建终端</span>
              </button>
            )}
          </div>
        )}
      </div>

      {/* Termius-style Mobile Terminal Keybar */}
      {activeTerminal && showKeybar && (
        <div className="shrink-0" onPointerDownCapture={() => claimSizeRef.current?.()}>
          <TerminalKeybar
            ctrlState={ctrlState}
            altState={altState}
            onCtrlStateChange={updateCtrlState}
            onAltStateChange={updateAltState}
            onSendData={(data) => writeToPtyRef.current?.(data)}
            onRestoreFocus={() => termRef.current?.focus()}
          />
        </div>
      )}
    </section>
  );
};

export default TerminalPanel;
