---
name: answer-me-with-html
description: Build an offline HTML explanation, comparison, visual report or diagram with the bundled Answer Me With HTML renderer and praxis.documents. Use for a requested visual page or when a complex answer benefits from a page.
---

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

`docs.html_help()` lists the components. Use `docs.html_help('format')` for extended Markdown, or ask for a component by name. Themes include `auto`, `paper`, `shadcn` and `blueprint`. Use tables with `{table sort filter}` on the following line for comparisons. Check the output, then return its path. No hosting or automatic browser opening is required. Only use trusted authored markup for this renderer. For untrusted Markdown use `docs.markdown_html` with raw HTML disabled.
