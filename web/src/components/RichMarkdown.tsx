import React, { useEffect, useId, useMemo, useState } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import { Check, Code2, Copy, Download, Eye, Maximize2, X } from "lucide-react";
import { rawWorkspaceFileUrl } from "../rpc/auth";
import { useAppStore } from "../stores/app";
import { copyText } from "@/utils/clipboard";
import { hljs } from "@/utils/hljs";
import { normalizeWorkspacePath, parseWorkspaceLinkTarget } from "../utils/workspacePath";

const BARE_FILE_URL_RE = /file:\/\/(?:localhost)?\/[^\s<>[\]"`'，。、；：！？（）【】《》]+/gi;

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
        if (child?.type === "text" && typeof child.value === "string" && /file:\/\//i.test(child.value)) {
          const text: string = child.value;
          BARE_FILE_URL_RE.lastIndex = 0;
          let lastIdx = 0;
          let matchedAny = false;
          let m: RegExpExecArray | null;
          while ((m = BARE_FILE_URL_RE.exec(text)) !== null) {
            const cleaned = trimTrailingFileUrlPunct(m[0]);
            if (cleaned.length <= "file:///".length) continue;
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

const REMARK_PLUGINS = [remarkGfm, remarkMath, remarkFileLinks];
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
  let fenceChar = "";
  let inMath = false;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const fenceMatch = /^\s*(`{3,}|~{3,})/.exec(line);
    if (fenceMatch) {
      const ch = fenceMatch[1][0];
      if (!inFence) {
        inFence = true;
        fenceChar = ch;
      } else if (ch === fenceChar) {
        inFence = false;
        fenceChar = "";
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
      URL.revokeObjectURL(url);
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

        {zoomed && svg && (
          <div
            className="fixed inset-0 z-50 flex items-center justify-center p-6"
            style={{ background: "rgba(0,0,0,0.72)" }}
            onClick={() => setZoomed(false)}
          >
            <div
              className="relative flex max-h-[90vh] max-w-[92vw] flex-col overflow-hidden rounded-lg border"
              style={{ background: "var(--bg-surface)", borderColor: "var(--border-strong)" }}
              onClick={(e) => e.stopPropagation()}
            >
              <button
                type="button"
                onClick={() => setZoomed(false)}
                className="absolute right-3 top-3 z-10 rounded p-1.5 hover:bg-[var(--bg-hover)]"
                style={{ background: "var(--bg-surface)" }}
                aria-label="关闭"
              >
                <X size={16} />
              </button>
              <div className="min-h-0 flex-1 overflow-auto p-6">
                <div className="mx-auto w-fit" dangerouslySetInnerHTML={{ __html: svg }} />
              </div>
            </div>
          </div>
        )}
      </div>
    );
  },
);
MermaidBlock.displayName = "MermaidBlock";

const CodeBlock: React.FC<{ language?: string; code: string; streaming?: boolean }> = React.memo(
  ({ language, code, streaming }) => {
    const [copied, setCopied] = useState(false);

    const highlighted = useMemo(() => {
      if (streaming || !language || code.length > 24_000) return null;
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
    }, [code, language, streaming]);

    const copy = async () => {
      if (await copyText(code)) {
        setCopied(true);
        setTimeout(() => setCopied(false), 1400);
      } else {
        useAppStore.getState().pushToast("warn", "无法写入剪贴板");
      }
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
          <span className="mono">{language || "text"}</span>
          <button
            type="button"
            onClick={() => void copy()}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
          >
            {copied ? <Check size={13} /> : <Copy size={13} />}
            <span>{copied ? "已复制" : "复制"}</span>
          </button>
        </div>
        <pre className="mono m-0 overflow-x-auto p-3 text-xs leading-relaxed">
          {highlighted ? (
            <code className="hljs" dangerouslySetInnerHTML={{ __html: highlighted }} />
          ) : (
            <code>{code}</code>
          )}
        </pre>
      </div>
    );
  },
);
CodeBlock.displayName = "CodeBlock";

export interface RichMarkdownProps {
  content: string;
  workspace?: string;
  filePath?: string;
  streaming?: boolean;
  onOpenWorkspaceLink?: (relPath: string, line?: number | null) => void;
  onToggleCheckbox?: (checkboxIndex: number) => void;
}

const SingleMarkdownBlock: React.FC<{
  content: string;
  workspace?: string;
  baseDir: string;
  streaming?: boolean;
  katexReady?: boolean;
  onOpenWorkspaceLink?: (relPath: string, line?: number | null) => void;
  onToggleCheckbox?: (checkboxIndex: number) => void;
}> = React.memo(({ content, workspace, baseDir, streaming, katexReady, onOpenWorkspaceLink, onToggleCheckbox }) => {
  let checkboxCounter = 0;
  const rehypePlugins =
    !streaming && katexReady && content.includes("$") && katexRehypePlugins
      ? katexRehypePlugins
      : EMPTY_REHYPE_PLUGINS;

  const openFileTarget = (rawTarget: string) => {
    const st = useAppStore.getState();
    const targetWs = workspace || st.selectedWorkspace || st.defaultWorkspace || "";
    const target = parseWorkspaceLinkTarget(rawTarget, targetWs || undefined, baseDir, true);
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
      remarkPlugins={REMARK_PLUGINS}
      rehypePlugins={rehypePlugins}
      urlTransform={praxisUrlTransform}
      components={{
        code({ className, children, ...props }) {
          const isInlineMath = Boolean(className && /\bmath-inline\b/.test(className));
          const match = /language-([^\s]+)/.exec(className || "");
          const raw = String(children).replace(/\n$/, "");
          const isBlock = !isInlineMath && (Boolean(match) || raw.includes("\n"));
          if (!isBlock) {
            const trimmedCode = raw.trim();
            if (/^file:\/\/(?:localhost)?\/\S+$/i.test(trimmedCode)) {
              const mergedClass = className
                ? `${className} cursor-pointer underline decoration-dotted underline-offset-2 hover:decoration-solid`
                : "cursor-pointer underline decoration-dotted underline-offset-2 hover:decoration-solid";
              return (
                <code
                  role="link"
                  tabIndex={0}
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
          const lang = match?.[1]?.toLowerCase();
          if (lang === "mermaid") {
            return <MermaidBlock code={raw} streaming={streaming} />;
          }
          return <CodeBlock language={lang} code={raw} streaming={streaming} />;
        },
        pre({ children }) {
          return <>{children}</>;
        },
        img({ src, alt, ...props }) {
          let resolvedSrc = src ?? "";
          if (
            workspace &&
            resolvedSrc &&
            !/^(https?:|data:|blob:|\/api\/)/i.test(resolvedSrc)
          ) {
            const clean = resolvedSrc.split(/[?#]/)[0];
            const rel = normalizeWorkspacePath(clean, workspace, baseDir, true);
            resolvedSrc = rawWorkspaceFileUrl(workspace, rel);
          }
          return <img src={resolvedSrc} alt={alt ?? ""} loading="lazy" {...props} />;
        },
        a({ href, children, ...props }) {
          const isFileLink = Boolean(href && /^file:\/\//i.test(href));
          if (href && (isFileLink || (onOpenWorkspaceLink && !/^(https?:|mailto:|#)/i.test(href)))) {
            return (
              <a
                href={href}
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
  ({ content, workspace, filePath, streaming, onOpenWorkspaceLink, onToggleCheckbox }) => {
    const needsKatex = content.includes("$");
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
      () => (streaming && !onToggleCheckbox ? splitMarkdownBlocks(content) : null),
      [content, streaming, onToggleCheckbox],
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
              katexReady={katexReady && block.includes("$")}
              onOpenWorkspaceLink={onOpenWorkspaceLink}
            />
          ))}
        </div>
      );
    }

    return (
      <div className="praxis-prose">
        <SingleMarkdownBlock
          content={content}
          workspace={workspace}
          baseDir={baseDir}
          streaming={streaming}
          katexReady={katexReady}
          onOpenWorkspaceLink={onOpenWorkspaceLink}
          onToggleCheckbox={onToggleCheckbox}
        />
      </div>
    );
  },
);
RichMarkdown.displayName = "RichMarkdown";
