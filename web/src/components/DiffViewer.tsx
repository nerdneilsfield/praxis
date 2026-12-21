import React, { useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Check, Columns2, Copy, Rows3, WrapText } from "lucide-react";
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

const DIFF_HLJS_LANGS: Record<string, Parameters<typeof hljs.registerLanguage>[1]> = {
  bash,
  c,
  cpp,
  css,
  diff: diffLang,
  dockerfile,
  go,
  ini,
  java,
  javascript,
  json,
  kotlin,
  lua,
  makefile,
  markdown: markdownLang,
  python,
  ruby,
  rust,
  shell,
  sql,
  swift,
  typescript,
  xml,
  yaml,
};

for (const [name, def] of Object.entries(DIFF_HLJS_LANGS)) {
  if (!hljs.getLanguage(name)) {
    hljs.registerLanguage(name, def);
  }
}

const EXT_TO_LANG: Record<string, string> = {
  ts: "typescript",
  tsx: "typescript",
  mts: "typescript",
  cts: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  rs: "rust",
  py: "python",
  go: "go",
  c: "c",
  h: "c",
  cc: "cpp",
  cpp: "cpp",
  cxx: "cpp",
  hpp: "cpp",
  hh: "cpp",
  java: "java",
  kt: "kotlin",
  kts: "kotlin",
  swift: "swift",
  rb: "ruby",
  lua: "lua",
  sh: "bash",
  bash: "bash",
  zsh: "bash",
  json: "json",
  jsonc: "json",
  yaml: "yaml",
  yml: "yaml",
  toml: "ini",
  ini: "ini",
  cfg: "ini",
  sql: "sql",
  css: "css",
  scss: "css",
  html: "xml",
  htm: "xml",
  xml: "xml",
  svg: "xml",
  md: "markdown",
  markdown: "markdown",
  diff: "diff",
  patch: "diff",
};

function detectLanguageFromPath(path?: string | null): string | null {
  if (!path) return null;
  const clean = path.trim().replace(/^[ab]\//, "");
  const base = clean.split("/").pop()?.toLowerCase() ?? "";
  if (base === "dockerfile" || base.startsWith("dockerfile.")) return "dockerfile";
  if (base === "makefile" || base === "gnumakefile") return "makefile";
  const dot = base.lastIndexOf(".");
  if (dot < 0) return null;
  const ext = base.slice(dot + 1);
  return EXT_TO_LANG[ext] ?? null;
}

const LINE_HLJS_CACHE = new Map<string, string>();
const LINE_HLJS_CACHE_MAX = 4000;

function highlightCodeLine(text: string, lang: string | null): string | null {
  if (!lang || !text || text.length > 600 || !hljs.getLanguage(lang)) return null;
  const key = `${lang}\0${text}`;
  const cached = LINE_HLJS_CACHE.get(key);
  if (cached !== undefined) return cached;
  try {
    const html = hljs.highlight(text, { language: lang, ignoreIllegals: true }).value;
    if (LINE_HLJS_CACHE.size >= LINE_HLJS_CACHE_MAX) {
      const firstKey = LINE_HLJS_CACHE.keys().next().value;
      if (firstKey !== undefined) LINE_HLJS_CACHE.delete(firstKey);
    }
    LINE_HLJS_CACHE.set(key, html);
    return html;
  } catch {
    return null;
  }
}

interface ParsedDiffRow {
  kind: "meta" | "hunk" | "ctx" | "add" | "del";
  oldLine: number | null;
  newLine: number | null;
  text: string;
  lang: string | null;
}

interface SplitDiffRow {
  kind: "meta" | "hunk" | "pair";
  metaText?: string;
  left?: { line: number | null; text: string; kind: "ctx" | "del" | "empty"; lang: string | null };
  right?: { line: number | null; text: string; kind: "ctx" | "add" | "empty"; lang: string | null };
}

function parseUnifiedDiff(diff: string, initialLang: string | null): ParsedDiffRow[] {
  const lines = diff.split("\n");
  const rows: ParsedDiffRow[] = [];
  let oldNum = 0;
  let newNum = 0;
  let curLang = initialLang;

  for (const line of lines) {
    if (line.startsWith("@@")) {
      const m = /@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
      if (m) {
        oldNum = Number(m[1]);
        newNum = Number(m[2]);
      }
      rows.push({ kind: "hunk", oldLine: null, newLine: null, text: line, lang: curLang });
    } else if (
      line.startsWith("diff --git") ||
      line.startsWith("index ") ||
      line.startsWith("---") ||
      line.startsWith("+++")
    ) {
      if (line.startsWith("+++ ")) {
        const p = line.slice(4).trim();
        if (p && p !== "/dev/null") curLang = detectLanguageFromPath(p) ?? curLang;
      } else if (line.startsWith("diff --git ")) {
        const parts = line.split(" ");
        const last = parts[parts.length - 1];
        if (last) curLang = detectLanguageFromPath(last) ?? curLang;
      }
      rows.push({ kind: "meta", oldLine: null, newLine: null, text: line, lang: curLang });
    } else if (line.startsWith("+")) {
      rows.push({ kind: "add", oldLine: null, newLine: newNum++, text: line.slice(1), lang: curLang });
    } else if (line.startsWith("-")) {
      rows.push({ kind: "del", oldLine: oldNum++, newLine: null, text: line.slice(1), lang: curLang });
    } else {
      const isPrefixSpace = line.startsWith(" ");
      rows.push({
        kind: "ctx",
        oldLine: oldNum > 0 ? oldNum++ : null,
        newLine: newNum > 0 ? newNum++ : null,
        text: isPrefixSpace ? line.slice(1) : line,
        lang: curLang,
      });
    }
  }
  return rows;
}

function toSplitRows(rows: ParsedDiffRow[]): SplitDiffRow[] {
  const out: SplitDiffRow[] = [];
  let i = 0;
  while (i < rows.length) {
    const r = rows[i];
    if (r.kind === "meta" || r.kind === "hunk") {
      out.push({ kind: r.kind, metaText: r.text });
      i++;
      continue;
    }
    if (r.kind === "ctx") {
      out.push({
        kind: "pair",
        left: { line: r.oldLine, text: r.text, kind: "ctx", lang: r.lang },
        right: { line: r.newLine, text: r.text, kind: "ctx", lang: r.lang },
      });
      i++;
      continue;
    }
    // Group consecutive dels then adds side-by-side
    const dels: ParsedDiffRow[] = [];
    const adds: ParsedDiffRow[] = [];
    while (i < rows.length && rows[i].kind === "del") dels.push(rows[i++]);
    while (i < rows.length && rows[i].kind === "add") adds.push(rows[i++]);
    const len = Math.max(dels.length, adds.length);
    for (let j = 0; j < len; j++) {
      const d = dels[j];
      const a = adds[j];
      out.push({
        kind: "pair",
        left: d
          ? { line: d.oldLine, text: d.text, kind: "del", lang: d.lang }
          : { line: null, text: "", kind: "empty", lang: null },
        right: a
          ? { line: a.newLine, text: a.text, kind: "add", lang: a.lang }
          : { line: null, text: "", kind: "empty", lang: null },
      });
    }
  }
  return out;
}

const HighlightedLine: React.FC<{
  text: string;
  lang: string | null;
  className?: string;
}> = ({ text, lang, className }) => {
  const html = highlightCodeLine(text, lang);
  if (html !== null) {
    return (
      <span
        className={`hljs ${className ?? ""}`}
        style={{ background: "transparent", color: "inherit" }}
        dangerouslySetInnerHTML={{ __html: html }}
      />
    );
  }
  return <span className={className}>{text || " "}</span>;
};

export const DiffViewer: React.FC<{
  diff: string;
  maxHeight?: string;
  title?: string;
  defaultView?: "unified" | "split";
}> = ({ diff, maxHeight = "440px", title, defaultView = "unified" }) => {
  const [copied, setCopied] = useState(false);
  const [view, setView] = useState<"unified" | "split">(defaultView);
  const [wrap, setWrap] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const initialLang = useMemo(() => detectLanguageFromPath(title), [title]);
  const unifiedRows = useMemo(() => parseUnifiedDiff(diff, initialLang), [diff, initialLang]);
  const splitRows = useMemo(
    () => (view === "split" ? toSplitRows(unifiedRows) : []),
    [unifiedRows, view],
  );

  const scrollCanvasMinWidth = useMemo(() => {
    if (wrap) return "100%";
    if (view === "split") {
      let maxSide = 0;
      for (const sr of splitRows) {
        if (sr.kind === "pair") {
          const l = sr.left?.text.length ?? 0;
          const r = sr.right?.text.length ?? 0;
          if (l > maxSide) maxSide = l;
          if (r > maxSide) maxSide = r;
        }
      }
      const px = Math.min(4800, Math.max(640, Math.ceil(maxSide * 7.2 * 2 + 120)));
      return `${px}px`;
    }
    let maxLen = 0;
    for (const r of unifiedRows) {
      if (r.text.length > maxLen) maxLen = r.text.length;
    }
    const px = Math.min(4000, Math.max(360, Math.ceil(maxLen * 7.2 + 120)));
    return `max(100%, ${px}px)`;
  }, [wrap, view, unifiedRows, splitRows]);

  const count = view === "split" ? splitRows.length : unifiedRows.length;
  const virtualizer = useVirtualizer({
    count,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 20,
    overscan: 24,
  });

  useEffect(() => {
    virtualizer.measure();
  }, [wrap, view, diff, virtualizer]);

  const copy = async () => {
    await navigator.clipboard.writeText(diff);
    setCopied(true);
    setTimeout(() => setCopied(false), 1400);
  };

  const isFillHeight = maxHeight === "100%";

  return (
    <div
      className={
        isFillHeight
          ? "flex h-full min-h-0 flex-col overflow-hidden rounded-md border"
          : "overflow-hidden rounded-md border"
      }
      style={{ borderColor: "var(--border-default)", background: "var(--bg-code)" }}
    >
      <div
        className="flex shrink-0 items-center justify-between gap-2 border-b px-2.5 py-1 text-xs"
        style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
      >
        <span className="mono truncate">{title || `Diff (${unifiedRows.length} 行)`}</span>
        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={() => setWrap((w) => !w)}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
            style={{
              background: wrap ? "var(--accent-soft)" : "transparent",
              color: wrap ? "var(--accent)" : "var(--text-secondary)",
            }}
            title={wrap ? "切换为水平滚动" : "开启自动换行"}
          >
            <WrapText size={12} />
            <span>{wrap ? "换行" : "滚动"}</span>
          </button>
          <button
            type="button"
            onClick={() => setView((v) => (v === "unified" ? "split" : "unified"))}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
            title={view === "unified" ? "切换到并排对比 (Split)" : "切换到统一视图 (Unified)"}
          >
            {view === "unified" ? <Columns2 size={12} /> : <Rows3 size={12} />}
            <span>{view === "unified" ? "并排" : "统一"}</span>
          </button>
          <button
            type="button"
            onClick={() => void copy()}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
          >
            {copied ? <Check size={12} /> : <Copy size={12} />}
            <span>{copied ? "已复制" : "复制"}</span>
          </button>
        </div>
      </div>

      <div
        ref={scrollRef}
        className={
          isFillHeight
            ? "mono h-full min-h-0 flex-1 overflow-auto text-[11px] leading-5"
            : "mono overflow-auto text-[11px] leading-5"
        }
        style={isFillHeight ? undefined : { maxHeight }}
      >
        <div
          style={{
            height: `${virtualizer.getTotalSize()}px`,
            position: "relative",
            minWidth: scrollCanvasMinWidth,
          }}
        >
          {virtualizer.getVirtualItems().map((vRow) => {
            if (view === "unified") {
              const r = unifiedRows[vRow.index];
              const bg =
                r.kind === "add"
                  ? "var(--diff-add-bg)"
                  : r.kind === "del"
                    ? "var(--diff-del-bg)"
                    : r.kind === "hunk"
                      ? "var(--diff-hunk-bg)"
                      : r.kind === "meta"
                        ? "var(--bg-elevated)"
                        : "transparent";
              const fg =
                r.kind === "add"
                  ? "var(--diff-add-fg)"
                  : r.kind === "del"
                    ? "var(--diff-del-fg)"
                    : r.kind === "hunk"
                      ? "var(--diff-hunk-fg)"
                      : r.kind === "meta"
                        ? "var(--text-secondary)"
                        : "var(--text-primary)";
              const sign = r.kind === "add" ? "+" : r.kind === "del" ? "-" : r.kind === "ctx" ? " " : "";
              const isCode = r.kind === "add" || r.kind === "del" || r.kind === "ctx";
              return (
                <div
                  key={vRow.key}
                  data-index={vRow.index}
                  ref={wrap ? virtualizer.measureElement : undefined}
                  className={`flex ${wrap ? "whitespace-pre-wrap break-all" : "whitespace-pre"}`}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: wrap ? undefined : `${vRow.size}px`,
                    minHeight: "20px",
                    transform: `translateY(${vRow.start}px)`,
                    background: bg,
                    color: fg,
                  }}
                >
                  <span className="tabular w-9 shrink-0 select-none pr-1.5 text-right opacity-55">
                    {r.oldLine ?? ""}
                  </span>
                  <span
                    className="tabular w-9 shrink-0 select-none border-r pr-1.5 text-right opacity-55"
                    style={{ borderColor: "var(--border-subtle)" }}
                  >
                    {r.newLine ?? ""}
                  </span>
                  <span className="w-4 shrink-0 select-none text-center opacity-75">{sign}</span>
                  {isCode ? (
                    <HighlightedLine text={r.text} lang={r.lang} className="min-w-0 flex-1 pr-3" />
                  ) : (
                    <span className="min-w-0 flex-1 pr-3">{r.text || " "}</span>
                  )}
                </div>
              );
            }

            const sr = splitRows[vRow.index];
            if (sr.kind === "meta" || sr.kind === "hunk") {
              return (
                <div
                  key={vRow.key}
                  data-index={vRow.index}
                  ref={wrap ? virtualizer.measureElement : undefined}
                  className={wrap ? "whitespace-pre-wrap break-all px-2.5" : "whitespace-pre px-2.5"}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: wrap ? undefined : `${vRow.size}px`,
                    minHeight: "20px",
                    transform: `translateY(${vRow.start}px)`,
                    background: sr.kind === "hunk" ? "var(--diff-hunk-bg)" : "var(--bg-elevated)",
                    color: sr.kind === "hunk" ? "var(--diff-hunk-fg)" : "var(--text-secondary)",
                  }}
                >
                  {sr.metaText}
                </div>
              );
            }
            const left = sr.left!;
            const right = sr.right!;
            return (
              <div
                key={vRow.key}
                data-index={vRow.index}
                ref={wrap ? virtualizer.measureElement : undefined}
                className={`grid grid-cols-2 ${wrap ? "whitespace-pre-wrap break-all" : "whitespace-pre"}`}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  height: wrap ? undefined : `${vRow.size}px`,
                  minHeight: "20px",
                  transform: `translateY(${vRow.start}px)`,
                }}
              >
                <div
                  className="flex min-w-0 border-r"
                  style={{
                    borderColor: "var(--border-subtle)",
                    background: left.kind === "del" ? "var(--diff-del-bg)" : "transparent",
                    color: left.kind === "del" ? "var(--diff-del-fg)" : "var(--text-primary)",
                  }}
                >
                  <span className="tabular w-9 shrink-0 select-none pr-1.5 text-right opacity-55">
                    {left.line ?? ""}
                  </span>
                  <HighlightedLine text={left.text} lang={left.lang} className="min-w-0 flex-1 pr-2" />
                </div>
                <div
                  className="flex min-w-0"
                  style={{
                    background: right.kind === "add" ? "var(--diff-add-bg)" : "transparent",
                    color: right.kind === "add" ? "var(--diff-add-fg)" : "var(--text-primary)",
                  }}
                >
                  <span className="tabular w-9 shrink-0 select-none pr-1.5 text-right opacity-55">
                    {right.line ?? ""}
                  </span>
                  <HighlightedLine text={right.text} lang={right.lang} className="min-w-0 flex-1 pr-2" />
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
};
