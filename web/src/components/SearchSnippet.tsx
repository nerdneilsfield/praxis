import React from "react";

/** Render UTF-8 byte ranges highlighted cleanly inside a search snippet. */
export function renderHighlightedSnippet(snippet: string, ranges?: [unknown, unknown][]): React.ReactNode {
  if (!ranges || ranges.length === 0) return snippet;
  const bytes = new TextEncoder().encode(snippet);
  const decoder = new TextDecoder();
  const nodes: React.ReactNode[] = [];
  let cursor = 0;

  for (let i = 0; i < ranges.length; i++) {
    const start = Number(ranges[i][0]);
    const end = Number(ranges[i][1]);
    if (Number.isNaN(start) || Number.isNaN(end) || start < cursor || end <= start || end > bytes.length) {
      continue;
    }
    if (start > cursor) {
      nodes.push(decoder.decode(bytes.subarray(cursor, start)));
    }
    nodes.push(
      <mark
        key={i}
        className="rounded px-0.5 font-medium"
        style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
      >
        {decoder.decode(bytes.subarray(start, end))}
      </mark>,
    );
    cursor = end;
  }
  if (cursor < bytes.length) {
    nodes.push(decoder.decode(bytes.subarray(cursor)));
  }
  return nodes.length > 0 ? nodes : snippet;
}
