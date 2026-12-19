---
name: praxis-charts
description: Read before writing complex display formulas, Mermaid diagrams, or Vega-Lite charts in a final answer (not needed for simple inline math).
---

# Formulas, charts, and diagrams in answers

Keep formulas and diagrams at the top level (outside lists and blockquotes) when you want block display.

## LaTeX formulas

- Inline math: `$...$` or `\(...\)`. Keep inline expressions short and single-line.
- Display math: `$$...$$`, `\[...\]`, or fenced ```` ```math ```` / ```` ```katex ```` blocks at the top level.
- Write formula bodies only: standard `amsmath`/`amssymb` syntax (`\frac`, `\sum`, `\int`, `\lim`, `pmatrix`, `aligned`, `\text{...}` including CJK). Do not include `\documentclass`, `\usepackage`, `\begin{document}`, or file/shell/macro commands.

## ```vega-lite

One JSON object with inline `data.values` and a `mark`:

- mark: `line`, `area`, `bar`, `point`, `circle`, `arc` (pie), `rect` (heatmap).
- encoding channels: `x`, `y`, `color`, `theta`, `tooltip`; each channel takes `field`, `type`, `title`. Optional top level: `title`, `description`, `$schema`, `width`, `height`.
- `arc` needs `theta` (number) and `color` (label). `rect` needs `x`, `y` and a numeric `color`. `bar` with a categorical axis and a quantitative axis draws vertical or horizontal bars; `color` makes grouped bars. `line`/`area`/`point`/`circle` with `color` draw one series per value.
- Histogram: `mark: "bar"`, `x` with `bin: true` and `y` with `aggregate: "count"`. That is the only aggregate.
- Outside this subset (`transform`, `layer`, `data.url`, other aggregates, extra keys), the block stays as plain source.

```vega-lite
{"title":"Latency","data":{"values":[{"day":"Mon","ms":120},{"day":"Tue","ms":95},{"day":"Wed","ms":140}]},
 "mark":"bar","encoding":{"x":{"field":"day","type":"nominal"},"y":{"field":"ms","type":"quantitative"}}}
```

## ```mermaid

Standard Mermaid syntax is supported in top-level ```` ```mermaid ```` blocks, including `flowchart`, `sequenceDiagram`, `stateDiagram-v2`, `pie`, and `xychart-beta`. Keep node and edge labels concise, avoid external links or directives, and use valid quoting when labels contain punctuation or URLs.

```mermaid
flowchart LR
    A[Request] --> B{Valid?}
    B -->|Yes| C[Run]
    B -->|No| D[Reject]
```
