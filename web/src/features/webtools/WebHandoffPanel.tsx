import React, { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  AtSign,
  Check,
  Compass,
  Copy,
  ExternalLink,
  FileSearch,
  Globe,
  Loader2,
  Map as MapIcon,
  Share2,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import type {
  HandoffResult,
  WebCrawlResult,
  WebFetchResult,
  WebMapResult,
  WebScrapeResult,
  WebSearchRpcResult,
} from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { RichMarkdown } from "../../components/RichMarkdown";
import { copyText } from "@/utils/clipboard";

type WebToolAction = "search" | "scrape" | "fetch" | "map" | "crawl";

export const WebHandoffPanel: React.FC<{
  sessionId: string;
  workspace: string;
}> = ({ sessionId, workspace }) => {
  const appendToDraft = useAppStore((s) => s.appendToDraft);
  const pushToast = useAppStore((s) => s.pushToast);

  const [subTab, setSubTab] = useState<"handoff" | "web" | "sources">("handoff");

  // Handoff create & read state
  const [note, setNote] = useState("");
  const [filesCsv, setFilesCsv] = useState("");
  const [lookupId, setLookupId] = useState("");
  const [creatingHandoff, setCreatingHandoff] = useState(false);
  const [handoff, setHandoff] = useState<HandoffResult | null>(null);
  const [copiedPrompt, setCopiedPrompt] = useState(false);

  // Web Research toolkit state
  const [webTool, setWebTool] = useState<WebToolAction>("search");
  const [webInput, setWebInput] = useState("");
  const [runningWeb, setRunningWeb] = useState(false);
  const [searchRes, setSearchRes] = useState<WebSearchRpcResult | null>(null);
  const [scrapeRes, setScrapeRes] = useState<WebScrapeResult | null>(null);
  const [fetchRes, setFetchRes] = useState<WebFetchResult | null>(null);
  const [mapRes, setMapRes] = useState<WebMapResult | null>(null);
  const [crawlRes, setCrawlRes] = useState<WebCrawlResult | null>(null);

  const { data: sessionWeb } = useQuery({
    queryKey: ["web-searches", sessionId],
    queryFn: () => rpc.call("session/webSearches", { session_id: sessionId, limit: 50 }),
    enabled: subTab === "web" || subTab === "sources",
  });

  const createHandoff = async () => {
    setCreatingHandoff(true);
    try {
      const files = filesCsv
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const res = await rpc.call("session/handoff", {
        session_id: sessionId,
        format: files.length > 0 ? "bundle" : "prompt",
        files: files.length > 0 ? files : undefined,
        note: note.trim() || undefined,
      });
      setHandoff(res);
      pushToast("ok", `已生成交接 ${res.handoff_id.slice(0, 8)}`);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setCreatingHandoff(false);
    }
  };

  const readHandoffById = async () => {
    if (!lookupId.trim()) return;
    setCreatingHandoff(true);
    try {
      const res = await rpc.call("session/handoffRead", { handoff_id: lookupId.trim() });
      setHandoff(res);
      pushToast("ok", `已读取交接 ${res.handoff_id.slice(0, 8)}`);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setCreatingHandoff(false);
    }
  };

  const runWebTool = async () => {
    const q = webInput.trim();
    if (!q) return;
    setRunningWeb(true);
    try {
      if (webTool === "search") {
        setSearchRes(await rpc.call("web/search", { workspace, session_id: sessionId, query: q, limit: 8 }));
      } else if (webTool === "scrape") {
        setScrapeRes(await rpc.call("web/scrape", { workspace, session_id: sessionId, url: q }));
      } else if (webTool === "fetch") {
        setFetchRes(await rpc.call("web/fetch", { workspace, session_id: sessionId, url: q }));
      } else if (webTool === "map") {
        setMapRes(await rpc.call("web/map", { workspace, session_id: sessionId, url: q, limit: 40 }));
      } else if (webTool === "crawl") {
        const isUrl = /^https?:\/\//i.test(q);
        setCrawlRes(
          await rpc.call("web/crawl", {
            workspace,
            session_id: sessionId,
            url: isUrl ? q : undefined,
            job_id: isUrl ? undefined : q,
            limit: 10,
          }),
        );
      }
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setRunningWeb(false);
    }
  };

  const clipToDraft = (label: string, url: string, snippet?: string | null) => {
    appendToDraft(
      sessionId,
      `参考来源 [${label}](${url})${snippet ? `\n> ${snippet.slice(0, 240)}` : ""}`,
    );
    pushToast("ok", "已剪藏引用到输入框");
  };

  return (
    <div className="flex h-full flex-col text-xs">
      <div className="flex gap-1 overflow-x-auto border-b px-3 py-2" style={{ borderColor: "var(--border-subtle)" }}>
        {(
          [
            ["handoff", "交接 (Handoff)", <Share2 key="h" size={12} />],
            ["web", "网络工具", <Globe key="w" size={12} />],
            ["sources", `引用 (${sessionWeb?.items.length ?? 0})`, <FileSearch key="s" size={12} />],
          ] as const
        ).map(([id, label, icon]) => (
          <button
            key={id}
            type="button"
            onClick={() => setSubTab(id)}
            className="inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded px-2 py-1"
            style={{
              background: subTab === id ? "var(--accent-soft)" : "transparent",
              color: subTab === id ? "var(--accent)" : "var(--text-secondary)",
            }}
          >
            {icon}
            <span>{label}</span>
          </button>
        ))}
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {subTab === "handoff" && (
          <div className="space-y-3">
            <div
              className="space-y-2 rounded-md border p-2.5"
              style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
            >
              <div className="font-semibold">生成跨 Agent 交接包</div>
              <p className="m-0 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                产出压缩后的历史交接总结与纯 shell CLI 指针（无需 Python，可直接发给 Codex / Claude Code / 其他 Agent）。
              </p>
              <input
                value={note}
                onChange={(e) => setNote(e.target.value)}
                placeholder="交接重点说明（可选）..."
                className="w-full min-w-0 rounded border px-2 py-1 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
              <input
                value={filesCsv}
                onChange={(e) => setFilesCsv(e.target.value)}
                placeholder="附带工作区文件快照，逗号分隔（如 src/main.rs, README.md）"
                className="mono w-full min-w-0 rounded border px-2 py-1 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
              <button
                type="button"
                disabled={creatingHandoff}
                onClick={() => void createHandoff()}
                className="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 font-medium disabled:opacity-50"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                {creatingHandoff && <Loader2 size={12} className="animate-spin" />}
                <span>生成交接提示词</span>
              </button>
            </div>

            {/* Read existing handoff by ID */}
            <div className="flex gap-1.5">
              <input
                value={lookupId}
                onChange={(e) => setLookupId(e.target.value)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
                  if (e.key === "Enter") void readHandoffById();
                }}
                placeholder="按 handoff_id 读取历史交接..."
                className="mono min-w-0 flex-1 rounded border px-2 py-1 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
              <button
                type="button"
                disabled={creatingHandoff || !lookupId.trim()}
                onClick={() => void readHandoffById()}
                className="shrink-0 rounded border px-2.5 py-1 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-default)" }}
              >
                读取
              </button>
            </div>

            {handoff && (
              <div
                className="space-y-2 rounded-md border p-2.5"
                style={{ borderColor: "var(--accent-border)", background: "var(--bg-canvas)" }}
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="mono min-w-0 break-all font-medium" style={{ color: "var(--accent)" }}>
                    {handoff.handoff_id.slice(0, 12)} · through #{handoff.through_seq}
                  </span>
                  <button
                    type="button"
                    onClick={async () => {
                      if (await copyText(handoff.prompt)) {
                        setCopiedPrompt(true);
                        setTimeout(() => setCopiedPrompt(false), 1500);
                      } else {
                        pushToast("warn", "无法写入剪贴板");
                      }
                    }}
                    className="inline-flex shrink-0 items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    {copiedPrompt ? <Check size={12} /> : <Copy size={12} />}
                    <span>{copiedPrompt ? "已复制" : "复制 Prompt"}</span>
                  </button>
                </div>
                <pre
                  className="mono m-0 max-h-80 overflow-auto whitespace-pre-wrap rounded border p-2 text-[11px]"
                  style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
                >
                  {handoff.prompt}
                </pre>
              </div>
            )}
          </div>
        )}

        {subTab === "web" && (
          <div className="space-y-3">
            <div className="flex flex-wrap gap-1">
              {(
                [
                  ["search", "搜索", <Globe key="s" size={11} />],
                  ["scrape", "抓取 Markdown", <FileSearch key="sc" size={11} />],
                  ["fetch", "快速 Fetch", <ExternalLink key="f" size={11} />],
                  ["map", "站点地图", <MapIcon key="m" size={11} />],
                  ["crawl", "爬取 / 查进度", <Compass key="cr" size={11} />],
                ] as const
              ).map(([id, label, icon]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setWebTool(id)}
                  className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px]"
                  style={{
                    borderColor: webTool === id ? "var(--signal)" : "var(--border-subtle)",
                    background: webTool === id ? "var(--signal-soft)" : "transparent",
                    color: webTool === id ? "var(--signal)" : "var(--text-secondary)",
                  }}
                >
                  {icon}
                  <span>{label}</span>
                </button>
              ))}
            </div>

            <div className="flex gap-1.5">
              <input
                value={webInput}
                onChange={(e) => setWebInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
                  if (e.key === "Enter") void runWebTool();
                }}
                placeholder={
                  webTool === "search"
                    ? "输入搜索关键词..."
                    : webTool === "crawl"
                      ? "输入 URL 启动爬取，或输入 job_id 查询状态..."
                      : "输入 https://... 网页地址..."
                }
                className="min-w-0 flex-1 rounded border px-2 py-1 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
              <button
                type="button"
                disabled={runningWeb || !webInput.trim()}
                onClick={() => void runWebTool()}
                className="inline-flex shrink-0 items-center gap-1 rounded px-2.5 py-1 font-medium disabled:opacity-40"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                {runningWeb && <Loader2 size={12} className="animate-spin" />}
                执行
              </button>
            </div>

            {webTool === "search" && searchRes && (
              <div className="space-y-1.5">
                <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                  后端: {searchRes.backend}
                </div>
                {searchRes.error && (
                  <div className="rounded border p-2" style={{ borderColor: "var(--danger)", color: "var(--danger)" }}>
                    {searchRes.error}
                  </div>
                )}
                {(searchRes.results ?? []).map((r, i) => (
                  <div
                    key={i}
                    className="rounded border p-2"
                    style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <a
                        href={r.url}
                        target="_blank"
                        rel="noreferrer"
                        className="min-w-0 flex-1 truncate font-medium hover:underline"
                        style={{ color: "var(--accent)" }}
                      >
                        {r.title || r.url}
                      </a>
                      <button
                        type="button"
                        onClick={() => clipToDraft(r.title || r.url, r.url, r.snippet)}
                        className="inline-flex shrink-0 items-center gap-0.5 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-subtle)" }}
                        title="剪藏引用到输入框"
                      >
                        <AtSign size={10} />
                        引用
                      </button>
                    </div>
                    {r.snippet && (
                      <div className="mt-0.5 line-clamp-2" style={{ color: "var(--text-secondary)" }}>
                        {r.snippet}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}

            {webTool === "scrape" && scrapeRes && (
              <div className="space-y-2 rounded border p-2.5" style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}>
                <div className="flex items-center justify-between gap-2">
                  <span className="min-w-0 flex-1 truncate font-semibold">{scrapeRes.title || scrapeRes.final_url}</span>
                  <button
                    type="button"
                    onClick={() => clipToDraft(scrapeRes.title || scrapeRes.final_url, scrapeRes.final_url, scrapeRes.markdown)}
                    className="inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                  >
                    <AtSign size={11} />
                    剪藏
                  </button>
                </div>
                {scrapeRes.error ? (
                  <div style={{ color: "var(--danger)" }}>{scrapeRes.error}</div>
                ) : (
                  <div className="max-h-96 overflow-y-auto">
                    <RichMarkdown content={scrapeRes.markdown || "(空正文)"} />
                  </div>
                )}
              </div>
            )}

            {webTool === "fetch" && fetchRes && (
              <div className="space-y-1.5 rounded border p-2.5" style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}>
                <div className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                  HTTP {fetchRes.status ?? "-"} · {fetchRes.content_type || "text"}
                </div>
                {fetchRes.error ? (
                  <div style={{ color: "var(--danger)" }}>{fetchRes.error}</div>
                ) : (
                  <pre className="mono m-0 max-h-96 overflow-auto whitespace-pre-wrap text-[11px]">
                    {fetchRes.text || "(空响应)"}
                  </pre>
                )}
              </div>
            )}

            {webTool === "map" && mapRes && (
              <div className="space-y-1">
                {mapRes.error && <div style={{ color: "var(--danger)" }}>{mapRes.error}</div>}
                {(mapRes.links ?? []).map((l, i) => (
                  <div
                    key={i}
                    className="flex items-center justify-between gap-2 rounded border px-2 py-1"
                    style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                  >
                    <a
                      href={l.url}
                      target="_blank"
                      rel="noreferrer"
                      className="mono min-w-0 flex-1 truncate hover:underline"
                      style={{ color: "var(--accent)" }}
                    >
                      {l.url}
                    </a>
                    <button
                      type="button"
                      onClick={() => {
                        setWebTool("scrape");
                        setWebInput(l.url);
                      }}
                      className="shrink-0 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-subtle)" }}
                    >
                      抓取
                    </button>
                  </div>
                ))}
              </div>
            )}

            {webTool === "crawl" && crawlRes && (
              <div className="space-y-2 rounded border p-2.5" style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}>
                <div className="mono break-all text-[11px]">
                  job_id: {crawlRes.job_id || "-"} · 状态: {crawlRes.status || "-"} ({crawlRes.completed ?? 0}/{crawlRes.total ?? 0})
                </div>
                {crawlRes.error && <div style={{ color: "var(--danger)" }}>{crawlRes.error}</div>}
                {(crawlRes.pages ?? []).map((p, idx) => (
                  <div key={idx} className="rounded border p-2" style={{ borderColor: "var(--border-subtle)" }}>
                    <div className="break-all font-medium">{p.title || p.final_url}</div>
                    <div className="mt-0.5 line-clamp-3 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      {p.markdown?.slice(0, 260)}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {subTab === "sources" && (
          <div className="space-y-2">
            {(sessionWeb?.items ?? []).length === 0 ? (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                本会话暂无网络搜索引用记录。
              </div>
            ) : (
              (sessionWeb?.items ?? []).map((item) => (
                <div
                  key={item.seq}
                  className="rounded-md border p-2.5"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                >
                  <div className="mb-1.5 flex items-center justify-between gap-2 text-[11px]">
                    <span className="min-w-0 break-all font-semibold">{item.event.query}</span>
                    <span className="mono shrink-0" style={{ color: "var(--text-muted)" }}>
                      {item.event.backend}
                    </span>
                  </div>
                  <div className="space-y-1">
                    {(item.event.citations ?? []).map((c, idx) => (
                      <div key={idx} className="flex items-center justify-between gap-2">
                        <a
                          href={c.url}
                          target="_blank"
                          rel="noreferrer"
                          className="flex min-w-0 items-center gap-1 truncate hover:underline"
                          style={{ color: "var(--accent)" }}
                        >
                          <ExternalLink size={10} className="shrink-0" />
                          <span className="truncate">{c.title || c.url}</span>
                        </a>
                        <button
                          type="button"
                          onClick={() => clipToDraft(c.title || c.url, c.url)}
                          className="shrink-0 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                          style={{ borderColor: "var(--border-subtle)" }}
                        >
                          引用
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              ))
            )}
          </div>
        )}
      </div>
    </div>
  );
};
export default WebHandoffPanel;
