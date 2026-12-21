import React, { useEffect, useId, useMemo, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import hljs from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import c from "highlight.js/lib/languages/c";
import cpp from "highlight.js/lib/languages/cpp";
import css from "highlight.js/lib/languages/css";
import diffLang from "highlight.js/lib/languages/diff";
import dockerfile from "highlight.js/lib/languages/dockerfile";
import go from "highlight.js/lib/languages/go";
import ini from "highlight.js/lib/languages/ini";
import java from "highlight.js/lib/languages/java";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import kotlin from "highlight.js/lib/languages/kotlin";
import lua from "highlight.js/lib/languages/lua";
import makefile from "highlight.js/lib/languages/makefile";
import markdownLang from "highlight.js/lib/languages/markdown";
import python from "highlight.js/lib/languages/python";
import ruby from "highlight.js/lib/languages/ruby";
import rust from "highlight.js/lib/languages/rust";
import shell from "highlight.js/lib/languages/shell";
import sql from "highlight.js/lib/languages/sql";
import swift from "highlight.js/lib/languages/swift";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";
import { Check, Code2, Copy, Download, Eye, Maximize2, X } from "lucide-react";
import { rawWorkspaceFileUrl } from "../rpc/auth";
import { useAppStore } from "../stores/app";

// Register ~25 core engineering languages (~90% smaller & faster than full 190-language bundle).
const HLJS_LANGS: Record<string, Parameters<typeof hljs.registerLanguage>[1]> = {
  bash,
  sh: bash,
  zsh: bash,
  c,
  cpp,
  cc: cpp,
  cxx: cpp,
  css,
  diff: diffLang,
  patch: diffLang,
  dockerfile,
  docker: dockerfile,
  go,
  golang: go,
  ini,
  toml: ini,
  java,
  javascript,
  js: javascript,
  jsx: javascript,
  json,
  jsonc: json,
  kotlin,
  kt: kotlin,
  lua,
  makefile,
  make: makefile,
  markdown: markdownLang,
  md: markdownLang,
  python,
  py: python,
  ruby,
  rb: ruby,
  rust,
  rs: rust,
  shell,
  sql,
  swift,
  typescript,
  ts: typescript,
  tsx: typescript,
  xml,
  html: xml,
  svg: xml,
  yaml,
  yml: yaml,
};

for (const [name, def] of Object.entries(HLJS_LANGS)) {
  hljs.registerLanguage(name, def);
}

const REMARK_PLUGINS = [remarkGfm, remarkMath];
const REHYPE_PLUGINS: Array<any> = [[rehypeKatex, { strict: false, throwOnError: false }]];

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

const SingleMarkdownBlock: React.FC<{
  content: string;
  workspace?: string;
  baseDir: string;
  streaming?: boolean;
  onOpenWorkspaceLink?: (relPath: string) => void;
  onToggleCheckbox?: (checkboxIndex: number) => void;
}> = React.memo(({ content, workspace, baseDir, streaming, onOpenWorkspaceLink, onToggleCheckbox }) => {
  let checkboxCounter = 0;

  return (
    <ReactMarkdown
      remarkPlugins={REMARK_PLUGINS}
      rehypePlugins={REHYPE_PLUGINS}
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
          if (href && onOpenWorkspaceLink && !/^(https?:|mailto:|#)/.test(href)) {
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
  );
});
SingleMarkdownBlock.displayName = "SingleMarkdownBlock";

export const RichMarkdown: React.FC<RichMarkdownProps> = React.memo(
  ({ content, workspace, filePath, streaming, onOpenWorkspaceLink, onToggleCheckbox }) => {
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
          onOpenWorkspaceLink={onOpenWorkspaceLink}
          onToggleCheckbox={onToggleCheckbox}
        />
      </div>
    );
  },
);
RichMarkdown.displayName = "RichMarkdown";
