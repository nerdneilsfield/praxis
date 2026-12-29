import React, { useEffect, useId, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import { Check, ChevronDown, ChevronUp, Code2, Copy, Download, Eye, Maximize2, Pin, X } from "lucide-react";
import { fileDrag, downloadDragProps } from "../utils/fileDrag";
import { rawWorkspaceFileUrl } from "../rpc/auth";
import { useAppStore } from "../stores/app";
import {
  ResponsiveViewportBar,
  viewportContainerStyle,
  type ViewportPresetId,
} from "./PinnedAppsModal";
import { ZoomLightbox } from "./ZoomLightbox";
import { copyText } from "@/utils/clipboard";
import { useHighlighter } from "@/utils/useHighlighter";
import {
  isDrivePath, isExternalWorkspacePath, isRasterImagePath, isSvgPath,
  normalizeWorkspacePath, parseWorkspaceLinkTarget, type ResolvedFileTarget,
} from "../utils/workspacePath";

const BARE_FILE_URL_RE = /(?:(?:file:\/\/(?:localhost)?)\/|(?<![^\s（(【：])(?:~|\.\.)?\/)[^\s<>[\]"`'，。、；：！？（）【】《》]+/gi;

function trimTrailingFileUrlPunct(raw: string): string {
  let out = raw;
  while (out.length > 0) {
    const last = out[out.length - 1];
    if (last === "." || last === "," || last === ";" || last === "!" || last === "?") {
      out = out.slice(0, -1);
      continue;
    }
    if (last === ")") {
      const opens = (out.match(/\(/g) ?? []).length;
      const closes = (out.match(/\)/g) ?? []).length;
      if (closes > opens) {
        out = out.slice(0, -1);
        continue;
      }
    }
    break;
  }
  return out;
}

/** Auto-link bare `file:///...` paths in plain text nodes (remark-gfm only links http/https). */
function remarkFileLinks() {
  return (tree: any) => {
    const visit = (node: any) => {
      if (!node || !Array.isArray(node.children)) return;
      if (node.type === "link" || node.type === "linkReference" || node.type === "code" || node.type === "inlineCode") {
        return;
      }
      const nextChildren: any[] = [];
      let changed = false;
      for (const child of node.children) {
        if (child?.type === "text" && typeof child.value === "string" && child.value.includes("/")) {
          const text: string = child.value;
          BARE_FILE_URL_RE.lastIndex = 0;
          let lastIdx = 0;
          let matchedAny = false;
          let m: RegExpExecArray | null;
          while ((m = BARE_FILE_URL_RE.exec(text)) !== null) {
            const cleaned = trimTrailingFileUrlPunct(m[0]);
            if (!/^(?:file:\/\/|~\/|\.\.\/|\/[^/]+[/.])/i.test(cleaned)) continue;
            matchedAny = true;
            if (m.index > lastIdx) {
              nextChildren.push({ type: "text", value: text.slice(lastIdx, m.index) });
            }
            nextChildren.push({
              type: "link",
              url: cleaned,
              children: [{ type: "text", value: cleaned }],
            });
            lastIdx = m.index + cleaned.length;
          }
          if (matchedAny) {
            changed = true;
            if (lastIdx < text.length) {
              nextChildren.push({ type: "text", value: text.slice(lastIdx) });
            }
            continue;
          }
        }
        visit(child);
        nextChildren.push(child);
      }
      if (changed) {
        node.children = nextChildren;
      }
    };
    visit(tree);
  };
}

function praxisUrlTransform(url: string): string {
  const trimmed = url.trim();
  if (/^file:\/\//i.test(trimmed)) {
    return trimmed;
  }
  return defaultUrlTransform(url);
}

const REMARK_PLUGINS = [remarkGfm, remarkFileLinks];
const MATH_PLUGINS = [remarkGfm, remarkMath, remarkFileLinks];

// Match code and escapes first so their contents never become math delimiters.
const CHAT_MATH = new RegExp([
  /^(?: {4}|\t)[^\n]*/,
  // A list's code block also ends when the next paragraph leaves the list.
  /^ {0,3}(?:[-+*]|\d+[.)])[ \t]+(?<listFence>~{3,}|`{3,})(?<listInfo>[^\n]*)\n[\s\S]*?(?:^[ \t]+\k<listFence>[~`]*[ \t\r]*$|(?=^\S)|(?![\s\S]))/,
  /^(?<quote>(?: {0,3}>[ \t]?)*?) {0,3}(?<fence>~{3,}|`{3,})(?<info>[^\n]*)\n[\s\S]*?(?:^\k<quote> {0,3}\k<fence>[~`]*[ \t\r]*$|(?![\s\S]))/,
  /(?<ticks>`+)(?!`)[\s\S]*?(?<!`)\k<ticks>(?!`)/,
  /\\[\\$`]/,
  /(?<![./\\~])\\\((?<inline>.+?)\\\)(?![\\/])/,
  /(?<![./\\~])\\\[(?<display>[\s\S]+?)\\\](?![\\/])/,
  /^ {0,3}\$\$(?<block>(?:(?!\$\$)[\s\S])+?)\$\$[ \t\r]*$/,
  /(?<dollar>\${1,2})(?![$\s])(?:\\.|[^$\\\n])+(?<!\s)\k<dollar>(?![$\d])/,
  /(?<literal>\$)/,
].map(pattern => pattern.source).join("|"), "gm");

function* chatMathMatches(text: string, includeLiteral = false) {
  if (!/\$|\\[([]|(?:~{3,}|`{3,})[ \t]*(?:math|katex)\b/i.test(text)) return;
  for (const match of text.matchAll(CHAT_MATH)) {
    const { inline, display, block, dollar, info, listInfo } = match.groups!;
    if ((includeLiteral && match.groups!.literal) || inline || display || block || dollar || /^(math|katex)(?:\s|$)/i.test((info ?? listInfo)?.trim() ?? "")) {
      yield match;
    }
  }
}

export function hasChatMath(text: string): boolean {
  return !chatMathMatches(text).next().done;
}

export function normalizeChatMath(text: string): string {
  let result = "";
  let end = 0;
  for (const match of chatMathMatches(text, true)) {
    const { inline, display, block, info } = match.groups!;
    const raw = match[0];
    result += text.slice(end, match.index);
    if (match.groups!.literal) result += "\\$";
    else if (inline) result += "$" + inline + "$";
    else if (display || block) {
      const endIndex = match.index! + raw.length;
      if (display && match.index && text[match.index - 1] !== "\n") result += "\n";
      result += "$$\n" + (display ?? block).trim() + "\n$$";
      if (display && endIndex < text.length && text[endIndex] !== "\n") result += "\n";
    } else if (info || match.groups!.listInfo) result += raw.replace(/^(.*?)(math|katex)(?=\s|$)/i, "$1math");
    else result += raw;
    end = match.index! + raw.length;
  }
  return result + text.slice(end);
}

const EMPTY_REHYPE_PLUGINS: Array<any> = [];

let katexLoadPromise: Promise<void> | null = null;
let katexRehypePlugins: Array<any> | null = null;

function loadKatex(): Promise<void> {
  if (!katexLoadPromise) {
    katexLoadPromise = Promise.all([
      import("rehype-katex"),
      import("katex/dist/katex.min.css"),
    ])
      .then(([mod]) => {
        katexRehypePlugins = [[mod.default, { strict: false, throwOnError: false }]];
      })
      .catch((err) => {
        katexLoadPromise = null;
        throw err;
      });
  }
  return katexLoadPromise;
}

// Lazy-loaded mermaid singleton: 0 kB on initial boot until a diagram renders.
let mermaidPromise: Promise<typeof import("mermaid")["default"]> | null = null;
let mermaidInitializedKey: string | null = null;

function loadMermaid() {
  if (!mermaidPromise) {
    mermaidPromise = import("mermaid").then((m) => m.default);
  }
  return mermaidPromise;
}

// Bounded LRU caches so virtualized timeline remounts are instant with zero layout flash.
const MERMAID_CACHE_MAX = 128;
const HLJS_CACHE_MAX = 256;
const mermaidSvgCache = new Map<string, string>();
const hljsCache = new Map<string, string>();

function lruGet<V>(map: Map<string, V>, key: string): V | undefined {
  const val = map.get(key);
  if (val !== undefined) {
    map.delete(key);
    map.set(key, val);
  }
  return val;
}

function lruSet<V>(map: Map<string, V>, key: string, val: V, max: number): void {
  if (map.has(key)) map.delete(key);
  map.set(key, val);
  if (map.size > max) {
    const first = map.keys().next().value;
    if (first !== undefined) map.delete(first);
  }
}

function resolvePaletteMermaidVars(theme: "dark" | "light") {
  const cs = typeof document !== "undefined" ? getComputedStyle(document.documentElement) : null;
  const get = (name: string, fallback: string) => cs?.getPropertyValue(name).trim() || fallback;
  return {
    darkMode: theme === "dark",
    background: get("--bg-code", theme === "dark" ? "#14171c" : "#f5f3ec"),
    primaryColor: get("--accent-soft", theme === "dark" ? "#17303d" : "#e3ecf1"),
    primaryTextColor: get("--text-primary", theme === "dark" ? "#f2f0ea" : "#262626"),
    primaryBorderColor: get("--accent", theme === "dark" ? "#6fb3d2" : "#165e83"),
    secondaryColor: get("--ok-soft", theme === "dark" ? "#17332b" : "#dfede8"),
    secondaryBorderColor: get("--ok", theme === "dark" ? "#68be8d" : "#006e54"),
    tertiaryColor: get("--signal-soft", theme === "dark" ? "#3d2517" : "#fbe6d9"),
    tertiaryBorderColor: get("--signal", theme === "dark" ? "#f08354" : "#eb6101"),
    lineColor: get("--text-secondary", theme === "dark" ? "#b9b8b3" : "#545351"),
    textColor: get("--text-primary", theme === "dark" ? "#f2f0ea" : "#262626"),
    fontFamily: get("--font-sans", "sans-serif"),
  };
}

/**
 * Split streaming Markdown into stable completed blocks + trailing active block.
 * Completed blocks are memoized independently so streaming a 5,000-word answer
 * runs in O(1) per chunk instead of O(N^2) full-document re-parses.
 */
export function splitMarkdownBlocks(src: string): string[] {
  const lines = src.split("\n");
  const blocks: string[] = [];
  let current: string[] = [];
  let inFence = false;
  let fence = "";
  let inMath = false;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const fenceMatch = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
    if (fenceMatch) {
      if (!inFence) {
        inFence = true;
        fence = fenceMatch[1];
      } else if (fenceMatch[1].startsWith(fence) && !fenceMatch[2].trim()) {
        inFence = false;
        fence = "";
      }
      current.push(line);
      continue;
    }
    if (!inFence && /^\s*\$\$\s*$/.test(line)) {
      inMath = !inMath;
      current.push(line);
      continue;
    }
    if (!inFence && !inMath && line.trim() === "") {
      if (current.length > 0) {
        blocks.push(current.join("\n"));
        current = [];
      }
      continue;
    }
    current.push(line);
  }
  if (current.length > 0) {
    blocks.push(current.join("\n"));
  }
  return blocks;
}

function extractSvgDimensions(svg: string): { width: number; height: number } | null {
  const m = /<svg\b[^>]*\bviewBox=["']\s*[-\d.]+\s+[-\d.]+\s+([\d.]+)\s+([\d.]+)\s*["']/i.exec(svg);
  if (!m) return null;
  const width = Number(m[1]);
  const height = Number(m[2]);
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return null;
  }
  return { width, height };
}

const MermaidBlock: React.FC<{ code: string; streaming?: boolean }> = React.memo(
  ({ code, streaming }) => {
    const theme = useAppStore((s) => s.theme);
    const palette = useAppStore((s) => s.palette);
    const uid = useId().replace(/[:]/g, "_");
    const cacheKey = `${palette}\0${theme}\0${code}`;
    const cached = lruGet(mermaidSvgCache, cacheKey) ?? null;

    const [svg, setSvg] = useState<string | null>(cached);
    const [error, setError] = useState<string | null>(null);
    const [showSource, setShowSource] = useState(false);
    const [zoomed, setZoomed] = useState(false);
    const [copied, setCopied] = useState(false);
    const svgDims = useMemo(() => (svg ? extractSvgDimensions(svg) : null), [svg]);

    useEffect(() => {
      if (streaming) return;
      const hit = lruGet(mermaidSvgCache, cacheKey);
      if (hit) {
        setSvg(hit);
        setError(null);
        return;
      }
      let cancelled = false;
      void loadMermaid()
        .then((mermaid) => {
          if (cancelled) return;
          const initKey = `${palette}:${theme}`;
          if (mermaidInitializedKey !== initKey) {
            mermaidInitializedKey = initKey;
            mermaid.initialize({
              startOnLoad: false,
              securityLevel: "strict",
              theme: "base",
              themeVariables: resolvePaletteMermaidVars(theme),
            });
          }
          return mermaid.render(`mmd_${uid}_${Date.now()}`, code);
        })
        .then((res) => {
          if (!cancelled && res) {
            lruSet(mermaidSvgCache, cacheKey, res.svg, MERMAID_CACHE_MAX);
            setSvg(res.svg);
            setError(null);
          }
        })
        .catch((err) => {
          if (!cancelled) {
            setSvg(null);
            setError(err instanceof Error ? err.message : String(err));
          }
        });
      return () => {
        cancelled = true;
      };
    }, [code, theme, palette, uid, cacheKey, streaming]);

    const copySource = async () => {
      if (await copyText(code)) {
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      } else {
        useAppStore.getState().pushToast("warn", "无法写入剪贴板");
      }
    };

    const downloadSvg = () => {
      if (!svg) return;
      const blob = new Blob([svg], { type: "image/svg+xml;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "diagram.svg";
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    };

    return (
      <div
        className="my-2.5 overflow-hidden rounded-md border"
        style={{ borderColor: "var(--border-default)", background: "var(--bg-code)" }}
      >
        <div
          className="flex items-center justify-between border-b px-2.5 py-1 text-xs"
          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
        >
          <span className="mono">{streaming ? "mermaid (流式生成中)" : "mermaid"}</span>
          <div className="flex items-center gap-1">
            {!streaming && (
              <button
                type="button"
                onClick={() => setShowSource((v) => !v)}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                title={showSource ? "查看图表" : "查看源码"}
              >
                {showSource ? <Eye size={13} /> : <Code2 size={13} />}
                <span>{showSource ? "图表" : "源码"}</span>
              </button>
            )}
            {svg && !streaming && (
              <>
                <button
                  type="button"
                  onClick={() => setZoomed(true)}
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  title="放大预览"
                >
                  <Maximize2 size={13} />
                </button>
                <button
                  type="button"
                  onClick={downloadSvg}
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  title="导出 SVG"
                >
                  <Download size={13} />
                </button>
              </>
            )}
            <button
              type="button"
              onClick={() => void copySource()}
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
              title="复制源码"
            >
              {copied ? <Check size={13} /> : <Copy size={13} />}
            </button>
          </div>
        </div>

        {streaming || showSource || error || !svg ? (
          <div className="p-3">
            {error && !streaming && (
              <div className="mb-2 text-xs" style={{ color: "var(--warn)" }}>
                Mermaid 渲染回退: {error}
              </div>
            )}
            <pre className="mono m-0 overflow-x-auto text-xs leading-relaxed">
              <code>{code}</code>
            </pre>
          </div>
        ) : (
          <div className="overflow-x-auto p-3">
            <div className="mx-auto w-fit" dangerouslySetInnerHTML={{ __html: svg }} />
          </div>
        )}

        <ZoomLightbox
          open={zoomed && Boolean(svg)}
          onClose={() => setZoomed(false)}
          title="mermaid"
          onDownload={downloadSvg}
          extraActions={
            <button
              type="button"
              onClick={() => setShowSource((v) => !v)}
              className="inline-flex h-7 items-center gap-1 rounded border border-white/15 bg-white/5 px-2 text-[11px] hover:bg-white/15"
              title={showSource ? "查看图表" : "查看源码"}
            >
              {showSource ? <Eye size={12} /> : <Code2 size={12} />}
              <span>{showSource ? "图表" : "源码"}</span>
            </button>
          }
        >
          {showSource ? (
            <div
              className="max-w-4xl rounded-lg border p-4 shadow-2xl"
              style={{
                background: "var(--bg-surface)",
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
              }}
            >
              <pre className="mono m-0 max-h-[75vh] overflow-auto text-xs leading-relaxed">
                <code>{code}</code>
              </pre>
            </div>
          ) : (
            <div
              className="rounded-lg p-6 shadow-2xl"
              style={{
                background: "var(--bg-surface)",
                width: svgDims ? `${Math.ceil(svgDims.width) + 48}px` : undefined,
                height: svgDims ? `${Math.ceil(svgDims.height) + 48}px` : undefined,
              }}
            >
              <div
                className="h-full w-full [&>svg]:h-full [&>svg]:w-full [&>svg]:max-w-none"
                dangerouslySetInnerHTML={{ __html: svg ?? "" }}
              />
            </div>
          )}
        </ZoomLightbox>
      </div>
    );
  },
);
MermaidBlock.displayName = "MermaidBlock";

export const InteractiveReply = React.lazy(() => import("../features/replies/InteractiveReply"));

const CODE_PREVIEW_MAX_LINES = 28;

function buildPreviewSrcDoc(lang: string, code: string): string {
  if (lang === "svg") {
    return [
      "<!doctype html>",
      '<html><head><meta charset="utf-8">',
      "<style>html,body{margin:0;padding:16px;min-height:100vh;box-sizing:border-box;display:flex;align-items:center;justify-content:center;background:transparent;overflow:auto;}svg{max-width:100%;height:auto;}</style>",
      "</head><body>",
      code,
      "</body></html>",
    ].join("");
  }
  return code;
}

function extractPreviewTitle(lang: string, code: string): string {
  const m = /<title[^>]*>([^<]+)<\/title>/i.exec(code);
  if (m?.[1]?.trim()) return m[1].trim();
  return lang === "svg" ? "SVG 图形微应用" : "HTML 微应用";
}

const CodeBlock: React.FC<{ language?: string; code: string; streaming?: boolean }> = React.memo(
  ({ language, code, streaming }) => {
    const [copied, setCopied] = useState(false);
    const [expanded, setExpanded] = useState(false);
    const [fullscreen, setFullscreen] = useState(false);
    const [previewing, setPreviewing] = useState(false);
    const [viewport, setViewport] = useState<ViewportPresetId>("desktop");

    const langLower = language?.toLowerCase() ?? "";
    const isPreviewable = langLower === "html" || langLower === "htm" || langLower === "svg";

    const lineCount = useMemo(() => (code ? code.split("\n").length : 0), [code]);
    const isLong = lineCount > CODE_PREVIEW_MAX_LINES;

    const previewSrcDoc = useMemo(
      () => (isPreviewable && (previewing || fullscreen) ? buildPreviewSrcDoc(langLower, code) : ""),
      [isPreviewable, previewing, fullscreen, langLower, code],
    );

    useEffect(() => {
      if (!fullscreen) return;
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          e.stopImmediatePropagation();
          setFullscreen(false);
        }
      };
      window.addEventListener("keydown", onKeyDown, true);
      return () => window.removeEventListener("keydown", onKeyDown, true);
    }, [fullscreen]);

    const canHighlight = !streaming && !!language && code.length <= 24_000;
    const hljs = useHighlighter(canHighlight);
    const highlighted = useMemo(() => {
      if (!canHighlight || !hljs) return null;
      const lang = language.toLowerCase();
      if (!hljs.getLanguage(lang)) return null;
      const cacheKey = `${lang}\0${code}`;
      const hit = lruGet(hljsCache, cacheKey);
      if (hit !== undefined) return hit;
      try {
        const html = hljs.highlight(code, { language: lang, ignoreIllegals: true }).value;
        lruSet(hljsCache, cacheKey, html, HLJS_CACHE_MAX);
        return html;
      } catch {
        return null;
      }
    }, [code, language, canHighlight, hljs]);

    const copy = async () => {
      if (await copyText(code)) {
        setCopied(true);
        setTimeout(() => setCopied(false), 1400);
      } else {
        useAppStore.getState().pushToast("warn", "无法写入剪贴板");
      }
    };

    const downloadPreviewSource = () => {
      if (!isPreviewable) return;
      const isSvg = langLower === "svg";
      const blob = new Blob([code], {
        type: isSvg ? "image/svg+xml;charset=utf-8" : "text/html;charset=utf-8",
      });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = isSvg ? "graphic.svg" : "preview.html";
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    };

    const pinAsMicroApp = () => {
      if (!isPreviewable) return;
      const previewDoc = buildPreviewSrcDoc(langLower, code);
      useAppStore.getState().pinApp({
        title: extractPreviewTitle(langLower, code),
        kind: "html",
        html: previewDoc,
      });
      useAppStore.getState().pushToast("ok", "已固定到微应用");
    };

    return (
      <div
        className="my-2.5 overflow-hidden rounded-md border"
        style={{ borderColor: "var(--border-default)", background: "var(--bg-code)" }}
      >
        <div
          className="flex items-center justify-between border-b px-2.5 py-1 text-xs"
          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
        >
          <span className="mono">
            {language || "text"}
            {isLong ? ` · ${lineCount} 行` : ""}
          </span>
          <div className="flex items-center gap-1">
            {isPreviewable && !streaming && (
              <>
                {previewing && (
                  <ResponsiveViewportBar value={viewport} onChange={setViewport} compact />
                )}
                <button
                  type="button"
                  onClick={() => setPreviewing((v) => !v)}
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={
                    previewing
                      ? { background: "var(--accent-soft)", color: "var(--accent)" }
                      : undefined
                  }
                  title={previewing ? "查看代码" : "沙箱预览"}
                >
                  {previewing ? <Code2 size={13} /> : <Eye size={13} />}
                  <span>{previewing ? "代码" : "预览"}</span>
                </button>
                <button
                  type="button"
                  onClick={pinAsMicroApp}
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  title="固定为微应用"
                >
                  <Pin size={13} />
                  <span className="hidden sm:inline">固定</span>
                </button>
                <button
                  type="button"
                  onClick={downloadPreviewSource}
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  title={langLower === "svg" ? "下载 SVG" : "下载 HTML"}
                >
                  <Download size={13} />
                </button>
              </>
            )}
            {(isLong || (isPreviewable && !streaming)) && (
              <button
                type="button"
                onClick={() => setFullscreen(true)}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                title={isPreviewable && previewing ? "全屏预览" : "全屏查看代码"}
              >
                <Maximize2 size={13} />
              </button>
            )}
            <button
              type="button"
              onClick={() => void copy()}
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
            >
              {copied ? <Check size={13} /> : <Copy size={13} />}
              <span>{copied ? "已复制" : "复制"}</span>
            </button>
          </div>
        </div>
        {isPreviewable && previewing && !streaming ? (
          <div
            className="overflow-x-auto p-2"
            style={{
              background:
                viewport !== "desktop"
                  ? "var(--bg-shell)"
                  : langLower === "svg"
                    ? "repeating-conic-gradient(var(--bg-surface) 0% 25%, var(--bg-canvas) 0% 50%) 50% / 16px 16px"
                    : "#ffffff",
            }}
          >
            <div
              className="overflow-hidden rounded transition-[width]"
              style={{
                ...viewportContainerStyle(viewport),
                background:
                  langLower === "svg"
                    ? "repeating-conic-gradient(var(--bg-surface) 0% 25%, var(--bg-canvas) 0% 50%) 50% / 16px 16px"
                    : "#ffffff",
                boxShadow: viewport !== "desktop" ? "0 4px 18px rgba(0,0,0,0.18)" : undefined,
              }}
            >
              <iframe
                sandbox="allow-scripts"
                srcDoc={previewSrcDoc}
                title={`${langLower.toUpperCase()} 预览`}
                className="h-[360px] w-full rounded border-0 bg-transparent"
              />
            </div>
          </div>
        ) : (
          <pre
            className={`mono m-0 p-3 text-xs leading-relaxed ${
              isLong && !expanded ? "max-h-[480px] overflow-auto" : "overflow-x-auto"
            }`}
          >
            {highlighted ? (
              <code className="hljs" dangerouslySetInnerHTML={{ __html: highlighted }} />
            ) : (
              <code>{code}</code>
            )}
          </pre>
        )}
        {isLong && !(isPreviewable && previewing && !streaming) && (
          <div
            className="flex items-center justify-between border-t px-2.5 py-1 text-xs"
            style={{
              borderColor: "var(--border-subtle)",
              background: "var(--bg-surface)",
              color: "var(--text-secondary)",
            }}
          >
            <button
              type="button"
              onClick={() => setExpanded((v) => !v)}
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-medium hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--accent)" }}
            >
              {expanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
              <span>{expanded ? "收起" : `展开全部 (${lineCount} 行)`}</span>
            </button>
            <button
              type="button"
              onClick={() => setFullscreen(true)}
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
            >
              <Maximize2 size={12} />
              <span>全屏查看</span>
            </button>
          </div>
        )}
        {fullscreen &&
          typeof document !== "undefined" &&
          createPortal(
            <div
              role="dialog"
              aria-modal="true"
              aria-label={`全屏${isPreviewable && previewing ? "预览" : "代码查看"} (${language || "text"})`}
              className="fixed inset-0 z-[120] flex items-center justify-center bg-black/75 p-3 backdrop-blur-xs sm:p-6"
              onClick={() => setFullscreen(false)}
            >
              <div
                className="flex h-[88dvh] max-h-[92dvh] w-full max-w-6xl flex-col overflow-hidden rounded-xl border shadow-2xl"
                style={{
                  background: "var(--bg-code)",
                  borderColor: "var(--border-strong)",
                  color: "var(--text-primary)",
                }}
                onClick={(e) => e.stopPropagation()}
              >
                <div
                  className="flex shrink-0 items-center justify-between border-b px-3.5 py-2 text-xs"
                  style={{
                    borderColor: "var(--border-subtle)",
                    background: "var(--bg-surface)",
                    color: "var(--text-secondary)",
                  }}
                >
                  <span className="mono font-medium" style={{ color: "var(--text-primary)" }}>
                    {language || "text"} · {lineCount} 行
                  </span>
                  <div className="flex items-center gap-1.5">
                    {isPreviewable && !streaming && (
                      <>
                        {previewing && (
                          <ResponsiveViewportBar value={viewport} onChange={setViewport} />
                        )}
                        <div
                          className="inline-flex rounded border p-0.5"
                          style={{ borderColor: "var(--border-default)", background: "var(--bg-canvas)" }}
                        >
                          <button
                            type="button"
                            onClick={() => setPreviewing(false)}
                            className="inline-flex items-center gap-1 rounded px-2 py-0.5"
                            style={
                              !previewing
                                ? { background: "var(--accent-soft)", color: "var(--accent)" }
                                : undefined
                            }
                          >
                            <Code2 size={12} />
                            <span>代码</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => setPreviewing(true)}
                            className="inline-flex items-center gap-1 rounded px-2 py-0.5"
                            style={
                              previewing
                                ? { background: "var(--accent-soft)", color: "var(--accent)" }
                                : undefined
                            }
                          >
                            <Eye size={12} />
                            <span>预览</span>
                          </button>
                        </div>
                        <button
                          type="button"
                          onClick={pinAsMicroApp}
                          className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                          style={{ borderColor: "var(--border-default)" }}
                          title="固定为微应用"
                        >
                          <Pin size={13} />
                          <span>固定为微应用</span>
                        </button>
                        <button
                          type="button"
                          onClick={downloadPreviewSource}
                          className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                          style={{ borderColor: "var(--border-default)" }}
                          title={langLower === "svg" ? "下载 SVG" : "下载 HTML"}
                        >
                          <Download size={13} />
                          <span>下载</span>
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      onClick={() => void copy()}
                      className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-default)" }}
                    >
                      {copied ? <Check size={13} /> : <Copy size={13} />}
                      <span>{copied ? "已复制" : "复制"}</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setFullscreen(false)}
                      className="rounded border p-1 hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-default)" }}
                      title="关闭 (Esc)"
                      aria-label="关闭全屏预览"
                    >
                      <X size={14} />
                    </button>
                  </div>
                </div>
                {isPreviewable && previewing && !streaming ? (
                  <div
                    className={`min-h-0 flex-1 overflow-auto ${viewport !== "desktop" ? "p-3" : ""}`}
                    style={{
                      background:
                        viewport !== "desktop"
                          ? "var(--bg-shell)"
                          : langLower === "svg"
                            ? "repeating-conic-gradient(var(--bg-surface) 0% 25%, var(--bg-canvas) 0% 50%) 50% / 16px 16px"
                            : "#ffffff",
                    }}
                  >
                    <div
                      className="h-full overflow-hidden rounded transition-[width]"
                      style={{
                        ...viewportContainerStyle(viewport),
                        background:
                          langLower === "svg"
                            ? "repeating-conic-gradient(var(--bg-surface) 0% 25%, var(--bg-canvas) 0% 50%) 50% / 16px 16px"
                            : "#ffffff",
                        boxShadow: viewport !== "desktop" ? "0 8px 28px rgba(0,0,0,0.28)" : undefined,
                      }}
                    >
                      <iframe
                        sandbox="allow-scripts"
                        srcDoc={previewSrcDoc}
                        title={`${langLower.toUpperCase()} 全屏预览`}
                        className="h-full w-full border-0 bg-transparent"
                      />
                    </div>
                  </div>
                ) : (
                  <pre className="mono m-0 min-h-0 flex-1 overflow-auto p-4 text-xs leading-relaxed">
                    {highlighted ? (
                      <code className="hljs" dangerouslySetInnerHTML={{ __html: highlighted }} />
                    ) : (
                      <code>{code}</code>
                    )}
                  </pre>
                )}
              </div>
            </div>,
            document.body,
          )}
      </div>
    );
  },
);
CodeBlock.displayName = "CodeBlock";

const MarkdownImage: React.FC<
  React.ImgHTMLAttributes<HTMLImageElement> & {
    downloadUrl: string;
    downloadName: string;
  }
> = ({ src, alt, downloadUrl, downloadName, className, ...props }) => {
  const [open, setOpen] = useState(false);
  return (
    <>
      <img
        src={src}
        alt={alt ?? ""}
        loading="lazy"
        onClick={() => {
          if (src) setOpen(true);
        }}
        className={`${className ? `${className} ` : ""}cursor-zoom-in transition-opacity hover:opacity-90`}
        title="点击放大预览"
        {...downloadDragProps(downloadUrl, downloadName)}
        {...props}
      />
      <ZoomLightbox
        open={open && Boolean(src)}
        onClose={() => setOpen(false)}
        title={alt || downloadName}
        downloadUrl={downloadUrl}
        downloadName={downloadName}
      >
        <img src={src} alt={alt ?? ""} className="block max-w-none select-none" draggable={false} />
      </ZoomLightbox>
    </>
  );
};

// Code examples stay literal. Only treat a list of standalone local paths as images.
function codeImagePaths(code: string, workspace: string, baseDir: string) {
  const images = [];
  for (const line of code.split("\n")) {
    const label = line.trim();
    if (!label) continue;
    const quoted = /^(["'])(.+)\1$/.exec(label);
    const source = quoted?.[2] ?? label;
    if (!isRasterImagePath(source) && !isSvgPath(source)) return;
    if (/^[/\\]{2}|[<>|;="]/.test(source)) return;
    const fileUri = /^file:\/\/(?:localhost)?\/(?!\/)/i.test(source);
    if (!fileUri && !isDrivePath(source) && /^[a-z][\w+.-]*:/i.test(source)) return;
    // A bare word followed by whitespace is ambiguous with a shell command.
    // Accept whitespace inside quotes or after an explicit directory prefix.
    if (!quoted && /^[^/\\\s]+\s/.test(source)) return;
    const path = normalizeWorkspacePath(source, workspace, baseDir, true);
    if (/[\x00-\x1f]/.test(path) || (!isDrivePath(path) && /^[a-z][\w+.-]*:/i.test(path))) return;
    images.push({ label, path });
  }
  return images.length ? images : undefined;
}

function CodeImage({ label, path, workspace, onOpen }: {
  label: string;
  path: string;
  workspace: string;
  onOpen: () => void;
}) {
  const [failed, setFailed] = useState(false);
  const external = isExternalWorkspacePath(path);
  const name = path.split("/").pop()!;
  return (
    <span className="my-2 block max-w-full rounded-md border border-[var(--border-subtle)] bg-[var(--bg-code)] p-2">
      {!external && !failed && (
        <MarkdownImage
          src={rawWorkspaceFileUrl(workspace, path)}
          alt={name}
          className="mx-auto mb-1 block max-h-[min(50dvh,420px)] object-contain"
          downloadUrl={rawWorkspaceFileUrl(workspace, path, true)}
          downloadName={name}
          onError={() => setFailed(true)}
        />
      )}
      <span className="flex items-center gap-2 text-xs">
        <button type="button" onClick={onOpen} {...fileDrag(workspace, path)} title="在文件工作台中打开"
          className="mono min-w-0 flex-1 break-all text-left text-[var(--accent)] hover:underline">
          {external && <span className="mr-1"><Eye size={14} className="mr-1 inline"/>只读预览</span>}
          {failed && <span className="mr-1 text-[var(--text-muted)]">图片加载失败</span>}
          {label}
        </button>
        <button type="button" className="shrink-0 rounded p-1.5 hover:bg-[var(--bg-hover)]"
          title="复制图片路径" aria-label="复制图片路径" onClick={async () => {
            const ok = await copyText(label);
            useAppStore.getState().pushToast(ok ? "ok" : "warn", ok ? "已复制图片路径" : "无法写入剪贴板");
          }}><Copy size={14}/></button>
      </span>
    </span>
  );
}

export interface RichMarkdownProps {
  onAppendReply?: (value:string) => void;
  content: string;
  workspace?: string;
  filePath?: string;
  streaming?: boolean;
  onOpenWorkspaceLink?: (relPath: string, line?: number | null) => void;
  onToggleCheckbox?: (checkboxIndex: number) => void;
}

const SingleMarkdownBlock: React.FC<{
  onAppendReply?: (value:string) => void;
  content: string;
  workspace?: string;
  baseDir: string;
  streaming?: boolean;
  katexReady?: boolean;
  onOpenWorkspaceLink?: (relPath: string, line?: number | null) => void;
  onToggleCheckbox?: (checkboxIndex: number) => void;
}> = React.memo(({ content, workspace, baseDir, streaming, onAppendReply, katexReady, onOpenWorkspaceLink, onToggleCheckbox }) => {
  let checkboxCounter = 0;
  const rehypePlugins =
    katexReady && katexRehypePlugins
      ? katexRehypePlugins
      : EMPTY_REHYPE_PLUGINS;

  const dragFileTarget = (href: string) => {
    if (!workspace || /^(?!file:)[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith("//")) return {};
    const { path } = parseWorkspaceLinkTarget(href, workspace, baseDir, true);
    return path ? fileDrag(workspace, path) : {};
  };

  const openFileTarget = (rawTarget: string | ResolvedFileTarget) => {
    const st = useAppStore.getState();
    const targetWs = workspace || st.selectedWorkspace || st.defaultWorkspace || "";
    const target = typeof rawTarget === "string"
      ? parseWorkspaceLinkTarget(rawTarget, targetWs || undefined, baseDir, true)
      : rawTarget;
    if (!target.path) return;
    if (onOpenWorkspaceLink) {
      onOpenWorkspaceLink(target.path, target.line);
      return;
    }
    if (targetWs) {
      st.openWorkspaceFile({
        workspace: targetWs,
        path: target.path,
        mode: target.line ? "source" : "preview",
        line: target.line,
      });
    }
  };

  return (
    <ReactMarkdown
      remarkPlugins={katexReady ? MATH_PLUGINS : REMARK_PLUGINS}
      rehypePlugins={rehypePlugins}
      urlTransform={praxisUrlTransform}
      components={{
        code({ node, className, children, ...props }) {
          const isInlineMath = Boolean(className && /\bmath-inline\b/.test(className));
          const match = /language-([^\s]+)/.exec(className || "");
          const text = String(children);
          const raw = text.replace(/\n$/, "");
          const lang = match?.[1]?.toLowerCase();
          const isBlock = !isInlineMath && (Boolean(match) || raw.includes("\n"));
          // Fenced nodes get a trailing newline. Same-line triple backticks are code spans.
          const offset = node?.position?.start.offset;
          const fenced = text.endsWith("\n") || (offset != null && content.startsWith("```", offset));
          if (workspace && !streaming && !isInlineMath && fenced &&
              (!lang || /^(?:text|txt|plain|plaintext|paths?|images?|sh|bash|shell|console)$/.test(lang))) {
            const images = codeImagePaths(raw, workspace, baseDir);
            if (images) return images.map(({ label, path }, index) => (
              <CodeImage key={`${index}:${path}`} label={label} path={path} workspace={workspace}
                onOpen={() => openFileTarget({ path, line: null })} />
            ));
          }
          if (!isBlock) {
            const trimmedCode = raw.trim();
            if (/^(?:file:\/\/(?:localhost)?\/|~\/|\.\.\/|\/[^/]+[/.]).+/i.test(trimmedCode)) {
              const mergedClass = className
                ? `${className} cursor-pointer underline decoration-dotted underline-offset-2 hover:decoration-solid`
                : "cursor-pointer underline decoration-dotted underline-offset-2 hover:decoration-solid";
              return (
                <code
                  role="link"
                  tabIndex={0}
                  {...dragFileTarget(trimmedCode)}
                  onClick={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    openFileTarget(trimmedCode);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      e.stopPropagation();
                      openFileTarget(trimmedCode);
                    }
                  }}
                  className={mergedClass}
                  title="在文件工作台中打开"
                  {...props}
                >
                  {children}
                </code>
              );
            }
            return (
              <code className={className} {...props}>
                {children}
              </code>
            );
          }
          if (lang === "mermaid") {
            return <MermaidBlock code={raw} streaming={streaming} />;
          }
          if (lang === "praxis" && onAppendReply) {
            const fallback = <CodeBlock language="json" code={raw} />;
            return <React.Suspense fallback={fallback}>
              <InteractiveReply code={raw} fallback={fallback} onAppend={onAppendReply}/>
            </React.Suspense>;
          }
          return <CodeBlock language={lang} code={raw} streaming={streaming} />;
        },
        pre({ children }) {
          return <>{children}</>;
        },
        img({ src, alt, ...props }) {
          let resolvedSrc = src ?? "";
          let downloadUrl = resolvedSrc;
          let downloadName = alt || "image";
          if (
            workspace &&
            resolvedSrc &&
            !/^(https?:|data:|blob:|\/api\/)/i.test(resolvedSrc)
          ) {
            const clean = resolvedSrc.split(/[?#]/)[0];
            const rel = normalizeWorkspacePath(clean, workspace, baseDir, true);
            if (isExternalWorkspacePath(rel)) {
              return <button className="underline" onClick={() => openFileTarget(clean)}>{alt || rel}</button>;
            }
            resolvedSrc = rawWorkspaceFileUrl(workspace, rel);
            downloadUrl = rawWorkspaceFileUrl(workspace, rel, true);
            downloadName = rel.split("/").pop() || downloadName;
          } else if (resolvedSrc) {
            const clean = resolvedSrc.split(/[?#]/)[0];
            const base = clean.split("/").pop();
            if (base) downloadName = base;
          }
          return (
            <MarkdownImage
              src={resolvedSrc}
              alt={alt ?? ""}
              downloadUrl={downloadUrl}
              downloadName={downloadName}
              {...props}
            />
          );
        },
        table({ children, ...props }) {
          return (
            <div className="my-3 overflow-x-auto">
              <table {...props}>{children}</table>
            </div>
          );
        },
        a({ href, children, ...props }) {
          const isFileLink = Boolean(href && /^file:\/\//i.test(href));
          if (href && (isFileLink || (onOpenWorkspaceLink && !/^(https?:|mailto:|#)/i.test(href)))) {
            return (
              <a
                href={href}
                {...dragFileTarget(href)}
                onClick={(e) => {
                  e.preventDefault();
                  openFileTarget(href);
                }}
                {...props}
              >
                {children}
              </a>
            );
          }
          return (
            <a href={href} target="_blank" rel="noreferrer" {...props}>
              {children}
            </a>
          );
        },
        input({ type, checked, disabled: _disabled, ...props }) {
          if (type === "checkbox") {
            const idx = checkboxCounter++;
            return (
              <input
                {...props}
                type="checkbox"
                checked={Boolean(checked)}
                disabled={!onToggleCheckbox}
                onChange={() => onToggleCheckbox?.(idx)}
                className="mr-1.5 cursor-pointer align-middle disabled:cursor-default"
              />
            );
          }
          return <input type={type} disabled={_disabled} {...props} />;
        },
      }}
    >
      {content}
    </ReactMarkdown>
  );
});
SingleMarkdownBlock.displayName = "SingleMarkdownBlock";

export const RichMarkdown: React.FC<RichMarkdownProps> = React.memo(
  ({ content, workspace, filePath, streaming, onAppendReply, onOpenWorkspaceLink, onToggleCheckbox }) => {
    const needsKatex = useMemo(() => hasChatMath(content), [content]);
    const markdown = useMemo(() => needsKatex ? normalizeChatMath(content) : content, [content, needsKatex]);
    const [katexReady, setKatexReady] = useState(() => katexRehypePlugins !== null);

    useEffect(() => {
      if (!needsKatex) return;
      if (katexRehypePlugins) {
        if (!katexReady) setKatexReady(true);
        return;
      }
      let cancelled = false;
      void loadKatex()
        .then(() => {
          if (!cancelled) setKatexReady(true);
        })
        .catch(() => {});
      return () => {
        cancelled = true;
      };
    }, [needsKatex, katexReady]);

    const baseDir = useMemo(() => {
      if (!filePath) return "";
      const idx = filePath.lastIndexOf("/");
      return idx >= 0 ? filePath.slice(0, idx) : "";
    }, [filePath]);

    // When streaming long text (without interactive checkbox indexing), split into memoized blocks.
    const blocks = useMemo(
      () => (streaming && !onToggleCheckbox ? splitMarkdownBlocks(markdown) : null),
      [markdown, streaming, onToggleCheckbox],
    );

    if (blocks && blocks.length > 1) {
      return (
        <div className="praxis-prose">
          {blocks.map((block, idx) => (
            <SingleMarkdownBlock
              key={idx}
              content={block}
              workspace={workspace}
              baseDir={baseDir}
              streaming={idx === blocks.length - 1}
              katexReady={katexReady && hasChatMath(block)}
              onOpenWorkspaceLink={onOpenWorkspaceLink}
            />
          ))}
        </div>
      );
    }

    return (
      <div className="praxis-prose">
        <SingleMarkdownBlock
          content={markdown}
          onAppendReply={streaming ? undefined : onAppendReply}
          workspace={workspace}
          baseDir={baseDir}
          streaming={streaming}
          katexReady={katexReady && needsKatex}
          onOpenWorkspaceLink={onOpenWorkspaceLink}
          onToggleCheckbox={onToggleCheckbox}
        />
      </div>
    );
  },
);
RichMarkdown.displayName = "RichMarkdown";
