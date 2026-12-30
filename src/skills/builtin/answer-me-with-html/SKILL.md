---
name: answer-me-with-html
description: Use only for an explicitly requested standalone, offline or downloadable HTML page, or when named. For ordinary explanations and interactive comparisons use the chat surface.
---

Use this path for a requested file. For a chart or calculator in chat, choose `praxis-charts`. For plain Markdown conversion use `praxis.documents.markdown_html`. The template engine is for a self-contained reading experience. It cannot execute application scripts.

Choose a fresh output name. With the native interpreter, `praxis.documents` runs synchronously. Keep source links and units with the relevant data. For delivery in chat, pass the finished path to `await praxis.publish(title, files=[path])` once if a downloadable attachment is needed. Report that path or attachment, and avoid exposing a local server for an offline page.

Use the user's language. Choose a linear `doc` for sequential reading or a `sheet` for an overview. Write the conclusion first, then a `##` heading per panel. Keep exact source names, dates and units next to the relevant claims. A plain answer needs no extra file.

````python
from pathlib import Path
from praxis import documents as docs
print(docs.html_help('flow'))
docs.answer_html('guide.html', '''---
title: 任务如何流转
---
## 协作
```flow
创建 -> 认领 -> 执行 -> 验收
```
## 记录
每次认领保留会话标识。
''', template='sheet', theme='blueprint')
````

`docs.html_help()` lists component syntax. Use `flow` for a sequence, `bars` and `metrics` for numerical evidence, `timeline` for historical events, `steps` for instructions, `compare` for alternatives, `cards` for a gallery, `details` for optional explanations and `callout` for a key conclusion. Use `label | value` on separate lines inside the named fence, or `A -> B -> C` for flow.

Choose `magazine` for editorial long reads, `brief` for concise summaries, `dashboard` for metrics, `gallery` for a collection, `compare` for side-by-side choices, `timeline` for chronology, `deck` for slide-like sections, or `notebook` for working notes. Themes include `auto`, `paper`, `blueprint`, `shadcn`, `sakura`, `forest`, `ink`, `amber`, `ocean`, `plum`, `newsprint` and `night`. Content lives in Markdown. Raw HTML and scripts do not run. Return the generated file path. For untrusted Markdown use `docs.markdown_html` with raw HTML disabled.
