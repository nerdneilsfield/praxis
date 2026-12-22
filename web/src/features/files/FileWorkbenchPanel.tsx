import React, { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import CodeMirror, { type ReactCodeMirrorRef } from "@uiw/react-codemirror";
import { EditorView } from "@codemirror/view";
import { SearchQuery, search, setSearchQuery } from "@codemirror/search";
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
  ChevronRight,
  ChevronUp,
  Code2,
  Columns2,
  Download,
  ExternalLink,
  Eye,
  FilePlus2,
  FolderOpen,
  Info,
  List,
  Maximize2,
  Minimize2,
  Radio,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  ShieldCheck,
  Table2,
  Terminal,
  Volume2,
  WrapText,
  X,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { rpc, RpcError, newClientMsgId } from "../../rpc/client";
import { rawWorkspaceFileUrl } from "../../rpc/auth";
import { useAppStore } from "../../stores/app";
import { RichMarkdown } from "../../components/RichMarkdown";
import { DiffViewer } from "../../components/DiffViewer";
import { ZoomLightbox, useZoomPan } from "../../components/ZoomLightbox";
import { JsonTreeViewer } from "./JsonTreeViewer";
import { FileTree } from "./FileTree";
import { praxisCodeMirrorTheme } from "./cmTheme";
import { copyText } from "@/utils/clipboard";
import { isExternalWorkspacePath, normalizeWorkspacePath } from "../../utils/workspacePath";

const CsvTableWorkbench = lazy(() => import("./CsvTableWorkbench"));

const HTML_SCRIPTS_PREF_KEY = "praxis:html-preview-allow-scripts";
const OVERSIZED_PREVIEW_BYTES = 256 * 1024;

const KNOWN_BINARY_EXTS = new Set([
  "zip",
  "tar",
  "gz",
  "bz2",
  "xz",
  "7z",
  "rar",
  "exe",
  "dll",
  "so",
  "dylib",
  "a",
  "o",
  "bin",
  "dat",
  "wasm",
  "class",
  "pyc",
  "jar",
  "war",
  "sqlite",
  "db",
  "parquet",
  "arrow",
  "feather",
  "npy",
  "npz",
  "pt",
  "pth",
  "onnx",
  "safetensors",
  "woff",
  "woff2",
  "ttf",
  "otf",
  "eot",
  "ico",
  "psd",
  "ai",
  "sketch",
  "fig",
  "doc",
  "docx",
  "xls",
  "xlsx",
  "ppt",
  "pptx",
  "avi",
  "mkv",
  "mov",
  "m4v",
  "ogv",
  "mp4",
  "webm",
  "mp3",
  "wav",
  "ogg",
  "flac",
  "m4a",
  "aac",
  "opus",
  "pdf",
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "bmp",
  "tiff",
  "avif",
]);

const KNOWN_TEXT_OR_LOG_EXTS = new Set([
  "txt",
  "log",
  "md",
  "markdown",
  "mdx",
  "csv",
  "tsv",
  "json",
  "jsonc",
  "jsonl",
  "ndjson",
  "yaml",
  "yml",
  "toml",
  "ini",
  "cfg",
  "conf",
  "env",
  "xml",
  "html",
  "htm",
  "svg",
  "css",
  "scss",
  "less",
  "js",
  "jsx",
  "mjs",
  "cjs",
  "ts",
  "tsx",
  "rs",
  "py",
  "go",
  "java",
  "kt",
  "c",
  "cc",
  "cpp",
  "h",
  "hpp",
  "sh",
  "bash",
  "zsh",
  "sql",
  "rb",
  "php",
  "swift",
  "zig",
  "lua",
  "r",
  "tex",
  "typ",
  "diff",
  "patch",
  "lock",
  "out",
  "err",
]);

function pathExtension(path: string): string {
  const base = path.split("/").pop() ?? path;
  const dot = base.lastIndexOf(".");
  return dot >= 0 ? base.slice(dot + 1).toLowerCase() : "";
}

function base64ToBytes(b64: string): Uint8Array | null {
  try {
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return bytes;
  } catch {
    return null;
  }
}

type DecodedFileContent =
  | { kind: "utf8"; text: string }
  | { kind: "lossy"; text: string }
  | { kind: "binary" };

function decodeFileBytes(bytes: Uint8Array, path: string): DecodedFileContent {
  const ext = pathExtension(path);
  if (ext && KNOWN_BINARY_EXTS.has(ext)) {
    return { kind: "binary" };
  }

  const sampleLen = Math.min(bytes.length, 65536);
  let nulCount = 0;
  for (let i = 0; i < sampleLen; i++) {
    if (bytes[i] === 0) nulCount++;
  }
  const isTextExt = ext !== "" && KNOWN_TEXT_OR_LOG_EXTS.has(ext);
  if (isTextExt) {
    if (nulCount > 8 || (sampleLen > 0 && nulCount / sampleLen > 0.01)) {
      return { kind: "binary" };
    }
  } else if (nulCount > 0) {
    return { kind: "binary" };
  }

  try {
    const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    return { kind: "utf8", text };
  } catch {
    const text = new TextDecoder("utf-8", { fatal: false }).decode(bytes);
    return { kind: "lossy", text };
  }
}

function trimIncompleteTrailingUtf8(bytes: Uint8Array): Uint8Array {
  const len = bytes.length;
  if (len === 0) return bytes;
  let i = len - 1;
  let cont = 0;
  while (i > 0 && cont < 3 && (bytes[i] & 0xc0) === 0x80) {
    i--;
    cont++;
  }
  const lead = bytes[i];
  if ((lead & 0x80) === 0) return bytes;
  let expected = 0;
  if ((lead & 0xe0) === 0xc0 && lead >= 0xc2) expected = 2;
  else if ((lead & 0xf0) === 0xe0) expected = 3;
  else if ((lead & 0xf8) === 0xf0 && lead <= 0xf4) expected = 4;
  else return bytes;
  return len - i < expected ? bytes.subarray(0, i) : bytes;
}

function decodeBase64ForTab(b64: string, path: string): DecodedFileContent {
  const bytes = base64ToBytes(b64);
  if (!bytes) return { kind: "binary" };
  return decodeFileBytes(bytes, path);
}

function formatByteSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

function isRpcSizeLimitError(err: unknown): boolean {
  if (err instanceof RpcError && err.dataCode === "limit") return true;
  const msg = err instanceof Error ? err.message : String(err);
  return /\b(limit|too large|exceeds)\b/i.test(msg);
}

async function fetchRawPreviewChunk(
  workspace: string,
  path: string,
  maxBytes = OVERSIZED_PREVIEW_BYTES,
): Promise<{ bytes: Uint8Array; totalBytes: number | null; truncated: boolean }> {
  const res = await fetch(rawWorkspaceFileUrl(workspace, path), {
    credentials: "same-origin",
    headers: { Range: `bytes=0-${maxBytes - 1}` },
  });
  if (!res.ok) {
    const msg = await res.text().catch(() => "");
    throw new Error(msg || `HTTP ${res.status}`);
  }

  let totalBytes: number | null = null;
  const contentRange = res.headers.get("Content-Range");
  if (contentRange) {
    const m = /\/(\d+)\s*$/.exec(contentRange);
    if (m) totalBytes = Number(m[1]);
  } else if (res.status === 200) {
    const cl = res.headers.get("Content-Length");
    if (cl && /^\d+$/.test(cl)) totalBytes = Number(cl);
  }

  if (!res.body) {
    const buf = new Uint8Array(await res.arrayBuffer());
    const truncated = buf.length > maxBytes || (totalBytes !== null && totalBytes > maxBytes);
    return {
      bytes: buf.length > maxBytes ? buf.subarray(0, maxBytes) : buf,
      totalBytes,
      truncated,
    };
  }

  const reader = res.body.getReader();
  const chunks: Uint8Array[] = [];
  let received = 0;
  let hitLimit = false;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value || value.length === 0) continue;
      const remaining = maxBytes - received;
      if (value.length > remaining) {
        if (remaining > 0) {
          chunks.push(value.subarray(0, remaining));
          received += remaining;
        }
        hitLimit = true;
        await reader.cancel().catch(() => {});
        break;
      }
      chunks.push(value);
      received += value.length;
      if (received >= maxBytes && res.status === 206) {
        await reader.cancel().catch(() => {});
        break;
      }
    }
  } finally {
    reader.releaseLock();
  }

  const out = new Uint8Array(received);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.length;
  }
  const truncated =
    hitLimit ||
    (totalBytes !== null ? totalBytes > out.length : res.status === 206 && out.length >= maxBytes);
  return { bytes: out, totalBytes, truncated };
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
  return /\.(png|jpe?g|gif|webp|bmp|ico|avif)$/i.test(path);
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
function isHtmlPath(path: string): boolean {
  return /\.html?$/i.test(path);
}
function isPdfPath(path: string): boolean {
  return /\.pdf$/i.test(path);
}
function isAudioPath(path: string): boolean {
  return /\.(mp3|wav|ogg|m4a|flac|aac|opus)$/i.test(path);
}
function isVideoPath(path: string): boolean {
  return /\.(mp4|webm|mov|m4v|ogv)$/i.test(path);
}
function isDirectMediaPath(path: string): boolean {
  return isRasterImagePath(path) || isPdfPath(path) || isAudioPath(path) || isVideoPath(path);
}

type FileViewMode = "preview" | "split" | "source" | "table" | "tree";

interface OpenFileTab {
  path: string;
  revision: string | null;
  mediaReloadNonce?: number;
  savedContent: string;
  content: string;
  isBinary: boolean;
  isLossyUtf8: boolean;
  truncatedInfo: { previewBytes: number; totalBytes: number | null } | null;
  mode: FileViewMode;
  imgZoom: number;
  logFilter: string;
  logFollow: boolean;
  conflictDiskContent: string | null;
  conflictDiskRev: string | null;
  externalChangedRev: string | null;
  dismissedExternalRev: string | null;
  autoRefreshedAt: number | null;
  pendingLine: number | null;
}

function isTabReadOnly(tab: OpenFileTab): boolean {
  return (
    tab.isBinary ||
    tab.isLossyUtf8 ||
    Boolean(tab.truncatedInfo) ||
    isExternalWorkspacePath(tab.path)
  );
}

function defaultModeForPath(path: string, requested?: "preview" | "source" | "table"): FileViewMode {
  if (requested === "source") return "source";
  if (requested === "table" && isCsvPath(path)) return "table";
  if (isCsvPath(path)) return "table";
  if (isJsonPath(path)) return "tree";
  if (
    isMarkdownPath(path) ||
    isSvgPath(path) ||
    isRasterImagePath(path) ||
    isHtmlPath(path) ||
    isPdfPath(path) ||
    isAudioPath(path) ||
    isVideoPath(path)
  ) {
    return "preview";
  }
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

function resolveDesktopFilePath(workspace: string, filePath: string): string {
  if (
    filePath.startsWith("/") ||
    filePath === "~" ||
    filePath.startsWith("~/") ||
    /^[a-zA-Z]:[\\/]/.test(filePath)
  ) {
    return filePath;
  }
  const cleanWs = workspace.replace(/\/+$/, "");
  return cleanWs ? `${cleanWs}/${filePath}` : filePath;
}

// Preserve open file tabs & dirty buffers per workspace when toggling Drawer <-> Full-Screen Studio
const workspaceTabCache = new Map<string, { tabs: OpenFileTab[]; activePath: string | null }>();

const InlineImagePreview: React.FC<{
  src: string;
  downloadUrl: string;
  fileName: string;
  path: string;
  reloadNonce: number;
  hasError: boolean;
  onError: () => void;
}> = ({ src, downloadUrl, fileName, path, reloadNonce, hasError, onError }) => {
  const [fullscreen, setFullscreen] = useState(false);
  const {
    canvasRef,
    contentRef,
    isFit,
    minZoom,
    effectiveScale,
    zoomPercent,
    pan,
    dragging,
    resetToFit,
    setActualSize,
    stepZoom,
    canvasHandlers,
  } = useZoomPan({
    active: !hasError,
    resetKey: `${path}:${reloadNonce}`,
    padding: 32,
  });

  return (
    <div className="flex h-full min-h-[280px] flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
        <div className="flex flex-wrap items-center gap-1">
          <button
            type="button"
            onClick={() => stepZoom(-0.25)}
            disabled={effectiveScale <= minZoom + 0.001}
            className="rounded border p-1 hover:bg-[var(--bg-hover)] disabled:opacity-40"
            style={{ borderColor: "var(--border-default)" }}
            title="缩小 (-25%)"
            aria-label="缩小"
          >
            <ZoomOut size={12} />
          </button>
          <span
            className="mono tabular inline-flex min-w-[3rem] items-center justify-center rounded border px-1.5 py-0.5"
            style={{ borderColor: "var(--border-subtle)" }}
            title="滚轮缩放，拖拽平移，双击切换适配/150%"
          >
            {zoomPercent}%
          </span>
          <button
            type="button"
            onClick={() => stepZoom(0.25)}
            disabled={effectiveScale >= 4.999}
            className="rounded border p-1 hover:bg-[var(--bg-hover)] disabled:opacity-40"
            style={{ borderColor: "var(--border-default)" }}
            title="放大 (+25%)"
            aria-label="放大"
          >
            <ZoomIn size={12} />
          </button>
          <button
            type="button"
            onClick={setActualSize}
            className="rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: !isFit && Math.abs(effectiveScale - 1) < 0.01 ? "var(--accent)" : "var(--border-subtle)",
              background: !isFit && Math.abs(effectiveScale - 1) < 0.01 ? "var(--accent-soft)" : "transparent",
              color: !isFit && Math.abs(effectiveScale - 1) < 0.01 ? "var(--accent)" : "var(--text-secondary)",
            }}
            title="原始尺寸 (100%)"
          >
            100%
          </button>
          <button
            type="button"
            onClick={resetToFit}
            className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: isFit ? "var(--accent)" : "var(--border-subtle)",
              background: isFit ? "var(--accent-soft)" : "transparent",
              color: isFit ? "var(--accent)" : "var(--text-secondary)",
            }}
            title="适配窗口大小"
          >
            <RotateCcw size={11} />
            <span>适配</span>
          </button>
        </div>

        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => setFullscreen(true)}
            disabled={hasError}
            className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-40"
            style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
            title="全屏查看"
          >
            <Maximize2 size={11} />
            <span>全屏</span>
          </button>
          <a
            href={downloadUrl}
            download={fileName}
            className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
            title="下载原始图片"
          >
            <Download size={11} />
            <span>下载</span>
          </a>
        </div>
      </div>

      <div
        ref={canvasRef}
        {...canvasHandlers}
        className={`relative flex min-h-[240px] flex-1 items-center justify-center overflow-hidden rounded border touch-none select-none ${
          dragging ? "cursor-grabbing" : "cursor-grab"
        }`}
        style={{
          borderColor: "var(--border-subtle)",
          background: "var(--bg-canvas)",
        }}
      >
        {hasError ? (
          <div className="p-6 text-center text-xs" style={{ color: "var(--text-muted)" }}>
            无法加载图片，请点击右上角「下载」查看或检查文件路径。
          </div>
        ) : (
          <div
            ref={contentRef}
            className="w-fit shrink-0"
            style={{
              transform: `translate(${pan.x}px, ${pan.y}px) scale(${effectiveScale})`,
              transformOrigin: "center center",
              willChange: "transform",
            }}
          >
            <img
              key={`${path}:${reloadNonce}`}
              src={src}
              alt={path}
              className="block select-none"
              style={{ width: "auto", height: "auto", maxWidth: "none" }}
              draggable={false}
              onError={onError}
            />
          </div>
        )}
      </div>

      <ZoomLightbox
        open={fullscreen && !hasError}
        onClose={() => setFullscreen(false)}
        title={path}
        downloadUrl={downloadUrl}
        downloadName={fileName}
      >
        <img
          src={src}
          alt={path}
          className="block max-w-none select-none"
          draggable={false}
        />
      </ZoomLightbox>
    </div>
  );
};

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
  const desktopBridge = typeof window !== "undefined" ? window.praxisDesktop : undefined;
  const isLocalDesktop = desktopBridge?.profileKind === "local";
  const canOpenRemoteEditor = Boolean(desktopBridge?.supportsRemoteEditor);

  const queryClient = useQueryClient();
  const liveEvents = useAppStore((s) => (sessionId ? s.sessions[sessionId]?.events : undefined));

  const cached = workspaceTabCache.get(workspace);
  const [treeFilter, setTreeFilter] = useState("");
  const [revealFolder, setRevealFolder] = useState<{ path: string; nonce: number } | null>(null);
  const [showBrowser, setShowBrowser] = useState(!cached?.activePath);
  const [treePinned, setTreePinned] = useState(() =>
    typeof window !== "undefined" && window.innerWidth < 768 ? !cached?.activePath : true,
  );
  const [lineWrap, setLineWrap] = useState(
    () => typeof window !== "undefined" && window.innerWidth < 768,
  );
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
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState("");
  const [findCaseSensitive, setFindCaseSensitive] = useState(false);
  const [findIndex, setFindIndex] = useState(0);
  const [mediaErrorKey, setMediaErrorKey] = useState<string | null>(null);
  const [htmlAllowScripts, setHtmlAllowScripts] = useState<boolean>(() => {
    try {
      return typeof window !== "undefined" && window.localStorage.getItem(HTML_SCRIPTS_PREF_KEY) === "false"
        ? false
        : true;
    } catch {
      return true;
    }
  });
  const toggleHtmlAllowScripts = () => {
    setHtmlAllowScripts((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(HTML_SCRIPTS_PREF_KEY, String(next));
      } catch {
        // Ignore storage errors
      }
      return next;
    });
  };
  const panelRef = useRef<HTMLDivElement | null>(null);
  const findInputRef = useRef<HTMLInputElement | null>(null);
  const handoffMenuRef = useRef<HTMLDivElement | null>(null);
  const tabsRef = useRef<OpenFileTab[]>(tabs);
  tabsRef.current = tabs;
  const activePathRef = useRef<string | null>(activePath);
  activePathRef.current = activePath;
  const revealNonceRef = useRef(0);
  const lastWsChangedSeqRef = useRef<number>(
    (liveEvents ?? []).reduce((max, ev) => (ev.kind === "workspace_changed" ? Math.max(max, ev.seq) : max), 0),
  );
  const lastSessionIdRef = useRef<string>(sessionId);
  if (lastSessionIdRef.current !== sessionId) {
    lastSessionIdRef.current = sessionId;
    lastWsChangedSeqRef.current = (liveEvents ?? []).reduce(
      (max, ev) => (ev.kind === "workspace_changed" ? Math.max(max, ev.seq) : max),
      0,
    );
  }

  // Close Handoff menu on click-outside and Escape
  useEffect(() => {
    if (!handoffMenuOpen) return;
    const onDown = (e: PointerEvent) => {
      if (handoffMenuRef.current && !handoffMenuRef.current.contains(e.target as Node)) {
        setHandoffMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setHandoffMenuOpen(false);
      }
    };
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown);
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
  const dirty = Boolean(activeTab && !isTabReadOnly(activeTab) && activeTab.content !== activeTab.savedContent);
  const hasAnyDirty = useMemo(
    () => tabs.some((t) => !isTabReadOnly(t) && t.content !== t.savedContent),
    [tabs],
  );
  const dirtyPaths = useMemo(
    () => new Set(tabs.filter((t) => !isTabReadOnly(t) && t.content !== t.savedContent).map((t) => t.path)),
    [tabs],
  );

  const patchActiveTab = (patch: Partial<OpenFileTab>) => {
    if (!activePath) return;
    setTabs((prev) => prev.map((t) => (t.path === activePath ? { ...t, ...patch } : t)));
  };

  // Query full workspace file list (no 160-item flat truncation)
  const {
    data: filesRes,
    isFetching: filesLoading,
    refetch: refetchFiles,
  } = useQuery({
    queryKey: ["workspace-files", workspace],
    queryFn: () => rpc.call("workspace/complete", { workspace, prefix: "", recursive: true }),
    enabled: Boolean(workspace),
    staleTime: 10_000,
  });
  const workspaceFiles = filesRes?.entries ?? [];

  // Query Git status for tree badges and modified folder dots
  const { data: gitStatus, refetch: refetchGitStatus } = useQuery({
    queryKey: ["workspace-git-status", workspace],
    queryFn: () => rpc.call("workspace/gitStatus", { workspace }),
    enabled: Boolean(workspace),
    staleTime: 5_000,
  });

  const gitStatusMap = useMemo(() => {
    const map: Record<string, string> = {};
    if (!gitStatus) return map;
    for (const p of gitStatus.untracked ?? []) {
      map[p] = "?";
    }
    for (const entry of gitStatus.staged ?? []) {
      const code = entry.status?.trim().toUpperCase().slice(0, 1) || "M";
      map[entry.path] = code;
    }
    for (const entry of gitStatus.unstaged ?? []) {
      const code = entry.status?.trim().toUpperCase().slice(0, 1) || "M";
      map[entry.path] = code;
    }
    return map;
  }, [gitStatus]);

  // Warn before accidental reload/close when any tab has unsaved changes
  useEffect(() => {
    if (!hasAnyDirty) return;
    const onBeforeUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onBeforeUnload);
    return () => window.removeEventListener("beforeunload", onBeforeUnload);
  }, [hasAnyDirty]);

  // Auto-clear subtle "synced from disk" badge after 4s
  useEffect(() => {
    if (!activeTab?.autoRefreshedAt) return;
    const targetPath = activeTab.path;
    const t = setTimeout(() => {
      setTabs((prev) =>
        prev.map((tab) => (tab.path === targetPath ? { ...tab, autoRefreshedAt: null } : tab)),
      );
    }, 4000);
    return () => clearTimeout(t);
  }, [activeTab?.path, activeTab?.autoRefreshedAt]);

  const loadFile = async (
    rawPath: string,
    requestedMode?: "preview" | "source" | "table",
    line?: number | null,
  ) => {
    if (!workspace) return;
    const reqPath = normalizeWorkspacePath(rawPath, workspace);
    if (!reqPath) return;

    const activateTab = (nextTab: OpenFileTab) => {
      setTabs((prev) => {
        const exists = prev.some((t) => t.path === nextTab.path);
        return exists ? prev.map((t) => (t.path === nextTab.path ? nextTab : t)) : [...prev, nextTab];
      });
      setActivePath(nextTab.path);
      setShowBrowser(false);
      setMediaErrorKey(null);
      if (typeof window !== "undefined" && window.innerWidth < 768) {
        setTreePinned(false);
      }
    };

    // Stream raster images, PDF, audio, and video directly via /api/files/raw without 6 MiB RPC cap
    if (isDirectMediaPath(reqPath)) {
      activateTab({
        path: reqPath,
        revision: null,
        mediaReloadNonce: Date.now(),
        savedContent: "",
        content: "",
        isBinary: true,
        isLossyUtf8: false,
        truncatedInfo: null,
        mode: "preview",
        imgZoom: 100,
        logFilter: "",
        logFollow: false,
        conflictDiskContent: null,
        conflictDiskRev: null,
        externalChangedRev: null,
        dismissedExternalRev: null,
        autoRefreshedAt: null,
        pendingLine: line ?? null,
      });
      return;
    }

    setLoading(true);
    try {
      let relPath = reqPath;
      let revision: string | null = null;
      let text = "";
      let isBinary = false;
      let isLossyUtf8 = false;
      let truncatedInfo: OpenFileTab["truncatedInfo"] = null;

      try {
        const res = await rpc.call("workspace/fileRead", { workspace, path: reqPath });
        relPath = res.path || reqPath;
        revision = res.revision;
        const decoded = decodeBase64ForTab(res.bytes_base64 ?? "", relPath);
        if (decoded.kind === "utf8") {
          text = decoded.text;
        } else if (decoded.kind === "lossy") {
          text = decoded.text;
          isLossyUtf8 = true;
        } else {
          isBinary = true;
        }
      } catch (err) {
        if (!isRpcSizeLimitError(err)) throw err;
        const chunk = await fetchRawPreviewChunk(workspace, reqPath, OVERSIZED_PREVIEW_BYTES);
        const previewBytes = chunk.truncated ? trimIncompleteTrailingUtf8(chunk.bytes) : chunk.bytes;
        const decoded = decodeFileBytes(previewBytes, reqPath);
        if (decoded.kind === "utf8") {
          text = decoded.text;
        } else if (decoded.kind === "lossy") {
          text = decoded.text;
          isLossyUtf8 = true;
        } else {
          isBinary = true;
        }
        truncatedInfo = {
          previewBytes: previewBytes.length,
          totalBytes: chunk.totalBytes,
        };
      }

      const mode: FileViewMode = isBinary
        ? "preview"
        : truncatedInfo
          ? "source"
          : defaultModeForPath(relPath, requestedMode);

      activateTab({
        path: relPath,
        revision,
        savedContent: text,
        content: text,
        isBinary,
        isLossyUtf8,
        truncatedInfo,
        mode,
        imgZoom: 100,
        logFilter: "",
        logFollow: false,
        conflictDiskContent: null,
        conflictDiskRev: null,
        externalChangedRev: null,
        dismissedExternalRev: null,
        autoRefreshedAt: null,
        pendingLine: line ?? null,
      });
    } catch (err) {
      pushToast("error", `读取文件失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setLoading(false);
    }
  };

  // External modification staleness check using lightweight if_revision validation
  const checkTabStaleness = useCallback(
    async (targetPaths?: string[]) => {
      if (!workspace) return;
      const currentTabs = tabsRef.current;
      const toCheck = targetPaths && targetPaths.length > 0
        ? currentTabs.filter((t) => targetPaths.includes(t.path))
        : currentTabs.filter((t) => t.path === activePathRef.current);

      for (const tab of toCheck) {
        if (!tab.revision || isDirectMediaPath(tab.path) || tab.truncatedInfo) continue;
        try {
          const res = await rpc.call("workspace/fileRead", {
            workspace,
            path: tab.path,
            if_revision: tab.revision,
          });
          if (res.unchanged || res.revision === tab.revision) continue;

          const latestTab = tabsRef.current.find((t) => t.path === tab.path);
          if (!latestTab) continue;
          const isTabDirty = !isTabReadOnly(latestTab) && latestTab.content !== latestTab.savedContent;

          if (!isTabDirty) {
            const decoded = decodeBase64ForTab(res.bytes_base64 ?? "", tab.path);
            const nextBinary = decoded.kind === "binary";
            const nextLossy = decoded.kind === "lossy";
            const nextText = decoded.kind === "binary" ? latestTab.content : decoded.text;
            setTabs((prev) =>
              prev.map((t) => {
                if (t.path !== tab.path) return t;
                // Re-check dirty inside updater to avoid racing user edits
                if (!isTabReadOnly(t) && t.content !== t.savedContent) {
                  return t.dismissedExternalRev === res.revision
                    ? t
                    : { ...t, externalChangedRev: res.revision };
                }
                return {
                  ...t,
                  revision: res.revision,
                  savedContent: nextText,
                  content: nextText,
                  isBinary: nextBinary,
                  isLossyUtf8: nextLossy,
                  externalChangedRev: null,
                  autoRefreshedAt: Date.now(),
                };
              }),
            );
          } else if (latestTab.dismissedExternalRev !== res.revision) {
            setTabs((prev) =>
              prev.map((t) =>
                t.path === tab.path ? { ...t, externalChangedRev: res.revision } : t,
              ),
            );
          }
        } catch {
          // Ignore transient read errors (e.g. file deleted or mid-write)
        }
      }
    },
    [workspace],
  );

  // React to live workspace_changed session events
  useEffect(() => {
    if (!liveEvents || liveEvents.length === 0) return;
    let latestSeq = lastWsChangedSeqRef.current;
    const touched = new Set<string>();
    for (const ev of liveEvents) {
      if (ev.kind !== "workspace_changed" || ev.seq <= lastWsChangedSeqRef.current) continue;
      if (ev.seq > latestSeq) latestSeq = ev.seq;
      const p = (ev.payload ?? {}) as Record<string, unknown>;
      if (Array.isArray(p.files)) {
        for (const f of p.files) {
          if (typeof f === "string" && f) touched.add(f);
          else if (f && typeof f === "object" && typeof (f as Record<string, unknown>).path === "string") {
            touched.add(String((f as Record<string, unknown>).path));
          }
        }
      }
    }
    if (latestSeq > lastWsChangedSeqRef.current) {
      lastWsChangedSeqRef.current = latestSeq;
      if (workspace) {
        void refetchFiles();
        void refetchGitStatus();
        const paths = touched.size > 0 ? Array.from(touched) : undefined;
        void checkTabStaleness(paths);
      }
    }
  }, [liveEvents, workspace, refetchFiles, refetchGitStatus, checkTabStaleness]);

  // Also check active tab for external changes when browser window regains focus
  useEffect(() => {
    const onFocus = () => {
      void checkTabStaleness();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [checkTabStaleness]);

  const openOrActivateFile = (
    rawPath: string,
    requestedMode?: "preview" | "source" | "table",
    line?: number | null,
  ) => {
    const relPath = normalizeWorkspacePath(rawPath, workspace);
    if (!relPath) return;
    const existing = tabsRef.current.find((t) => t.path === relPath);
    if (existing && !isTabReadOnly(existing) && existing.content !== existing.savedContent) {
      setActivePath(relPath);
      setShowBrowser(false);
      if (typeof window !== "undefined" && window.innerWidth < 768) {
        setTreePinned(false);
      }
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
    if (!openFileTarget || !workspace) return;
    if (openFileTarget.workspace === workspace) {
      const target = openFileTarget;
      clearOpenFileTarget();
      openOrActivateFile(target.path, target.mode, target.line);
    }
  }, [openFileTarget?.nonce, workspace]);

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
    if (
      !workspace ||
      !activeTab ||
      !activeTab.logFollow ||
      !isLogPath(activeTab.path) ||
      activeTab.truncatedInfo
    ) {
      return;
    }
    const path = activeTab.path;
    const timer = setInterval(() => {
      void rpc
        .call("workspace/fileRead", { workspace, path })
        .then((res) => {
          const decoded = decodeBase64ForTab(res.bytes_base64 ?? "", path);
          if (decoded.kind === "binary") return;
          setTabs((prev) =>
            prev.map((t) =>
              t.path === path && t.content === t.savedContent
                ? {
                    ...t,
                    revision: res.revision,
                    content: decoded.text,
                    savedContent: decoded.text,
                    isLossyUtf8: decoded.kind === "lossy",
                  }
                : t,
            ),
          );
        })
        .catch(() => {});
    }, 1500);
    return () => clearInterval(timer);
  }, [activeTab?.path, activeTab?.logFollow, activeTab?.truncatedInfo, workspace]);

  const saveFile = async (forceOverwrite = false) => {
    if (!activeTab || isTabReadOnly(activeTab)) return;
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
        externalChangedRev: null,
        dismissedExternalRev: null,
      });
      setConfirmRefreshPath(null);
      setConfirmClosePath((cur) => (cur === activeTab.path ? null : cur));
      void queryClient.invalidateQueries({ queryKey: ["workspace-git-status", workspace] });
      pushToast("ok", `已保存 ${activeTab.path}`);
    } catch (err) {
      if (err instanceof RpcError && err.dataCode === "conflict") {
        // Fetch disk copy so user can inspect real diff before overwriting
        try {
          const latest = await rpc.call("workspace/fileRead", { workspace, path: activeTab.path });
          const decoded = decodeBase64ForTab(latest.bytes_base64 ?? "", activeTab.path);
          patchActiveTab({
            conflictDiskContent: decoded.kind !== "binary" ? decoded.text : "(二进制内容)",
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
    if (
      !activeTab ||
      activeTab.isBinary ||
      activeTab.truncatedInfo ||
      activeTab.isLossyUtf8 ||
      !saveAsPath.trim()
    ) {
      return;
    }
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
        isLossyUtf8: false,
        truncatedInfo: null,
        conflictDiskContent: null,
        conflictDiskRev: null,
        externalChangedRev: null,
        dismissedExternalRev: null,
      };
      setTabs((prev) => [...prev.filter((t) => t.path !== nextPath), newTab]);
      setActivePath(nextPath);
      void queryClient.invalidateQueries({ queryKey: ["workspace-files", workspace] });
      void queryClient.invalidateQueries({ queryKey: ["workspace-git-status", workspace] });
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
    if (target && !isTabReadOnly(target) && target.content !== target.savedContent) {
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
    if (!activeTab || isTabReadOnly(activeTab)) return;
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
      const insertText = `结合 ${refStr} 帮我说明：`;
      const prevDraft = useAppStore.getState().sessions[sessionId]?.btw.draft ?? "";
      setBtwOpen(sessionId, true);
      setBtwDraft(
        sessionId,
        prevDraft.trim() ? `${prevDraft}\n\n${insertText}` : insertText,
      );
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
        const copied = await copyText(res.prompt);
        openRightTab("web");
        if (copied) {
          pushToast("ok", `已附带 ${activeTab.path} 生成交接包 ${res.handoff_id.slice(0, 8)}（已复制）`);
        } else {
          pushToast("warn", `已附带 ${activeTab.path} 生成交接包 ${res.handoff_id.slice(0, 8)}，但无法写入剪贴板`);
        }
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

  const isCodeEditorVisible = Boolean(
    activeTab &&
      !activeTab.isBinary &&
      (fullScreen || !showBrowser) &&
      (activeTab.mode === "source" || (activeTab.mode === "split" && isMarkdownPath(activeTab.path))),
  );

  const cmTheme = useMemo(() => praxisCodeMirrorTheme(theme === "dark"), [theme]);
  const cmExtensions = useMemo(
    () => [
      search(),
      ...(lineWrap ? [EditorView.lineWrapping] : []),
      ...langExtensions(activeTab?.path ?? ""),
    ],
    [activeTab?.path, lineWrap],
  );

  // In-file search matches (computed against visible editor text)
  const editorText = filteredLogInfo ? filteredLogInfo.text : (activeTab?.content ?? "");
  const findMatches = useMemo(() => {
    if (!findOpen || !findQuery || !isCodeEditorVisible) return [] as Array<{ from: number; to: number }>;
    const hay = findCaseSensitive ? editorText : editorText.toLowerCase();
    const needle = findCaseSensitive ? findQuery : findQuery.toLowerCase();
    const out: Array<{ from: number; to: number }> = [];
    let pos = 0;
    const MAX_MATCHES = 5000;
    while (out.length < MAX_MATCHES) {
      const idx = hay.indexOf(needle, pos);
      if (idx === -1) break;
      out.push({ from: idx, to: idx + needle.length });
      pos = idx + Math.max(1, needle.length);
    }
    return out;
  }, [findOpen, findQuery, findCaseSensitive, editorText, isCodeEditorVisible]);

  // Push search query highlight into CodeMirror
  useEffect(() => {
    const view = cmRef.current?.view;
    if (!view) return;
    const q = findOpen && isCodeEditorVisible ? findQuery : "";
    view.dispatch({
      effects: setSearchQuery.of(
        new SearchQuery({ search: q, caseSensitive: findCaseSensitive, literal: true }),
      ),
    });
  }, [findOpen, findQuery, findCaseSensitive, isCodeEditorVisible, activeTab?.path, activeTab?.mode]);

  const jumpToFindMatch = useCallback(
    (nextIdx: number) => {
      if (findMatches.length === 0) return;
      const wrapped = ((nextIdx % findMatches.length) + findMatches.length) % findMatches.length;
      setFindIndex(wrapped);
      const m = findMatches[wrapped];
      const view = cmRef.current?.view;
      if (view && m.to <= view.state.doc.length) {
        view.dispatch({
          selection: { anchor: m.from, head: m.to },
          effects: EditorView.scrollIntoView(m.from, { y: "center" }),
        });
      }
    },
    [findMatches],
  );

  // Jump to first match whenever query/case toggles with non-empty matches
  useEffect(() => {
    if (!findOpen || !findQuery || findMatches.length === 0) {
      setFindIndex(0);
      return;
    }
    setFindIndex(0);
    const m = findMatches[0];
    const view = cmRef.current?.view;
    if (view && m.to <= view.state.doc.length) {
      view.dispatch({
        selection: { anchor: m.from, head: m.to },
        effects: EditorView.scrollIntoView(m.from, { y: "center" }),
      });
    }
  }, [findOpen, findQuery, findCaseSensitive, activeTab?.path]);

  // Global/panel keyboard shortcuts: Cmd/Ctrl+S to save, Cmd/Ctrl+F for in-file search
  const saveFileRef = useRef(saveFile);
  saveFileRef.current = saveFile;
  const shortcutStateRef = useRef({
    dirty,
    saving,
    canSave: Boolean(activeTab && !isTabReadOnly(activeTab) && (fullScreen || !showBrowser)),
    isCodeEditorVisible,
    fullScreen,
  });
  shortcutStateRef.current = {
    dirty,
    saving,
    canSave: Boolean(activeTab && !isTabReadOnly(activeTab) && (fullScreen || !showBrowser)),
    isCodeEditorVisible,
    fullScreen,
  };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
      const key = e.key.toLowerCase();
      const st = shortcutStateRef.current;

      if (key === "s" && st.canSave) {
        e.preventDefault();
        if (st.dirty && !st.saving) {
          void saveFileRef.current(false);
        }
        return;
      }

      if (key === "f" && st.isCodeEditorVisible) {
        const insidePanel = Boolean(
          panelRef.current && document.activeElement && panelRef.current.contains(document.activeElement),
        );
        if (st.fullScreen || insidePanel) {
          e.preventDefault();
          setFindOpen(true);
          requestAnimationFrame(() => {
            findInputRef.current?.focus();
            findInputRef.current?.select();
          });
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const openFolderFromBreadcrumb = (dirPath: string) => {
    const clean = dirPath.replace(/^\/+|\/+$/g, "");
    revealNonceRef.current += 1;
    setTreeFilter(clean ? `${clean}/` : "");
    setRevealFolder({ path: clean, nonce: revealNonceRef.current });
    if (fullScreen) setTreePinned(true);
    else setShowBrowser(true);
  };

  const renderFindBar = () => {
    if (!findOpen || !isCodeEditorVisible) return null;
    return (
      <div
        className="praxis-animate-in absolute left-2 right-2 top-2 z-20 flex items-center gap-1 rounded-md border px-2 py-1 text-xs sm:left-auto"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          boxShadow: "var(--shadow-popover)",
        }}
      >
        <Search size={12} className="shrink-0" style={{ color: "var(--text-muted)" }} />
        <input
          ref={findInputRef}
          autoFocus
          value={findQuery}
          onChange={(e) => setFindQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              jumpToFindMatch(findIndex + (e.shiftKey ? -1 : 1));
            } else if (e.key === "Escape") {
              e.preventDefault();
              setFindOpen(false);
              cmRef.current?.view?.focus();
            }
          }}
          placeholder="页内查找..."
          className="mono min-w-0 flex-1 bg-transparent px-1 py-0.5 text-xs outline-none sm:w-40 sm:flex-none"
          style={{ color: "var(--text-primary)" }}
        />
        <button
          type="button"
          onClick={() => setFindCaseSensitive((v) => !v)}
          className="mono rounded border px-1 py-0.5 text-[10px]"
          style={{
            borderColor: findCaseSensitive ? "var(--accent)" : "var(--border-subtle)",
            background: findCaseSensitive ? "var(--accent-soft)" : "transparent",
            color: findCaseSensitive ? "var(--accent)" : "var(--text-muted)",
          }}
          title="区分大小写"
        >
          Aa
        </button>
        <span
          className="tabular min-w-[44px] text-center text-[10px]"
          style={{
            color:
              findQuery && findMatches.length === 0 ? "var(--danger)" : "var(--text-muted)",
          }}
        >
          {findQuery
            ? findMatches.length > 0
              ? `${Math.min(findIndex, findMatches.length - 1) + 1}/${findMatches.length}`
              : "0 匹配"
            : ""}
        </span>
        <button
          type="button"
          disabled={findMatches.length === 0}
          onClick={() => jumpToFindMatch(findIndex - 1)}
          className="rounded p-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-35"
          title="上一个 (Shift+Enter)"
          aria-label="上一个匹配"
        >
          <ChevronUp size={13} />
        </button>
        <button
          type="button"
          disabled={findMatches.length === 0}
          onClick={() => jumpToFindMatch(findIndex + 1)}
          className="rounded p-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-35"
          title="下一个 (Enter)"
          aria-label="下一个匹配"
        >
          <ChevronDown size={13} />
        </button>
        <button
          type="button"
          onClick={() => {
            setFindOpen(false);
            cmRef.current?.view?.focus();
          }}
          className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
          title="关闭查找 (Esc)"
          aria-label="关闭查找"
        >
          <X size={12} />
        </button>
      </div>
    );
  };

  if (!workspace) {
    return (
      <div
        ref={panelRef}
        className="praxis-studio-canvas flex h-full flex-col items-center justify-center gap-3 p-6 text-center text-xs"
        style={{ color: "var(--text-muted)" }}
      >
        <FolderOpen size={28} className="opacity-60" style={{ color: "var(--accent)" }} />
        <div className="text-sm font-medium" style={{ color: "var(--text-primary)" }}>
          请先在左侧选择或打开一个工作区
        </div>
        {fullScreen && onToggleFullScreen && (
          <button
            type="button"
            onClick={onToggleFullScreen}
            className="inline-flex items-center gap-1 rounded border px-2.5 py-1 hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: "var(--border-default)",
              background: "var(--bg-surface)",
              color: "var(--text-secondary)",
            }}
          >
            <Minimize2 size={12} />
            <span>退出全屏</span>
          </button>
        )}
      </div>
    );
  }

  return (
    <div ref={panelRef} className="flex h-full flex-col text-xs">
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
            const isDirty = !isTabReadOnly(t) && t.content !== t.savedContent;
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
                    if (typeof window !== "undefined" && window.innerWidth < 768) {
                      setTreePinned(false);
                    }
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
                  className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1.5 opacity-60 hover:bg-[var(--bg-hover)] hover:opacity-100 [@media(hover:none)]:opacity-85 sm:min-h-0 sm:min-w-0 sm:p-0.5"
                  aria-label={`关闭 ${shortName}`}
                >
                  <X size={11} />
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
      <div className="relative flex min-h-0 flex-1 overflow-hidden">
        {fullScreen && treePinned && (
          <div
            className="absolute inset-0 z-20 flex flex-col border-r p-2.5 md:static md:w-64 md:shrink-0"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
          >
            <FileTree
              files={workspaceFiles}
              activePath={activePath}
              dirtyPaths={dirtyPaths}
              gitStatusMap={gitStatusMap}
              filter={treeFilter}
              onFilterChange={setTreeFilter}
              revealFolder={revealFolder}
              onSelectFile={(path) => openOrActivateFile(path)}
              loading={filesLoading}
              placeholder="搜索工作区文件..."
            />
          </div>
        )}

      {/* File browser overlay/panel (drawer mode only) */}
      {!fullScreen && showBrowser ? (
        <div className="flex min-h-0 flex-1 flex-col p-2.5">
          <FileTree
            files={workspaceFiles}
            activePath={activePath}
            dirtyPaths={dirtyPaths}
            gitStatusMap={gitStatusMap}
            filter={treeFilter}
            onFilterChange={setTreeFilter}
            revealFolder={revealFolder}
            onSelectFile={(path) => openOrActivateFile(path)}
            loading={filesLoading}
            placeholder="过滤工作区文件..."
          />
        </div>
      ) : activeTab ? (
        <div className="flex min-h-0 min-w-0 flex-1 flex-col">
          {/* Active file toolbar */}
          <div
            className="flex flex-wrap items-center justify-between gap-1.5 border-b px-2.5 py-1.5"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
          >
            {/* Clickable Path Breadcrumbs */}
            <div className="flex min-w-0 flex-wrap items-center gap-0.5" title={activeTab.path}>
              {(() => {
                const isExternal = isExternalWorkspacePath(activeTab.path);
                const segs = activeTab.path.split("/").filter(Boolean);
                return (
                  <>
                    {activeTab.path.startsWith("/") && (
                      <span className="mono opacity-60" style={{ color: "var(--text-muted)" }}>
                        /
                      </span>
                    )}
                    {segs.map((seg, i) => {
                      const isLast = i === segs.length - 1;
                      const dirPath = segs.slice(0, i + 1).join("/");
                      return (
                        <React.Fragment key={`${dirPath}-${i}`}>
                          {i > 0 && (
                            <ChevronRight
                              size={11}
                              className="shrink-0 opacity-50"
                              style={{ color: "var(--text-muted)" }}
                            />
                          )}
                          {isLast || isExternal ? (
                            <span
                              className={`mono truncate ${isLast ? "font-medium" : ""}`}
                              style={{ color: isLast ? "var(--text-primary)" : "var(--text-muted)" }}
                            >
                              {seg}
                            </span>
                          ) : (
                            <button
                              type="button"
                              onClick={() => openFolderFromBreadcrumb(dirPath)}
                              className="mono rounded px-1 py-0.5 hover:bg-[var(--bg-hover)]"
                              style={{ color: "var(--text-muted)" }}
                              title={`在文件树中展开并定位 ${dirPath}/`}
                            >
                              {seg}
                            </button>
                          )}
                        </React.Fragment>
                      );
                    })}
                  </>
                );
              })()}
              {isExternalWorkspacePath(activeTab.path) && (
                <span
                  className="ml-1 rounded px-1 text-[10px]"
                  style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                >
                  只读 · 外部路径
                </span>
              )}
              {dirty && (
                <span
                  className="ml-1 rounded px-1 text-[10px]"
                  style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                >
                  未保存
                </span>
              )}
              {!dirty && activeTab.autoRefreshedAt && (
                <span
                  className="ml-1 rounded px-1 text-[10px]"
                  style={{ background: "var(--ok-soft)", color: "var(--ok)" }}
                >
                  已同步磁盘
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

              {isHtmlPath(activeTab.path) && (
                <>
                  {(
                    [
                      ["preview", "预览", <Eye key="hp" size={11} />],
                      ["source", "源码", <Code2 key="hs" size={11} />],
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
                </>
              )}

              {isCodeEditorVisible && (
                <>
                  <button
                    type="button"
                    onClick={() => setLineWrap((v) => !v)}
                    className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: lineWrap ? "var(--accent)" : "var(--border-subtle)",
                      background: lineWrap ? "var(--accent-soft)" : "transparent",
                      color: lineWrap ? "var(--accent)" : "var(--text-secondary)",
                    }}
                    title={lineWrap ? "关闭自动换行" : "开启自动换行"}
                    aria-label={lineWrap ? "关闭自动换行" : "开启自动换行"}
                  >
                    <WrapText size={11} />
                    <span>换行</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setFindOpen((prev) => {
                        const next = !prev;
                        if (next) {
                          requestAnimationFrame(() => {
                            findInputRef.current?.focus();
                            findInputRef.current?.select();
                          });
                        }
                        return next;
                      });
                    }}
                    className="rounded border p-1 hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: findOpen ? "var(--accent)" : "var(--border-subtle)",
                      background: findOpen ? "var(--accent-soft)" : "transparent",
                      color: findOpen ? "var(--accent)" : "var(--text-secondary)",
                    }}
                    title="页内查找 (Cmd/Ctrl+F)"
                    aria-label="页内查找"
                  >
                    <Search size={11} />
                  </button>
                </>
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
                    className="praxis-animate-in fixed inset-x-3 top-24 z-30 mt-1 w-auto rounded-md border p-1 text-xs sm:absolute sm:inset-x-auto sm:right-0 sm:top-full sm:w-52"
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

              {isLocalDesktop && desktopBridge && (
                <button
                  type="button"
                  onClick={() => {
                    const fullPath = resolveDesktopFilePath(workspace, activeTab.path);
                    void desktopBridge
                      .revealInFolder(fullPath)
                      .then((res) => {
                        if (!res.ok) pushToast("error", res.error || "无法在文件夹中显示");
                      })
                      .catch((err) => {
                        pushToast("error", err instanceof Error ? err.message : String(err));
                      });
                  }}
                  className="rounded p-1 hover:bg-[var(--bg-hover)]"
                  title="在文件夹中显示"
                  aria-label="在文件夹中显示"
                >
                  <FolderOpen size={12} />
                </button>
              )}

              {canOpenRemoteEditor && desktopBridge && (
                <>
                  <button
                    type="button"
                    onClick={() => {
                      const fullPath = resolveDesktopFilePath(workspace, activeTab.path);
                      const view =
                        !filteredLogInfo &&
                        (activeTab.mode === "source" || activeTab.mode === "split")
                          ? cmRef.current?.view
                          : undefined;
                      const line = view
                        ? view.state.doc.lineAt(view.state.selection.main.head).number
                        : (activeTab.pendingLine ?? undefined);
                      void desktopBridge
                        .openInEditor(fullPath, line ? { line } : undefined)
                        .then((res) => {
                          if (!res.ok) pushToast("error", res.error || "无法在编辑器中打开");
                        })
                        .catch((err) => {
                          pushToast("error", err instanceof Error ? err.message : String(err));
                        });
                    }}
                    className="rounded p-1 hover:bg-[var(--bg-hover)]"
                    title={
                      desktopBridge.profileKind === "ssh"
                        ? "通过 Remote-SSH 在编辑器中打开"
                        : "在编辑器中打开"
                    }
                    aria-label="在编辑器中打开"
                  >
                    <ExternalLink size={12} />
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      const fullPath = resolveDesktopFilePath(workspace, activeTab.path);
                      const lastSep = Math.max(fullPath.lastIndexOf("/"), fullPath.lastIndexOf("\\"));
                      const dirPath = lastSep > 0 ? fullPath.slice(0, lastSep) : workspace;
                      void desktopBridge
                        .openInTerminal(dirPath)
                        .then((res) => {
                          if (!res.ok) pushToast("error", res.error || "无法在外部终端打开目录");
                        })
                        .catch((err) => {
                          pushToast("error", err instanceof Error ? err.message : String(err));
                        });
                    }}
                    className="rounded p-1 hover:bg-[var(--bg-hover)]"
                    title="在外部终端打开目录"
                    aria-label="在外部终端打开目录"
                  >
                    <Terminal size={12} />
                  </button>
                </>
              )}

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

              <a
                href={rawWorkspaceFileUrl(workspace, activeTab.path, true)}
                download={activeTab.path.split("/").pop() || "file"}
                className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                title="下载当前文件"
              >
                <Download size={11} />
                <span>下载</span>
              </a>
              {!activeTab.isBinary && !activeTab.truncatedInfo && !activeTab.isLossyUtf8 && (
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
              )}
              {!isTabReadOnly(activeTab) && (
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
              )}
            </div>
          </div>

          {/* Save As bar */}
          {saveAsOpen && !activeTab.isBinary && !activeTab.truncatedInfo && !activeTab.isLossyUtf8 && (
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
                  if (e.key === "Escape") {
                    e.preventDefault();
                    setSaveAsOpen(false);
                  }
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

          {/* External disk modification banner (non-destructive) */}
          {activeTab.externalChangedRev && activeTab.conflictDiskContent === null && (
            <div
              className="flex flex-wrap items-center justify-between gap-2 border-b px-2.5 py-1.5 text-xs"
              style={{
                borderColor: "var(--warn)",
                background: "var(--warn-soft)",
                color: "var(--warn)",
              }}
            >
              <span className="inline-flex items-center gap-1.5 font-medium">
                <AlertTriangle size={13} />
                磁盘文件已被外部修改（Agent 或其他程序）
              </span>
              <div className="flex shrink-0 items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => {
                    const reloadMode =
                      activeTab.mode === "table"
                        ? "table"
                        : activeTab.mode === "source"
                          ? "source"
                          : "preview";
                    void loadFile(activeTab.path, reloadMode);
                  }}
                  className="rounded px-2 py-0.5 font-medium"
                  style={{ background: "var(--warn)", color: "var(--text-inverse)" }}
                >
                  重新加载磁盘版本
                </button>
                <button
                  type="button"
                  onClick={() =>
                    patchActiveTab({
                      dismissedExternalRev: activeTab.externalChangedRev,
                      externalChangedRev: null,
                    })
                  }
                  className="rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{
                    background: "var(--bg-surface)",
                    borderColor: "var(--border-default)",
                    color: "var(--text-primary)",
                  }}
                >
                  保留当前编辑
                </button>
              </div>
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

          {/* Read-only notices for oversized truncated files and lossy non-UTF-8 decoding */}
          {activeTab.truncatedInfo && (
            <div
              className="flex flex-wrap items-center justify-between gap-2 border-b px-2.5 py-1.5 text-[11px]"
              style={{
                borderColor: "var(--border-subtle)",
                background: "var(--bg-surface)",
                color: "var(--text-secondary)",
              }}
            >
              <span className="inline-flex items-center gap-1.5">
                <Info size={13} style={{ color: "var(--accent)" }} />
                <span>
                  文件超过 6 MiB
                  {activeTab.truncatedInfo.totalBytes !== null
                    ? `（总大小 ${formatByteSize(activeTab.truncatedInfo.totalBytes)}）`
                    : ""}
                  ，已以只读模式预览前 {formatByteSize(activeTab.truncatedInfo.previewBytes)}
                </span>
              </span>
              <a
                href={rawWorkspaceFileUrl(workspace, activeTab.path, true)}
                download={activeTab.path.split("/").pop() || "file"}
                className="inline-flex shrink-0 items-center gap-1 rounded border px-2 py-0.5 font-medium hover:bg-[var(--bg-hover)]"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-canvas)",
                  color: "var(--accent)",
                }}
              >
                <Download size={11} />
                <span>打开原始文件 / 下载</span>
              </a>
            </div>
          )}
          {activeTab.isLossyUtf8 && (
            <div
              className="flex items-center gap-1.5 border-b px-2.5 py-1.5 text-[11px]"
              style={{
                borderColor: "var(--border-subtle)",
                background: "var(--bg-surface)",
                color: "var(--text-muted)",
              }}
            >
              <Info size={13} />
              <span>检测到非 UTF-8 字节，已以只读兼容模式预览（避免保存破坏原编码）</span>
            </div>
          )}

          {/* Main File Body */}
          <div
            className={`min-h-0 flex-1 p-2.5 ${
              activeTab.mode === "preview" && isHtmlPath(activeTab.path)
                ? "overflow-hidden"
                : "overflow-auto"
            }`}
          >
            {loading ? (
              <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                读取中...
              </div>
            ) : isRasterImagePath(activeTab.path) || (isSvgPath(activeTab.path) && activeTab.mode === "preview") ? (
              <InlineImagePreview
                src={rawWorkspaceFileUrl(workspace, activeTab.path)}
                downloadUrl={rawWorkspaceFileUrl(workspace, activeTab.path, true)}
                fileName={activeTab.path.split("/").pop() || "image"}
                path={activeTab.path}
                reloadNonce={activeTab.mediaReloadNonce ?? 0}
                hasError={mediaErrorKey === `${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}`}
                onError={() =>
                  setMediaErrorKey(`${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}`)
                }
              />
            ) : isPdfPath(activeTab.path) ? (
              <div className="flex h-full flex-col gap-2 md:min-h-[420px]">
                <div
                  className="flex flex-wrap items-center justify-between gap-2 text-[11px]"
                  style={{ color: "var(--text-muted)" }}
                >
                  <span>PDF 文档预览</span>
                  <a
                    href={rawWorkspaceFileUrl(workspace, activeTab.path)}
                    target="_blank"
                    rel="noreferrer"
                    className="hidden underline md:inline"
                    style={{ color: "var(--accent)" }}
                  >
                    在新标签页打开原始 PDF
                  </a>
                </div>
                <div
                  className="flex flex-col items-center justify-center gap-3 rounded-lg border p-6 text-center md:hidden"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
                >
                  <div className="mono break-all text-xs" style={{ color: "var(--text-secondary)" }}>
                    {activeTab.path}
                  </div>
                  <a
                    href={rawWorkspaceFileUrl(workspace, activeTab.path)}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1.5 rounded-md px-3.5 py-2 text-xs font-medium"
                    style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                  >
                    在新标签页打开 PDF
                  </a>
                </div>
                <iframe
                  key={`${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}`}
                  title={activeTab.path}
                  src={rawWorkspaceFileUrl(workspace, activeTab.path)}
                  className="hidden min-h-0 w-full flex-1 rounded border md:block"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                />
              </div>
            ) : isAudioPath(activeTab.path) ? (
              <div className="flex h-full flex-col items-center justify-center p-6">
                <div
                  className="flex w-full max-w-lg flex-col items-center gap-3 rounded-lg border p-6"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
                >
                  <Volume2 size={28} style={{ color: "var(--accent)" }} />
                  <div className="mono break-all text-center text-xs font-medium" style={{ color: "var(--text-primary)" }}>
                    {activeTab.path}
                  </div>
                  {mediaErrorKey === `${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}` ? (
                    <div className="text-xs" style={{ color: "var(--text-muted)" }}>
                      浏览器无法直接解码此音频，请下载原始文件播放
                    </div>
                  ) : (
                    <audio
                      key={`${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}`}
                      controls
                      src={rawWorkspaceFileUrl(workspace, activeTab.path)}
                      className="w-full"
                      onError={() =>
                        setMediaErrorKey(`${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}`)
                      }
                    />
                  )}
                  <a
                    href={rawWorkspaceFileUrl(workspace, activeTab.path, true)}
                    download={activeTab.path.split("/").pop() || "audio"}
                    className="text-[11px] underline"
                    style={{ color: "var(--accent)" }}
                  >
                    下载原始音频文件
                  </a>
                </div>
              </div>
            ) : isVideoPath(activeTab.path) ? (
              <div className="flex h-full flex-col gap-2">
                <div
                  className="flex flex-wrap items-center justify-between gap-2 text-[11px]"
                  style={{ color: "var(--text-muted)" }}
                >
                  <span className="mono truncate">{activeTab.path}</span>
                  <a
                    href={rawWorkspaceFileUrl(workspace, activeTab.path, true)}
                    download={activeTab.path.split("/").pop() || "video"}
                    className="underline"
                    style={{ color: "var(--accent)" }}
                  >
                    下载原始视频文件
                  </a>
                </div>
                <div
                  className="flex min-h-0 flex-1 items-center justify-center rounded-lg border p-2"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
                >
                  {mediaErrorKey === `${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}` ? (
                    <div className="p-6 text-center text-xs" style={{ color: "var(--text-muted)" }}>
                      浏览器无法直接播放此视频格式，请点击右上角链接下载观看。
                    </div>
                  ) : (
                    <video
                      key={`${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}`}
                      controls
                      src={rawWorkspaceFileUrl(workspace, activeTab.path)}
                      className="max-h-full max-w-full rounded bg-black"
                      onError={() =>
                        setMediaErrorKey(`${activeTab.path}:${activeTab.mediaReloadNonce ?? 0}`)
                      }
                    />
                  )}
                </div>
              </div>
            ) : activeTab.isBinary ? (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                二进制文件暂不支持文本编辑，可直接下载查看。
                <div className="mt-2">
                  <a
                    href={rawWorkspaceFileUrl(workspace, activeTab.path, true)}
                    download={activeTab.path.split("/").pop() || "file"}
                    className="underline"
                    style={{ color: "var(--accent)" }}
                  >
                    打开原始文件 / 下载
                  </a>
                </div>
              </div>
            ) : activeTab.mode === "preview" && isHtmlPath(activeTab.path) ? (
              <div className="flex h-full min-h-0 flex-col gap-2">
                <div
                  className="flex flex-wrap items-center justify-between gap-2 rounded border px-2.5 py-1.5 text-[11px]"
                  style={{
                    borderColor: "var(--border-subtle)",
                    background: "var(--bg-surface)",
                    color: "var(--text-muted)",
                  }}
                >
                  <span className="inline-flex items-center gap-1.5">
                    <ShieldCheck size={13} />
                    {htmlAllowScripts
                      ? "安全沙箱预览（脚本已启用 · 独立源隔离）"
                      : "纯静态预览（脚本已禁用 · 独立不透明源）"}
                  </span>
                  <button
                    type="button"
                    onClick={toggleHtmlAllowScripts}
                    className="rounded border px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: "var(--border-default)",
                      background: "var(--bg-canvas)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    {htmlAllowScripts ? "切换为纯静态预览" : "允许脚本"}
                  </button>
                </div>
                <iframe
                  key={`${activeTab.path}:${htmlAllowScripts ? "js" : "safe"}`}
                  title={activeTab.path}
                  sandbox={htmlAllowScripts ? "allow-scripts allow-downloads" : ""}
                  srcDoc={activeTab.content}
                  className="min-h-0 w-full flex-1 rounded border bg-white"
                  style={{ borderColor: "var(--border-subtle)" }}
                />
              </div>
            ) : activeTab.mode === "preview" && isMarkdownPath(activeTab.path) ? (
              <RichMarkdown
                content={activeTab.content}
                workspace={workspace}
                filePath={activeTab.path}
                onOpenWorkspaceLink={(rel, line) =>
                  openOrActivateFile(rel, line ? "source" : "preview", line)
                }
                onToggleCheckbox={isTabReadOnly(activeTab) ? undefined : toggleMdCheckbox}
              />
            ) : activeTab.mode === "split" && isMarkdownPath(activeTab.path) ? (
              <div className="grid h-full min-h-0 grid-cols-1 gap-2 lg:grid-cols-2">
                <div className="relative min-h-0 overflow-hidden rounded border" style={{ borderColor: "var(--border-subtle)" }}>
                  {renderFindBar()}
                  <CodeMirror
                    ref={cmRef}
                    value={activeTab.content}
                    readOnly={isTabReadOnly(activeTab)}
                    theme={cmTheme}
                    extensions={cmExtensions}
                    onChange={(val) => {
                      if (!isTabReadOnly(activeTab)) patchActiveTab({ content: val });
                    }}
                    height="100%"
                    basicSetup={{
                      lineNumbers: true,
                      foldGutter: true,
                      highlightActiveLine: true,
                      searchKeymap: false,
                    }}
                  />
                </div>
                <div className="min-h-0 overflow-y-auto rounded border p-3" style={{ borderColor: "var(--border-subtle)" }}>
                  <RichMarkdown
                    content={activeTab.content}
                    workspace={workspace}
                    filePath={activeTab.path}
                    onOpenWorkspaceLink={(rel, line) =>
                      openOrActivateFile(rel, line ? "source" : "preview", line)
                    }
                    onToggleCheckbox={isTabReadOnly(activeTab) ? undefined : toggleMdCheckbox}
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
                  readOnly={isTabReadOnly(activeTab)}
                  onChangeContent={(val) => {
                    if (!isTabReadOnly(activeTab)) patchActiveTab({ content: val });
                  }}
                />
              </Suspense>
            ) : activeTab.mode === "tree" && isJsonPath(activeTab.path) ? (
              <JsonTreeViewer key={activeTab.path} content={activeTab.content} />
            ) : (
              <div className="flex h-full flex-col gap-2">
                {isLogPath(activeTab.path) && (
                  <div className="flex items-center gap-1.5">
                    <input
                      type="search"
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
                    {!activeTab.truncatedInfo && (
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
                    )}
                  </div>
                )}
                <div className="relative min-h-0 flex-1 overflow-hidden rounded border" style={{ borderColor: "var(--border-subtle)" }}>
                  {renderFindBar()}
                  <CodeMirror
                    ref={cmRef}
                    value={filteredLogInfo ? filteredLogInfo.text : activeTab.content}
                    readOnly={Boolean(filteredLogInfo) || isTabReadOnly(activeTab)}
                    theme={cmTheme}
                    extensions={cmExtensions}
                    onChange={(val) => {
                      if (!filteredLogInfo && !isTabReadOnly(activeTab)) patchActiveTab({ content: val });
                    }}
                    height="100%"
                    basicSetup={{
                      lineNumbers: true,
                      foldGutter: true,
                      highlightActiveLine: true,
                      searchKeymap: false,
                    }}
                  />
                </div>
              </div>
            )}
          </div>
        </div>
      ) : (
        <div
          className="praxis-studio-canvas flex min-w-0 flex-1 flex-col items-center justify-center p-6 text-center"
          style={{ color: "var(--text-muted)" }}
        >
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
