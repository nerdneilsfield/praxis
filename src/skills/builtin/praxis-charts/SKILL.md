---
name: praxis-charts
description: Read before writing inline interactive replies in Praxis Web and Desktop, complex display formulas, Mermaid diagrams, or Vega-Lite charts in a final answer (not needed for simple inline math).
---

# Formulas, charts, and diagrams in answers

Keep formulas and diagrams at the top level (outside lists and blockquotes) when you want block display.

## Interactive replies in Web and Desktop

Prefer inline cards for interactive answers. Reserve standalone HTML for an explicit deliverable. For data plots, use chart data directly and avoid paid image generation.

| Intent | Presentation |
| --- | --- |
| A small fixed comparison | Ordinary Markdown table |
| Find, sort or compare rows | `table` with consistent columns and explicit units |
| Compare categories or change over time | `chart` with bars for categories or ordered lines for trends |
| Explore assumptions | `calculator` with labeled bounds and a starting value |
| Learn, track or prepare a reply | `quiz`, `checklist` or `choice` |
| Collect a required answer during execution | `praxis.ui.select`, `praxis.ui.form` or ACP `praxis_ask_user` if available |

Use real values or mark illustrative data clearly. Preserve missing values in a table. Never replace them with zeros to make a plot render. On a text-only surface give the conclusion and a readable table. Keep JSON valid with quoted keys, equal row widths and no comments or trailing commas.

```praxis
{"type":"table","title":"Example measurements","columns":["Run","Latency (ms)","Warm cache"],"rows":[["A",120,false],["B",null,true]]}
```

When the user benefits from exploring a comparison, changing inputs or picking a follow-up, write a short takeaway and one fenced `praxis` JSON object. Use the user's language for labels, meaningful units and real data or clearly marked illustrative inputs. No extra tool call is required. Keep code examples in regular language fences. A simple answer needs no card.

```praxis
{"type":"chart","title":"Latency (ms)","mark":"bar","columns":["Case","Before","After"],"rows":[["Cold",120,90],["Warm",60,40]]}
```

- `chart` uses a label column followed by finite numbers. `mark` is `bar` or `line`. Users can change the chart, toggle series and inspect a searchable table. For a sortable table alone use `type: "table"` with the same columns and rows, allowing text, numbers, booleans and null. Keep to 500 rows and 12 columns at most.
- `calculator` takes 1–8 sliders and arithmetic on their IDs. Only parentheses, numbers, unary +/- and + - * / ** % are supported. Put assumptions in `description`. No scripts, functions or external data.

```praxis
{"type":"calculator","title":"Daily cost","unit":"USD","inputs":[{"id":"hours","label":"Hours","min":0,"max":24,"step":0.5,"value":6},{"id":"rate","label":"USD/hour","min":1,"max":100,"value":8}],"formula":"hours * rate"}
```

```praxis
{"type":"choice","title":"What should we compare?","multiple":true,"options":["Latency","Memory","Cost"]}
```

```praxis
{"type":"quiz","title":"Which is a prime?","options":["9","11","15"],"answer":1,"explanation":"11 is divisible only by 1 and itself."}
```

```praxis
{"type":"checklist","title":"Review steps","items":["Read the diff","Check the tests","Check the docs"]}
```

The quiz answer is a zero-based index. All cards accept `title` and an optional `description`. Keep them self-contained. Card state is local. Users can copy results or append them to their draft. A card cannot grant approval, invoke a tool, update shared tasks or send a response. Use the existing question or approval mechanism for decisions you must wait for. For bespoke interactions use self-contained HTML in an `html` fence with a note to open Preview.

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
