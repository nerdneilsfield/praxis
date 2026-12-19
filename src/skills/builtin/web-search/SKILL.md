---
name: web-search
description: Web search backend selection, hosted search vs praxis.web.search fallback, and source citation rules.
---

# Web Search

When looking up current external information, follow the active route's search backend:

- **Provider Hosted Search** (`openai-responses` / `xai-responses` when enabled): the Provider executes `web_search` natively and attaches `url_citation` annotations. Do not rerun a hosted search locally via shell or `praxis.web.search`.
- **Fallback search**: call `await praxis.web.search(query, limit=5, backend=None)` inside Python. With `backend=None` (`auto`), Praxis prefers MCP/Magpie, then the configured Praxis backend (`serper`, `tavily`, `brave`, or custom HTTP endpoint).
- **Recoverable errors**: `praxis.web.search(...)` returns a `SearchResponse` with `ok=False` and `error` instead of aborting the turn. Check `res.ok`; if a backend fails or is unavailable, either retry once with another permitted backend or tell the user clearly that web search is unavailable. Never fabricate results or URLs.
- **Disabled mode**: when `web.mode = "off"`, do not attempt to override `backend`.
- **Citations**: preserve source titles and `http://`/`https://` URLs in answers (`[Title](URL)`). For full page text after locating a URL, use `await praxis.web.fetch(url)`.
