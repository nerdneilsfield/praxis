---
name: praxis-charts
description: Read before showing data or a diagram in a final answer as a chart (```vega-lite or ```mermaid code block).
---

# Charts in answers

The TUI draws these code blocks in the answer as terminal charts. Anything outside the subset below stays as plain source, so keep to it.

## ```vega-lite

One JSON object with inline `data.values` and a `mark`:

- mark: `line`, `area`, `bar`, `point`, `circle`, `arc` (pie), `rect` (heatmap).
- encoding channels: `x`, `y`, `color`, `theta`, `tooltip`; each channel takes `field`, `type`, `title`. Optional top level: `title`, `description`, `$schema`, `width`, `height`.
- `arc` needs `theta` (number) and `color` (label). `rect` needs `x`, `y` and a numeric `color`. `bar` with a categorical axis and a quantitative axis draws vertical or horizontal bars; `color` makes grouped bars. `line`/`area`/`point`/`circle` with `color` draw one series per value.
- Histogram: `mark: "bar"`, `x` with `bin: true` and `y` with `aggregate: "count"`. That is the only aggregate.
- Not drawn: `transform`, `layer`, `data.url`, other aggregates, any other key.

```vega-lite
{"title":"Latency","data":{"values":[{"day":"Mon","ms":120},{"day":"Tue","ms":95},{"day":"Wed","ms":140}]},
 "mark":"bar","encoding":{"x":{"field":"day","type":"nominal"},"y":{"field":"ms","type":"quantitative"}}}
```

## ```mermaid

Charts are drawn for `pie` and `xychart-beta` only; other diagram kinds (flowchart, sequence, and so on) are drawn as Unicode box diagrams when they fit the width, and stay as source text otherwise.

```mermaid
pie title Build time
    "compile" : 70
    "link" : 20
    "test" : 10
```
