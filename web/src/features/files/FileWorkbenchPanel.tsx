import React, { Suspense, lazy, useEffect, useMemo, useRef, useState } from "react";
import CodeMirror, { type ReactCodeMirrorRef } from "@uiw/react-codemirror";
import { oneDark } from "@codemirror/theme-one-dark";
import { javascript } from "@codemirror/lang-javascript";
import { python } from "@codemirror/lang-python";
import { rust } from "@codemirror/lang-rust";
import { json as jsonLang } from "@codemirror/lang-json";
import { markdown as mdLang } from "@codemirror/lang-markdown";
import { css as cssLang } from "@codemirror/lang-css";
import { html as htmlLang } from "@codemirror/lang-html";
import { createTwoFilesPatch } from "diff";
import {
  AlertTriangle,
  AtSign,
  Braces,
  ChevronDown,
  Code2,
  Columns2,
  Eye,
  FilePlus2,
  FileText,
  FolderOpen,
  List,
  Maximize2,
  Minimize2,
  Radio,
  RefreshCw,
  Save,
  Search,
  Table2,
  X,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { rpc, RpcError, newClientMsgId } from "../../rpc/client";
import { rawWorkspaceFileUrl } from "../../rpc/auth";
import { useAppStore } from "../../stores/app";
import { RichMarkdown } from "../../components/RichMarkdown";
import { DiffViewer } from "../../components/DiffViewer";
import { JsonTreeViewer } from "./JsonTreeViewer";

const CsvTableWorkbench = lazy(() => import("./CsvTableWorkbench"));

function decodeBase64Utf8(b64: string): { ok: true; text: string } | { ok: false } {
  try {
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    return { ok: true, text };
  } catch {
    return { ok: false };
  }
}

function encodeUtf8Base64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

function langExtensions(path: string) {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  switch (ext) {
    case "rs":
      return [rust()];
    case "ts":
    case "tsx":
      return [javascript({ jsx: true, typescript: true })];
    case "js":
    case "jsx":
    case "mjs":
      return [javascript({ jsx: true })];
    case "py":
      return [python()];
    case "json":
      return [jsonLang()];
    case "md":
    case "markdown":
    case "mdx":
      return [mdLang()];
    case "css":
      return [cssLang()];
    case "html":
    case "htm":
    case "svg":
      return [htmlLang()];
    default:
      return [];
  }
}

function isRasterImagePath(path: string): boolean {
  return /\.(png|jpe?g|gif|webp)$/i.test(path);
}
function isSvgPath(path: string): boolean {
  return /\.svg$/i.test(path);
}
function isMarkdownPath(path: string): boolean {
  return /\.(md|markdown|mdx)$/i.test(path);
}
function isCsvPath(path: string): boolean {
  return /\.(csv|tsv)$/i.test(path);
}
function isJsonPath(path: string): boolean {
  return /\.json$/i.test(path);
}
function isLogPath(path: string): boolean {
  return /\.log$/i.test(path);
}

type FileViewMode = "preview" | "split" | "source" | "table" | "tree";

interface OpenFileTab {
  path: string;
  revision: string | null;
  savedContent: string;
  content: string;
  isBinary: boolean;
  mode: FileViewMode;
  imgZoom: number;
  logFilter: string;
  logFollow: boolean;
  conflictDiskContent: string | null;
  conflictDiskRev: string | null;
  pendingLine: number | null;
}

function defaultModeForPath(path: string, requested?: "preview" | "source" | "table"): FileViewMode {
  if (requested === "source") return "source";
  if (requested === "table" && isCsvPath(path)) return "table";
  if (isCsvPath(path)) return "table";
  if (isJsonPath(path)) return "tree";
  if (isMarkdownPath(path) || isSvgPath(path) || isRasterImagePath(path)) return "preview";
  return "source";
}

function extractMarkdownHeadings(content: string): Array<{ level: number; text: string; line: number }> {
  const headings: Array<{ level: number; text: string; line: number }> = [];
  const lines = content.split("\n");
  let inFence = false;
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    if (/^\s*(```|~~~)/.test(l)) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    const m = /^(#{1,4})\s+(.+?)\s*#*$/.exec(l);
    if (m) headings.push({ level: m[1].length, text: m[2], line: i + 1 });
  }
  return headings;
}

// Preserve open file tabs & dirty buffers per workspace when toggling Drawer <-> Full-Screen Studio
const workspaceTabCache = new Map<string, { tabs: OpenFileTab[]; activePath: string | null }>();

export const FileWorkbenchPanel: React.FC<{
  sessionId: string;
  workspace: string;
  fullScreen?: boolean;
  onToggleFullScreen?: () => void;
}> = ({ sessionId, workspace, fullScreen = false, onToggleFullScreen }) => {
  const theme = useAppStore((s) => s.theme);
  const openFileTarget = useAppStore((s) => s.openFileTarget);
  const clearOpenFileTarget = useAppStore((s) => s.clearOpenFileTarget);
  const appendToDraft = useAppStore((s) => s.appendToDraft);
  const setBtwOpen = useAppStore((s) => s.setBtwOpen);
  const setBtwDraft = useAppStore((s) => s.setBtwDraft);
  const selectSession = useAppStore((s) => s.selectSession);
  const openRightTab = useAppStore((s) => s.openRightTab);
  const pushToast = useAppStore((s) => s.pushToast);

  const cached = workspaceTabCache.get(workspace);
  const [prefix, setPrefix] = useState("");
  const [entries, setEntries] = useState<string[]>([]);
  const [showBrowser, setShowBrowser] = useState(!cached?.activePath);
  const [treePinned, setTreePinned] = useState(true);
  const [tabs, setTabs] = useState<OpenFileTab[]>(() => cached?.tabs ?? []);
  const [activePath, setActivePath] = useState<string | null>(() => cached?.activePath ?? null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [showToc, setShowToc] = useState(false);
  const [handoffMenuOpen, setHandoffMenuOpen] = useState(false);
  const [saveAsOpen, setSaveAsOpen] = useState(false);
  const [saveAsPath, setSaveAsPath] = useState("");
  const [confirmRefreshPath, setConfirmRefreshPath] = useState<string | null>(null);
  const [confirmClosePath, setConfirmClosePath] = useState<string | null>(null);
  const handoffMenuRef = useRef<HTMLDivElement | null>(null);
  const tabsRef = useRef<OpenFileTab[]>(tabs);
  tabsRef.current = tabs;

  // Close Handoff menu on click-outside and Escape
  useEffect(() => {
    if (!handoffMenuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (handoffMenuRef.current && !handoffMenuRef.current.contains(e.target as Node)) {
        setHandoffMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setHandoffMenuOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [handoffMenuOpen]);

  // Auto-reset two-click refresh confirmation after 4s or tab switch
  useEffect(() => {
    if (!confirmRefreshPath) return;
    if (confirmRefreshPath !== activePath) {
      setConfirmRefreshPath(null);
      return;
    }
    const t = setTimeout(() => setConfirmRefreshPath(null), 4000);
    return () => clearTimeout(t);
  }, [confirmRefreshPath, activePath]);

  // Sync open tabs to workspace cache so drawer <-> full-screen preserves all tabs and dirty edits
  useEffect(() => {
    if (workspace) {
      workspaceTabCache.set(workspace, { tabs, activePath });
    }
  }, [workspace, tabs, activePath]);

  const cmRef = useRef<ReactCodeMirrorRef | null>(null);
  const activeTab = useMemo(
    () => tabs.find((t) => t.path === activePath) ?? null,
    [tabs, activePath],
  );
  const dirty = Boolean(activeTab && !activeTab.isBinary && activeTab.content !== activeTab.savedContent);

  const patchActiveTab = (patch: Partial<OpenFileTab>) => {
    if (!activePath) return;
    setTabs((prev) => prev.map((t) => (t.path === activePath ? { ...t, ...patch } : t)));
  };

  // Query workspace files
  useEffect(() => {
    if (!workspace) return;
    let cancelled = false;
    const t = setTimeout(() => {
      void rpc
        .call("workspace/complete", { workspace, prefix, recursive: true })
        .then((res) => {
          if (!cancelled) setEntries(res.entries.slice(0, 160));
        })
        .catch(() => {
          if (!cancelled) setEntries([]);
        });
    }, 120);
    return () => {
      cancelled = true;
      clearTimeout(t);
    };
  }, [workspace, prefix]);

  const loadFile = async (
    relPath: string,
    requestedMode?: "preview" | "source" | "table",
    line?: number | null,
  ) => {
    setLoading(true);
    try {
      const res = await rpc.call("workspace/fileRead", { workspace, path: relPath });
      const raster = isRasterImagePath(relPath);
      let isBinary = raster;
      let text = "";
      if (!raster) {
        const decoded = decodeBase64Utf8(res.bytes_base64 ?? "");
        if (decoded.ok) text = decoded.text;
        else isBinary = true;
      }
      const nextTab: OpenFileTab = {
        path: relPath,
        revision: res.revision,
        savedContent: text,
        content: text,
        isBinary,
        mode: isBinary ? "preview" : defaultModeForPath(relPath, requestedMode),
        imgZoom: 100,
        logFilter: "",
        logFollow: false,
        conflictDiskContent: null,
        conflictDiskRev: null,
        pendingLine: line ?? null,
      };
      setTabs((prev) => {
        const exists = prev.some((t) => t.path === relPath);
        return exists ? prev.map((t) => (t.path === relPath ? nextTab : t)) : [...prev, nextTab];
      });
      setActivePath(relPath);
      setShowBrowser(false);
    } catch (err) {
      pushToast("error", `读取文件失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setLoading(false);
    }
  };

  const openOrActivateFile = (
    relPath: string,
    requestedMode?: "preview" | "source" | "table",
    line?: number | null,
  ) => {
    const existing = tabsRef.current.find((t) => t.path === relPath);
    if (existing && !existing.isBinary && existing.content !== existing.savedContent) {
      setActivePath(relPath);
      setShowBrowser(false);
      if (requestedMode || line) {
        setTabs((prev) =>
          prev.map((t) =>
            t.path === relPath
              ? {
                  ...t,
                  mode: requestedMode ? defaultModeForPath(relPath, requestedMode) : t.mode,
                  pendingLine: line ?? t.pendingLine,
                }
              : t,
          ),
        );
      }
      return;
    }
    void loadFile(relPath, requestedMode, line);
  };

  // Honor external openWorkspaceFile triggers (from /open, diff, timeline links)
  useEffect(() => {
    if (!openFileTarget) return;
    if (openFileTarget.workspace === workspace || !workspace) {
      const target = openFileTarget;
      clearOpenFileTarget();
      openOrActivateFile(target.path, target.mode, target.line);
    }
  }, [openFileTarget?.nonce]);

  // Honor pendingLine jump in CodeMirror once source editor mounts
  useEffect(() => {
    if (!activeTab?.pendingLine) return;
    if (activeTab.mode !== "source" && activeTab.mode !== "split") return;
    const view = cmRef.current?.view;
    if (!view) return;
    const targetLine = Math.max(1, Math.min(activeTab.pendingLine, view.state.doc.lines));
    const pos = view.state.doc.line(targetLine).from;
    view.dispatch({
      selection: { anchor: pos },
      scrollIntoView: true,
    });
    patchActiveTab({ pendingLine: null });
  }, [activeTab?.pendingLine, activeTab?.mode, activeTab?.path]);

  // Log follow mode auto-refresh
  useEffect(() => {
    if (!activeTab || !activeTab.logFollow || !isLogPath(activeTab.path)) return;
    const path = activeTab.path;
    const timer = setInterval(() => {
      void rpc
        .call("workspace/fileRead", { workspace, path })
        .then((res) => {
          const decoded = decodeBase64Utf8(res.bytes_base64 ?? "");
          if (!decoded.ok) return;
          setTabs((prev) =>
            prev.map((t) =>
              t.path === path && t.content === t.savedContent
                ? { ...t, revision: res.revision, content: decoded.text, savedContent: decoded.text }
                : t,
            ),
          );
        })
        .catch(() => {});
    }, 1500);
    return () => clearInterval(timer);
  }, [activeTab?.path, activeTab?.logFollow, workspace]);

  const saveFile = async (forceOverwrite = false) => {
    if (!activeTab || activeTab.isBinary) return;
    setSaving(true);
    try {
      const expected = forceOverwrite ? activeTab.conflictDiskRev : activeTab.revision;
      const res = await rpc.call("workspace/fileWrite", {
        workspace,
        path: activeTab.path,
        expected_revision: expected,
        bytes_base64: encodeUtf8Base64(activeTab.content),
      });
      patchActiveTab({
        revision: res.revision,
        savedContent: activeTab.content,
        conflictDiskContent: null,
        conflictDiskRev: null,
      });
      setConfirmRefreshPath(null);
      setConfirmClosePath((cur) => (cur === activeTab.path ? null : cur));
      pushToast("ok", `已保存 ${activeTab.path}`);
    } catch (err) {
      if (err instanceof RpcError && err.dataCode === "conflict") {
        // Fetch disk copy so user can inspect real diff before overwriting
        try {
          const latest = await rpc.call("workspace/fileRead", { workspace, path: activeTab.path });
          const decoded = decodeBase64Utf8(latest.bytes_base64 ?? "");
          patchActiveTab({
            conflictDiskContent: decoded.ok ? decoded.text : "(二进制内容)",
            conflictDiskRev: latest.revision,
          });
        } catch {
          patchActiveTab({ conflictDiskContent: "(无法读取磁盘版本)", conflictDiskRev: null });
        }
        pushToast("warn", "文件已在磁盘上变更，请查看下方对比后选择覆盖、重载或另存为");
      } else {
        pushToast("error", `保存失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    } finally {
      setSaving(false);
    }
  };

  const commitSaveAs = async () => {
    if (!activeTab || !saveAsPath.trim()) return;
    const nextPath = saveAsPath.trim();
    setSaving(true);
    try {
      const res = await rpc.call("workspace/fileWrite", {
        workspace,
        path: nextPath,
        expected_revision: null,
        bytes_base64: encodeUtf8Base64(activeTab.content),
      });
      setSaveAsOpen(false);
      setSaveAsPath("");
      pushToast("ok", `已另存为 ${nextPath}`);
      const newTab: OpenFileTab = {
        ...activeTab,
        path: nextPath,
        revision: res.revision,
        savedContent: activeTab.content,
        conflictDiskContent: null,
        conflictDiskRev: null,
      };
      setTabs((prev) => [...prev.filter((t) => t.path !== nextPath), newTab]);
      setActivePath(nextPath);
    } catch (err) {
      pushToast("error", `另存为失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setSaving(false);
    }
  };

  const performCloseTab = (path: string) => {
    const next = tabs.filter((t) => t.path !== path);
    setTabs(next);
    setConfirmClosePath((cur) => (cur === path ? null : cur));
    setConfirmRefreshPath((cur) => (cur === path ? null : cur));
    if (activePath === path) {
      setActivePath(next[next.length - 1]?.path ?? null);
      if (next.length === 0) setShowBrowser(true);
    }
  };

  const closeFileTab = (path: string) => {
    const target = tabs.find((t) => t.path === path);
    if (target && !target.isBinary && target.content !== target.savedContent) {
      if (confirmClosePath === path) {
        performCloseTab(path);
      } else {
        setConfirmClosePath(path);
      }
      return;
    }
    performCloseTab(path);
  };

  const toggleMdCheckbox = (targetIdx: number) => {
    if (!activeTab) return;
    let seen = 0;
    const lines = activeTab.content.split("\n");
    let inFence = false;
    const updated = lines.map((line) => {
      if (/^\s*(```|~~~)/.test(line)) {
        inFence = !inFence;
        return line;
      }
      if (!inFence) {
        const m = /^(\s*[-*+]\s+\[)([ xX])(\])/.exec(line);
        if (m) {
          if (seen === targetIdx) {
            seen++;
            const nextMark = m[2] === " " ? "x" : " ";
            return `${m[1]}${nextMark}${m[3]}${line.slice(m[0].length)}`;
          }
          seen++;
        }
      }
      return line;
    });
    patchActiveTab({ content: updated.join("\n") });
  };

  const runFileHandoff = async (
    target: "draft" | "btw" | "new-analyze" | "new-clean" | "new-python" | "handoff-bundle",
  ) => {
    setHandoffMenuOpen(false);
    if (!activeTab) return;
    const revShort = activeTab.revision ? ` (rev ${activeTab.revision.slice(0, 8)})` : "";
    const refStr = `@${activeTab.path}${revShort}`;

    if (target === "draft") {
      appendToDraft(sessionId, refStr);
      pushToast("ok", `已将 ${refStr} 加入输入框草稿`);
      return;
    }
    if (target === "btw") {
      setBtwOpen(sessionId, true);
      setBtwDraft(sessionId, `结合 ${refStr} 帮我说明：`);
      pushToast("ok", "已填入 BTW 旁路追问输入框");
      return;
    }
    if (target === "handoff-bundle") {
      try {
        const res = await rpc.call("session/handoff", {
          session_id: sessionId,
          format: "bundle",
          files: [activeTab.path],
        });
        await navigator.clipboard.writeText(res.prompt).catch(() => {});
        openRightTab("web");
        pushToast("ok", `已附带 ${activeTab.path} 生成交接包 ${res.handoff_id.slice(0, 8)}（已复制）`);
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      }
      return;
    }
    // Create a new session with a tailored prompt
    const promptMap = {
      "new-analyze": `请阅读并分析 ${refStr}，总结核心结构与潜在问题。`,
      "new-clean": `请检查并清洗数据文件 ${refStr}（处理缺失值、异常格式与重复项），先给出清洗方案。`,
      "new-python": `请基于 ${refStr} 编写可复用的 Python 分析与可视化脚本，并运行验证结果。`,
    };
    try {
      const created = await rpc.call("session/create", { workspace });
      selectSession(created.session_id);
      await rpc.call("turn/start", {
        workspace,
        session_id: created.session_id,
        turn: { message: promptMap[target] },
        client_msg_id: newClientMsgId(),
      });
      pushToast("ok", "已在新会话中启动文件分析");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const mdHeadings = useMemo(
    () => (activeTab && isMarkdownPath(activeTab.path) ? extractMarkdownHeadings(activeTab.content) : []),
    [activeTab?.path, activeTab?.content],
  );

  const conflictPatch = useMemo(() => {
    if (!activeTab?.conflictDiskContent) return null;
    return createTwoFilesPatch(
      `${activeTab.path} (磁盘版)`,
      `${activeTab.path} (本地编辑)`,
      activeTab.conflictDiskContent,
      activeTab.content,
    );
  }, [activeTab?.path, activeTab?.conflictDiskContent, activeTab?.content]);

  const filteredLogInfo = useMemo(() => {
    if (!activeTab || !isLogPath(activeTab.path) || !activeTab.logFilter.trim()) {
      return null;
    }
    const q = activeTab.logFilter.trim().toLowerCase();
    const lines = activeTab.content.split("\n");
    const matched = lines.filter((l) => l.toLowerCase().includes(q));
    return { text: matched.join("\n"), count: matched.length, total: lines.length };
  }, [activeTab?.path, activeTab?.logFilter, activeTab?.content]);

  return (
    <div className="flex h-full flex-col text-xs">
      {/* Multi-file tab bar + finder toggle + full-screen toggle */}
      <div
        className="flex items-center gap-1.5 border-b px-2.5 py-1.5"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
      >
        <button
          type="button"
          onClick={() => (fullScreen ? setTreePinned((v) => !v) : setShowBrowser((v) => !v))}
          className="inline-flex shrink-0 items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
          style={{
            borderColor: (fullScreen ? treePinned : showBrowser) ? "var(--accent)" : "var(--border-subtle)",
            background: (fullScreen ? treePinned : showBrowser) ? "var(--accent-soft)" : "transparent",
            color: (fullScreen ? treePinned : showBrowser) ? "var(--accent)" : "var(--text-secondary)",
          }}
          title="切换工作区文件树"
        >
          <FolderOpen size={12} />
          <span>目录</span>
        </button>

        <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
          {tabs.map((t) => {
            const isAct = t.path === activePath && (fullScreen || !showBrowser);
            const isDirty = !t.isBinary && t.content !== t.savedContent;
            const shortName = t.path.split("/").pop() || t.path;
            return (
              <div
                key={t.path}
                className={`flex max-w-[180px] shrink-0 items-center gap-1 rounded border px-2 py-0.5 ${isAct ? "praxis-tab-active" : ""}`}
                style={{
                  borderColor: isAct ? "var(--border-strong)" : "transparent",
                  background: isAct ? "var(--bg-canvas)" : "transparent",
                }}
              >
                <button
                  type="button"
                  onClick={() => {
                    setActivePath(t.path);
                    setShowBrowser(false);
                  }}
                  className="mono flex min-w-0 items-center gap-1 truncate text-[11px]"
                  title={t.path}
                >
                  {isDirty && (
                    <span
                      className="inline-block h-1.5 w-1.5 shrink-0 rounded-full"
                      style={{ background: "var(--signal)" }}
                    />
                  )}
                  <span className="truncate">{shortName}</span>
                </button>
                <button
                  type="button"
                  onClick={() => closeFileTab(t.path)}
                  className="rounded p-0.5 opacity-60 hover:bg-[var(--bg-hover)] hover:opacity-100"
                  aria-label={`关闭 ${shortName}`}
                >
                  <X size={10} />
                </button>
              </div>
            );
          })}
        </div>

        {onToggleFullScreen && (
          <button
            type="button"
            onClick={onToggleFullScreen}
            className="inline-flex shrink-0 items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: fullScreen ? "var(--signal)" : "var(--border-subtle)",
              background: fullScreen ? "var(--signal-soft)" : "transparent",
              color: fullScreen ? "var(--signal)" : "var(--text-secondary)",
            }}
            title={fullScreen ? "退出全屏，回到侧栏" : "全屏展开文件工作台 (Cmd/Ctrl+Shift+M)"}
            aria-label={fullScreen ? "退出文件全屏" : "全屏打开文件"}
          >
            {fullScreen ? <Minimize2 size={12} /> : <Maximize2 size={12} />}
            <span>{fullScreen ? "退出全屏" : "全屏"}</span>
          </button>
        )}
      </div>

      {/* Inline close-dirty-tab confirmation banner */}
      {confirmClosePath && (
        <div
          className="flex flex-wrap items-center justify-between gap-2 border-b px-2.5 py-1.5 text-xs"
          style={{
            borderColor: "var(--warn)",
            background: "var(--warn-soft)",
            color: "var(--warn)",
          }}
        >
          <span className="truncate">
            文件 <span className="mono font-medium">{confirmClosePath}</span> 有未保存修改，确定放弃修改并关闭？
          </span>
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              onClick={() => setConfirmClosePath(null)}
              className="rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
              style={{
                borderColor: "var(--border-default)",
                background: "var(--bg-surface)",
                color: "var(--text-primary)",
              }}
            >
              取消
            </button>
            <button
              type="button"
              onClick={() => performCloseTab(confirmClosePath)}
              className="rounded px-2 py-0.5 font-medium"
              style={{ background: "var(--danger)", color: "#fff" }}
            >
              放弃并关闭
            </button>
          </div>
        </div>
      )}

      {/* Body wrapper: side-by-side persistent file tree in fullScreen mode */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {fullScreen && treePinned && (
          <div
            className="flex w-64 shrink-0 flex-col border-r p-2.5"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
          >
            <div className="relative mb-2">
              <Search
                size={13}
                className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                value={prefix}
                onChange={(e) => setPrefix(e.target.value)}
                placeholder="搜索工作区文件..."
                className="w-full rounded border py-1.5 pl-8 pr-2 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
            </div>
            <div className="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
              {entries.map((entry) => {
                const isSelected = entry === activePath;
                return (
                  <button
                    key={entry}
                    type="button"
                    onClick={() => {
                      if (entry.endsWith("/")) setPrefix(entry);
                      else openOrActivateFile(entry);
                    }}
                    className="mono flex w-full items-center gap-1.5 rounded px-2 py-1 text-left text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{
                      background: isSelected ? "var(--bg-active)" : "transparent",
                      color: isSelected ? "var(--text-primary)" : "var(--text-secondary)",
                    }}
                  >
                    <FileText size={12} style={{ color: isSelected ? "var(--signal)" : "var(--text-muted)" }} />
                    <span className="truncate">{entry}</span>
                  </button>
                );
              })}
            </div>
          </div>
        )}

      {/* File browser overlay/panel (drawer mode only) */}
      {!fullScreen && showBrowser ? (
        <div className="flex min-h-0 flex-1 flex-col p-2.5">
          <div className="relative mb-2">
            <Search
              size={13}
              className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
              style={{ color: "var(--text-muted)" }}
            />
            <input
              value={prefix}
              onChange={(e) => setPrefix(e.target.value)}
              placeholder="模糊搜索工作区文件..."
              className="w-full rounded border py-1.5 pl-8 pr-2 text-xs"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
            />
          </div>
          <div className="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
            {entries.map((entry) => (
              <button
                key={entry}
                type="button"
                onClick={() => {
                  if (entry.endsWith("/")) setPrefix(entry);
                  else openOrActivateFile(entry);
                }}
                className="mono flex w-full items-center gap-1.5 rounded px-2 py-1 text-left text-[11px] hover:bg-[var(--bg-hover)]"
              >
                <FileText size={12} style={{ color: "var(--text-muted)" }} />
                <span className="truncate">{entry}</span>
              </button>
            ))}
          </div>
        </div>
      ) : activeTab ? (
        <div className="flex min-h-0 flex-1 flex-col">
          {/* Active file toolbar */}
          <div
            className="flex flex-wrap items-center justify-between gap-1.5 border-b px-2.5 py-1.5"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
          >
            <div className="flex min-w-0 items-center gap-1.5">
              <span className="mono truncate font-medium" title={activeTab.path}>
                {activeTab.path}
              </span>
              {dirty && (
                <span
                  className="rounded px-1 text-[10px]"
                  style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                >
                  未保存
                </span>
              )}
            </div>

            <div className="flex flex-wrap items-center gap-1">
              {/* Format-specific view toggles */}
              {isMarkdownPath(activeTab.path) && (
                <>
                  {(
                    [
                      ["preview", "预览", <Eye key="p" size={11} />],
                      ["split", "分屏", <Columns2 key="sp" size={11} />],
                      ["source", "源码", <Code2 key="s" size={11} />],
                    ] as const
                  ).map(([m, label, icon]) => (
                    <button
                      key={m}
                      type="button"
                      onClick={() => patchActiveTab({ mode: m })}
                      className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5"
                      style={{
                        borderColor: activeTab.mode === m ? "var(--accent)" : "var(--border-subtle)",
                        background: activeTab.mode === m ? "var(--accent-soft)" : "transparent",
                        color: activeTab.mode === m ? "var(--accent)" : "var(--text-secondary)",
                      }}
                    >
                      {icon}
                      <span>{label}</span>
                    </button>
                  ))}
                  {mdHeadings.length > 0 && (
                    <button
                      type="button"
                      onClick={() => setShowToc((v) => !v)}
                      className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: showToc ? "var(--signal)" : "var(--border-subtle)",
                        color: showToc ? "var(--signal)" : "var(--text-secondary)",
                      }}
                      title="切换目录大纲 (TOC)"
                    >
                      <List size={11} />
                      <span>目录</span>
                    </button>
                  )}
                </>
              )}

              {isCsvPath(activeTab.path) && (
                <button
                  type="button"
                  onClick={() =>
                    patchActiveTab({ mode: activeTab.mode === "table" ? "source" : "table" })
                  }
                  className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  {activeTab.mode === "table" ? <Code2 size={11} /> : <Table2 size={11} />}
                  <span>{activeTab.mode === "table" ? "源码" : "表格/图表"}</span>
                </button>
              )}

              {isJsonPath(activeTab.path) && (
                <button
                  type="button"
                  onClick={() =>
                    patchActiveTab({ mode: activeTab.mode === "tree" ? "source" : "tree" })
                  }
                  className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  {activeTab.mode === "tree" ? <Code2 size={11} /> : <Braces size={11} />}
                  <span>{activeTab.mode === "tree" ? "源码" : "JSON树"}</span>
                </button>
              )}

              {isSvgPath(activeTab.path) && (
                <button
                  type="button"
                  onClick={() =>
                    patchActiveTab({ mode: activeTab.mode === "preview" ? "source" : "preview" })
                  }
                  className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  {activeTab.mode === "preview" ? <Code2 size={11} /> : <Eye size={11} />}
                  <span>{activeTab.mode === "preview" ? "SVG源码" : "矢量预览"}</span>
                </button>
              )}

              {/* 6-Target File Handoff dropdown */}
              <div ref={handoffMenuRef} className="relative">
                <button
                  type="button"
                  onClick={() => setHandoffMenuOpen((v) => !v)}
                  className="inline-flex items-center gap-0.5 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--accent)" }}
                  title="引用或交接此文件到会话"
                >
                  <AtSign size={11} />
                  <span>引用</span>
                  <ChevronDown size={10} />
                </button>
                {handoffMenuOpen && (
                  <div
                    className="praxis-animate-in absolute right-0 top-full z-30 mt-1 w-52 rounded-md border p-1 text-xs"
                    style={{
                      background: "var(--bg-surface)",
                      borderColor: "var(--border-strong)",
                      boxShadow: "var(--shadow-popover)",
                    }}
                  >
                    {(
                      [
                        ["draft", "插入引用到当前输入框"],
                        ["btw", "发送到 BTW 旁路提问"],
                        ["new-analyze", "新会话：深度分析此文件"],
                        ["new-clean", "新会话：清洗/整理数据"],
                        ["new-python", "新会话：编写 Python 分析脚本"],
                        ["handoff-bundle", "附带快照生成 Handoff 包"],
                      ] as const
                    ).map(([id, label]) => (
                      <button
                        key={id}
                        type="button"
                        onClick={() => void runFileHandoff(id)}
                        className="block w-full rounded px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                )}
              </div>

              <button
                type="button"
                onClick={() => {
                  const reloadMode =
                    activeTab.mode === "table"
                      ? "table"
                      : activeTab.mode === "source"
                        ? "source"
                        : "preview";
                  if (dirty && confirmRefreshPath !== activeTab.path) {
                    setConfirmRefreshPath(activeTab.path);
                    return;
                  }
                  setConfirmRefreshPath(null);
                  void loadFile(activeTab.path, reloadMode);
                }}
                className={
                  dirty && confirmRefreshPath === activeTab.path
                    ? "inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-medium"
                    : "rounded p-1 hover:bg-[var(--bg-hover)]"
                }
                style={
                  dirty && confirmRefreshPath === activeTab.path
                    ? {
                        borderColor: "var(--warn)",
                        background: "var(--warn-soft)",
                        color: "var(--warn)",
                      }
                    : undefined
                }
                title={
                  dirty && confirmRefreshPath === activeTab.path
                    ? "未保存修改将丢失，再点确认刷新"
                    : "重新读取磁盘文件"
                }
              >
                <RefreshCw size={12} />
                {dirty && confirmRefreshPath === activeTab.path && (
                  <span>未保存修改将丢失，再点确认刷新</span>
                )}
              </button>

              {!activeTab.isBinary && (
                <>
                  <button
                    type="button"
                    onClick={() => {
                      setSaveAsPath(activeTab.path);
                      setSaveAsOpen((v) => !v);
                    }}
                    className="rounded p-1 hover:bg-[var(--bg-hover)]"
                    title="另存为..."
                  >
                    <FilePlus2 size={12} />
                  </button>
                  <button
                    type="button"
                    disabled={!dirty || saving}
                    onClick={() => void saveFile(false)}
                    className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium disabled:opacity-40"
                    style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                  >
                    <Save size={11} />
                    <span>{saving ? "保存中" : "保存"}</span>
                  </button>
                </>
              )}
            </div>
          </div>

          {/* Save As bar */}
          {saveAsOpen && (
            <div
              className="flex items-center gap-1.5 border-b px-2.5 py-1.5"
              style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
            >
              <span className="shrink-0" style={{ color: "var(--text-muted)" }}>
                另存为:
              </span>
              <input
                autoFocus
                value={saveAsPath}
                onChange={(e) => setSaveAsPath(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void commitSaveAs();
                  if (e.key === "Escape") setSaveAsOpen(false);
                }}
                className="mono flex-1 rounded border px-2 py-0.5 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--accent)" }}
              />
              <button
                type="button"
                disabled={saving || !saveAsPath.trim()}
                onClick={() => void commitSaveAs()}
                className="rounded px-2 py-0.5 font-medium"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                确认
              </button>
            </div>
          )}

          {/* Conflict banner with real diff comparison */}
          {activeTab.conflictDiskContent !== null && (
            <div
              className="space-y-2 border-b p-2.5 text-xs"
              style={{
                borderColor: "var(--danger)",
                background: "var(--danger-soft)",
              }}
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="inline-flex items-center gap-1 font-medium" style={{ color: "var(--danger)" }}>
                  <AlertTriangle size={13} />
                  磁盘版本已变更（请对比后决定）
                </span>
                <div className="flex gap-1.5">
                  <button
                    type="button"
                    onClick={() => void loadFile(activeTab.path)}
                    className="rounded border px-2 py-0.5"
                    style={{
                      background: "var(--bg-surface)",
                      borderColor: "var(--border-default)",
                      color: "var(--text-primary)",
                    }}
                  >
                    采用磁盘版
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setSaveAsPath(`${activeTab.path}.local`);
                      setSaveAsOpen(true);
                    }}
                    className="rounded border px-2 py-0.5"
                    style={{
                      background: "var(--bg-surface)",
                      borderColor: "var(--border-default)",
                      color: "var(--text-primary)",
                    }}
                  >
                    另存为新文件
                  </button>
                  <button
                    type="button"
                    onClick={() => void saveFile(true)}
                    className="rounded px-2 py-0.5 font-medium"
                    style={{ background: "var(--danger)", color: "#fff" }}
                  >
                    强制覆盖磁盘
                  </button>
                </div>
              </div>
              {conflictPatch && <DiffViewer diff={conflictPatch} maxHeight="200px" title="磁盘版 vs 本地编辑" />}
            </div>
          )}

          {/* Markdown TOC strip */}
          {showToc && mdHeadings.length > 0 && isMarkdownPath(activeTab.path) && (
            <div
              className="max-h-36 overflow-y-auto border-b px-2.5 py-1.5"
              style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
            >
              {mdHeadings.map((h, i) => (
                <button
                  key={i}
                  type="button"
                  onClick={() => patchActiveTab({ mode: "source", pendingLine: h.line })}
                  className="block w-full truncate rounded px-1.5 py-0.5 text-left text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{ paddingLeft: `${(h.level - 1) * 12 + 6}px`, color: "var(--text-secondary)" }}
                >
                  {h.text}
                </button>
              ))}
            </div>
          )}

          {/* Main File Body */}
          <div className="min-h-0 flex-1 overflow-auto p-2.5">
            {loading ? (
              <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                读取中...
              </div>
            ) : isRasterImagePath(activeTab.path) || (isSvgPath(activeTab.path) && activeTab.mode === "preview") ? (
              <div className="space-y-2">
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    onClick={() => patchActiveTab({ imgZoom: Math.max(25, activeTab.imgZoom - 25) })}
                    className="rounded border p-1 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    <ZoomOut size={12} />
                  </button>
                  <button
                    type="button"
                    onClick={() => patchActiveTab({ imgZoom: 100 })}
                    className="tabular rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-subtle)" }}
                    title="重置为 100%"
                  >
                    {activeTab.imgZoom}%
                  </button>
                  <button
                    type="button"
                    onClick={() => patchActiveTab({ imgZoom: Math.min(300, activeTab.imgZoom + 25) })}
                    className="rounded border p-1 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    <ZoomIn size={12} />
                  </button>
                </div>
                <div className="overflow-auto rounded border p-3" style={{ borderColor: "var(--border-subtle)" }}>
                  <img
                    src={rawWorkspaceFileUrl(workspace, activeTab.path)}
                    alt={activeTab.path}
                    style={{ width: `${activeTab.imgZoom}%`, maxWidth: "none" }}
                  />
                </div>
              </div>
            ) : activeTab.isBinary ? (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                二进制文件暂不支持文本编辑，可直接下载查看。
                <div className="mt-2">
                  <a
                    href={rawWorkspaceFileUrl(workspace, activeTab.path)}
                    target="_blank"
                    rel="noreferrer"
                    className="underline"
                    style={{ color: "var(--accent)" }}
                  >
                    打开原始文件
                  </a>
                </div>
              </div>
            ) : activeTab.mode === "preview" && isMarkdownPath(activeTab.path) ? (
              <RichMarkdown
                content={activeTab.content}
                workspace={workspace}
                filePath={activeTab.path}
                onOpenWorkspaceLink={(rel) => openOrActivateFile(rel, "preview")}
                onToggleCheckbox={toggleMdCheckbox}
              />
            ) : activeTab.mode === "split" && isMarkdownPath(activeTab.path) ? (
              <div className="grid h-full min-h-0 grid-cols-1 gap-2 lg:grid-cols-2">
                <div className="min-h-0 overflow-hidden rounded border" style={{ borderColor: "var(--border-subtle)" }}>
                  <CodeMirror
                    ref={cmRef}
                    value={activeTab.content}
                    theme={theme === "dark" ? oneDark : "light"}
                    extensions={langExtensions(activeTab.path)}
                    onChange={(val) => patchActiveTab({ content: val })}
                    height="100%"
                    basicSetup={{ lineNumbers: true, foldGutter: true, highlightActiveLine: true }}
                  />
                </div>
                <div className="min-h-0 overflow-y-auto rounded border p-3" style={{ borderColor: "var(--border-subtle)" }}>
                  <RichMarkdown
                    content={activeTab.content}
                    workspace={workspace}
                    filePath={activeTab.path}
                    onOpenWorkspaceLink={(rel) => openOrActivateFile(rel, "preview")}
                    onToggleCheckbox={toggleMdCheckbox}
                  />
                </div>
              </div>
            ) : activeTab.mode === "table" && isCsvPath(activeTab.path) ? (
              <Suspense
                fallback={
                  <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                    加载表格与图表引擎中...
                  </div>
                }
              >
                <CsvTableWorkbench
                  key={activeTab.path}
                  content={activeTab.content}
                  isTsv={activeTab.path.toLowerCase().endsWith(".tsv")}
                  onChangeContent={(val) => patchActiveTab({ content: val })}
                />
              </Suspense>
            ) : activeTab.mode === "tree" && isJsonPath(activeTab.path) ? (
              <JsonTreeViewer key={activeTab.path} content={activeTab.content} />
            ) : (
              <div className="flex h-full flex-col gap-2">
                {isLogPath(activeTab.path) && (
                  <div className="flex items-center gap-1.5">
                    <input
                      value={activeTab.logFilter}
                      onChange={(e) => patchActiveTab({ logFilter: e.target.value })}
                      placeholder="过滤日志行（不修改原文件）..."
                      className="flex-1 rounded border px-2 py-1 text-xs"
                      style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                    />
                    {filteredLogInfo && (
                      <span className="tabular shrink-0 text-[11px]" style={{ color: "var(--text-muted)" }}>
                        {filteredLogInfo.count}/{filteredLogInfo.total}
                      </span>
                    )}
                    <button
                      type="button"
                      onClick={() => patchActiveTab({ logFollow: !activeTab.logFollow })}
                      className="inline-flex shrink-0 items-center gap-1 rounded border px-2 py-1 text-[11px]"
                      style={{
                        borderColor: activeTab.logFollow ? "var(--ok)" : "var(--border-default)",
                        background: activeTab.logFollow ? "var(--ok-soft)" : "transparent",
                        color: activeTab.logFollow ? "var(--ok)" : "var(--text-secondary)",
                      }}
                    >
                      <Radio size={11} />
                      <span>{activeTab.logFollow ? "追踪中" : "追踪"}</span>
                    </button>
                  </div>
                )}
                <div className="min-h-0 flex-1 overflow-hidden rounded border" style={{ borderColor: "var(--border-subtle)" }}>
                  <CodeMirror
                    ref={cmRef}
                    value={filteredLogInfo ? filteredLogInfo.text : activeTab.content}
                    readOnly={Boolean(filteredLogInfo)}
                    theme={theme === "dark" ? oneDark : "light"}
                    extensions={langExtensions(activeTab.path)}
                    onChange={(val) => {
                      if (!filteredLogInfo) patchActiveTab({ content: val });
                    }}
                    height="100%"
                    basicSetup={{
                      lineNumbers: true,
                      foldGutter: true,
                      highlightActiveLine: true,
                    }}
                  />
                </div>
              </div>
            )}
          </div>
        </div>
      ) : (
        <div className="praxis-studio-canvas flex flex-1 flex-col items-center justify-center p-6 text-center" style={{ color: "var(--text-muted)" }}>
          <FolderOpen size={28} className="mb-2 opacity-60" style={{ color: "var(--accent)" }} />
          <div className="text-sm font-medium" style={{ color: "var(--text-primary)" }}>
            文件工作台 · File Studio
          </div>
          <div className="mt-1 max-w-md text-xs">
            在左侧文件树选择文件，或输入 <code className="mono">/open &lt;路径&gt;</code> 打开；支持多标签、Markdown 左右分屏、CSV 可编辑表格与 Recharts 图表、JSON 树、SVG 矢量预览及冲突 Diff 对比。
          </div>
        </div>
      )}
      </div>
    </div>
  );
};
export default FileWorkbenchPanel;
