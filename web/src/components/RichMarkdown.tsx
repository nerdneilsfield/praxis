import React, { useEffect, useId, useMemo, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import hljs from "highlight.js";
import mermaid from "mermaid";
import { Check, Code2, Copy, Download, Eye, Maximize2, X } from "lucide-react";
import { rawWorkspaceFileUrl } from "../rpc/auth";
import { useAppStore } from "../stores/app";

let mermaidInitializedTheme: string | null = null;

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

function ensureMermaidTheme(theme: "dark" | "light") {
  if (mermaidInitializedTheme === theme) return;
  mermaidInitializedTheme = theme;
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    theme: theme === "dark" ? "dark" : "default",
    fontFamily: "var(--font-sans)",
  });
}

function resolveRelativePath(baseDir: string, rel: string): string {
  const clean = rel.split(/[?#]/)[0];
  const parts = (baseDir ? `${baseDir}/${clean}` : clean).split("/");
  const out: string[] = [];
  for (const p of parts) {
    if (!p || p === ".") continue;
    if (p === "..") out.pop();
    else out.push(p);
  }
  return out.join("/");
}

const MermaidBlock: React.FC<{ code: string; streaming?: boolean }> = React.memo(
  ({ code, streaming }) => {
    const theme = useAppStore((s) => s.theme);
    const uid = useId().replace(/[:]/g, "_");
    const cacheKey = `${theme}\0${code}`;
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
      ensureMermaidTheme(theme);
      mermaid
        .render(`mmd_${uid}_${Date.now()}`, code)
        .then((res) => {
          if (!cancelled) {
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
    }, [code, theme, uid, cacheKey, streaming]);

    const copySource = async () => {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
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
          <div
            className="flex justify-center overflow-x-auto p-3"
            dangerouslySetInnerHTML={{ __html: svg }}
          />
        )}

        {zoomed && svg && (
          <div
            className="fixed inset-0 z-50 flex items-center justify-center p-6"
            style={{ background: "rgba(0,0,0,0.72)" }}
            onClick={() => setZoomed(false)}
          >
            <div
              className="relative max-h-[90vh] max-w-[92vw] overflow-auto rounded-lg border p-6"
              style={{ background: "var(--bg-surface)", borderColor: "var(--border-strong)" }}
              onClick={(e) => e.stopPropagation()}
            >
              <button
                type="button"
                onClick={() => setZoomed(false)}
                className="absolute right-3 top-3 rounded p-1.5 hover:bg-[var(--bg-hover)]"
                aria-label="关闭"
              >
                <X size={16} />
              </button>
              <div dangerouslySetInnerHTML={{ __html: svg }} />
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
      if (streaming || code.length > 24_000) return null;
      const cacheKey = `${language ?? ""}\0${code}`;
      const hit = lruGet(hljsCache, cacheKey);
      if (hit !== undefined) return hit;
      try {
        const html =
          language && hljs.getLanguage(language)
            ? hljs.highlight(code, { language }).value
            : hljs.highlightAuto(code).value;
        lruSet(hljsCache, cacheKey, html, HLJS_CACHE_MAX);
        return html;
      } catch {
        return null;
      }
    }, [code, language, streaming]);

    const copy = async () => {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      setTimeout(() => setCopied(false), 1400);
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
  onOpenWorkspaceLink?: (relPath: string) => void;
  onToggleCheckbox?: (checkboxIndex: number) => void;
}

export const RichMarkdown: React.FC<RichMarkdownProps> = React.memo(
  ({ content, workspace, filePath, streaming, onOpenWorkspaceLink, onToggleCheckbox }) => {
    const baseDir = useMemo(() => {
      if (!filePath) return "";
      const idx = filePath.lastIndexOf("/");
      return idx >= 0 ? filePath.slice(0, idx) : "";
    }, [filePath]);

    let checkboxCounter = 0;

    return (
      <div className="praxis-prose">
        <ReactMarkdown
          remarkPlugins={[remarkGfm, remarkMath]}
          rehypePlugins={[[rehypeKatex, { strict: false, throwOnError: false }]]}
          components={{
            code({ className, children, ...props }) {
              const match = /language-([^\s]+)/.exec(className || "");
              const raw = String(children).replace(/\n$/, "");
              const isBlock = Boolean(match) || raw.includes("\n");
              if (!isBlock) {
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
                !/^(https?:|data:|blob:|\/api\/)/.test(resolvedSrc)
              ) {
                const rel = resolveRelativePath(baseDir, resolvedSrc);
                resolvedSrc = rawWorkspaceFileUrl(workspace, rel);
              }
              return <img src={resolvedSrc} alt={alt ?? ""} loading="lazy" {...props} />;
            },
            a({ href, children, ...props }) {
              if (
                href &&
                onOpenWorkspaceLink &&
                !/^(https?:|mailto:|#)/.test(href)
              ) {
                return (
                  <a
                    href={href}
                    onClick={(e) => {
                      e.preventDefault();
                      onOpenWorkspaceLink(resolveRelativePath(baseDir, href));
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
      </div>
    );
  },
);
RichMarkdown.displayName = "RichMarkdown";
