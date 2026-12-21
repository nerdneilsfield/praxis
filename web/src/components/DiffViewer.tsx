import React, { useState } from "react";
import { Check, Copy } from "lucide-react";

export const DiffViewer: React.FC<{
  diff: string;
  maxHeight?: string;
  title?: string;
}> = ({ diff, maxHeight = "420px", title }) => {
  const [copied, setCopied] = useState(false);
  const lines = diff.split("\n");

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
      {title && (
        <div
          className="flex items-center justify-between border-b px-2.5 py-1 text-xs"
          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
        >
          <span className="mono truncate">{title}</span>
          <button
            type="button"
            onClick={() => void copy()}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
          >
            {copied ? <Check size={12} /> : <Copy size={12} />}
            <span>{copied ? "已复制" : "复制"}</span>
          </button>
        </div>
      )}
      <div className="mono overflow-auto text-xs leading-5" style={{ maxHeight }}>
        {lines.map((line, i) => {
          let bg = "transparent";
          let fg = "var(--text-primary)";
          if (line.startsWith("+++") || line.startsWith("---")) {
            fg = "var(--text-secondary)";
          } else if (line.startsWith("@@")) {
            bg = "var(--diff-hunk-bg)";
            fg = "var(--diff-hunk-fg)";
          } else if (line.startsWith("+")) {
            bg = "var(--diff-add-bg)";
            fg = "var(--diff-add-fg)";
          } else if (line.startsWith("-")) {
            bg = "var(--diff-del-bg)";
            fg = "var(--diff-del-fg)";
          } else if (line.startsWith("diff --git")) {
            bg = "var(--bg-elevated)";
            fg = "var(--text-primary)";
          }
          return (
            <div
              key={i}
              className="whitespace-pre px-2.5"
              style={{ background: bg, color: fg }}
            >
              {line || " "}
            </div>
          );
        })}
      </div>
    </div>
  );
};
