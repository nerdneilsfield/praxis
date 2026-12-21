import React, { useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Check, Columns2, Copy, Rows3 } from "lucide-react";

interface ParsedDiffRow {
  kind: "meta" | "hunk" | "ctx" | "add" | "del";
  oldLine: number | null;
  newLine: number | null;
  text: string;
}

interface SplitDiffRow {
  kind: "meta" | "hunk" | "pair";
  metaText?: string;
  left?: { line: number | null; text: string; kind: "ctx" | "del" | "empty" };
  right?: { line: number | null; text: string; kind: "ctx" | "add" | "empty" };
}

function parseUnifiedDiff(diff: string): ParsedDiffRow[] {
  const lines = diff.split("\n");
  const rows: ParsedDiffRow[] = [];
  let oldNum = 0;
  let newNum = 0;

  for (const line of lines) {
    if (line.startsWith("@@")) {
      const m = /@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
      if (m) {
        oldNum = Number(m[1]);
        newNum = Number(m[2]);
      }
      rows.push({ kind: "hunk", oldLine: null, newLine: null, text: line });
    } else if (
      line.startsWith("diff --git") ||
      line.startsWith("index ") ||
      line.startsWith("---") ||
      line.startsWith("+++")
    ) {
      rows.push({ kind: "meta", oldLine: null, newLine: null, text: line });
    } else if (line.startsWith("+")) {
      rows.push({ kind: "add", oldLine: null, newLine: newNum++, text: line.slice(1) });
    } else if (line.startsWith("-")) {
      rows.push({ kind: "del", oldLine: oldNum++, newLine: null, text: line.slice(1) });
    } else {
      const isPrefixSpace = line.startsWith(" ");
      rows.push({
        kind: "ctx",
        oldLine: oldNum > 0 ? oldNum++ : null,
        newLine: newNum > 0 ? newNum++ : null,
        text: isPrefixSpace ? line.slice(1) : line,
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
        left: { line: r.oldLine, text: r.text, kind: "ctx" },
        right: { line: r.newLine, text: r.text, kind: "ctx" },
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
        left: d ? { line: d.oldLine, text: d.text, kind: "del" } : { line: null, text: "", kind: "empty" },
        right: a ? { line: a.newLine, text: a.text, kind: "add" } : { line: null, text: "", kind: "empty" },
      });
    }
  }
  return out;
}

export const DiffViewer: React.FC<{
  diff: string;
  maxHeight?: string;
  title?: string;
  defaultView?: "unified" | "split";
}> = ({ diff, maxHeight = "440px", title, defaultView = "unified" }) => {
  const [copied, setCopied] = useState(false);
  const [view, setView] = useState<"unified" | "split">(defaultView);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const unifiedRows = useMemo(() => parseUnifiedDiff(diff), [diff]);
  const splitRows = useMemo(
    () => (view === "split" ? toSplitRows(unifiedRows) : []),
    [unifiedRows, view],
  );

  const count = view === "split" ? splitRows.length : unifiedRows.length;
  const virtualizer = useVirtualizer({
    count,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 20,
    overscan: 24,
  });

  const copy = async () => {
    await navigator.clipboard.writeText(diff);
    setCopied(true);
    setTimeout(() => setCopied(false), 1400);
  };

  return (
    <div
      className="overflow-hidden rounded-md border"
      style={{ borderColor: "var(--border-default)", background: "var(--bg-code)" }}
    >
      <div
        className="flex items-center justify-between gap-2 border-b px-2.5 py-1 text-xs"
        style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
      >
        <span className="mono truncate">{title || `Diff (${unifiedRows.length} 行)`}</span>
        <div className="flex shrink-0 items-center gap-1">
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

      <div ref={scrollRef} className="mono overflow-auto text-[11px] leading-5" style={{ maxHeight }}>
        <div
          style={{
            height: `${virtualizer.getTotalSize()}px`,
            position: "relative",
            minWidth: view === "split" ? "640px" : "100%",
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
              return (
                <div
                  key={vRow.key}
                  className="flex whitespace-pre"
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: `${vRow.size}px`,
                    transform: `translateY(${vRow.start}px)`,
                    background: bg,
                    color: fg,
                  }}
                >
                  <span
                    className="tabular w-9 shrink-0 select-none pr-1.5 text-right opacity-55"
                  >
                    {r.oldLine ?? ""}
                  </span>
                  <span
                    className="tabular w-9 shrink-0 select-none border-r pr-1.5 text-right opacity-55"
                    style={{ borderColor: "var(--border-subtle)" }}
                  >
                    {r.newLine ?? ""}
                  </span>
                  <span className="w-4 shrink-0 select-none text-center opacity-75">{sign}</span>
                  <span className="flex-1 pr-3">{r.text || " "}</span>
                </div>
              );
            }

            const sr = splitRows[vRow.index];
            if (sr.kind === "meta" || sr.kind === "hunk") {
              return (
                <div
                  key={vRow.key}
                  className="truncate px-2.5"
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: `${vRow.size}px`,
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
                className="grid grid-cols-2 whitespace-pre"
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  height: `${vRow.size}px`,
                  transform: `translateY(${vRow.start}px)`,
                }}
              >
                <div
                  className="flex min-w-0 overflow-hidden border-r"
                  style={{
                    borderColor: "var(--border-subtle)",
                    background: left.kind === "del" ? "var(--diff-del-bg)" : "transparent",
                    color: left.kind === "del" ? "var(--diff-del-fg)" : "var(--text-primary)",
                  }}
                >
                  <span className="tabular w-9 shrink-0 select-none pr-1.5 text-right opacity-55">
                    {left.line ?? ""}
                  </span>
                  <span className="truncate pr-2">{left.text || " "}</span>
                </div>
                <div
                  className="flex min-w-0 overflow-hidden"
                  style={{
                    background: right.kind === "add" ? "var(--diff-add-bg)" : "transparent",
                    color: right.kind === "add" ? "var(--diff-add-fg)" : "var(--text-primary)",
                  }}
                >
                  <span className="tabular w-9 shrink-0 select-none pr-1.5 text-right opacity-55">
                    {right.line ?? ""}
                  </span>
                  <span className="truncate pr-2">{right.text || " "}</span>
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
};
