import React, { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Check, Copy, ExternalLink, Globe, Loader2, Share2 } from "lucide-react";
import { rpc } from "../../rpc/client";
import type { HandoffResult, WebSearchRpcResult } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";

export const WebHandoffPanel: React.FC<{
  sessionId: string;
  workspace: string;
}> = ({ sessionId, workspace }) => {
  const pushToast = useAppStore((s) => s.pushToast);

  const [subTab, setSubTab] = useState<"handoff" | "web">("handoff");
  const [note, setNote] = useState("");
  const [filesCsv, setFilesCsv] = useState("");
  const [creatingHandoff, setCreatingHandoff] = useState(false);
  const [handoff, setHandoff] = useState<HandoffResult | null>(null);
  const [copiedPrompt, setCopiedPrompt] = useState(false);

  const [searchQuery, setSearchQuery] = useState("");
  const [searching, setSearching] = useState(false);
  const [liveSearch, setLiveSearch] = useState<WebSearchRpcResult | null>(null);

  const { data: sessionWeb } = useQuery({
    queryKey: ["web-searches", sessionId],
    queryFn: () => rpc.call("session/webSearches", { session_id: sessionId, limit: 30 }),
    enabled: subTab === "web",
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

  const runWebSearch = async () => {
    if (!searchQuery.trim()) return;
    setSearching(true);
    try {
      const res = await rpc.call("web/search", {
        workspace,
        session_id: sessionId,
        query: searchQuery.trim(),
        limit: 8,
      });
      setLiveSearch(res);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSearching(false);
    }
  };

  return (
    <div className="flex h-full flex-col text-xs">
      <div className="flex gap-1 border-b px-3 py-2" style={{ borderColor: "var(--border-subtle)" }}>
        <button
          type="button"
          onClick={() => setSubTab("handoff")}
          className="inline-flex items-center gap-1 rounded px-2.5 py-1"
          style={{
            background: subTab === "handoff" ? "var(--accent-soft)" : "transparent",
            color: subTab === "handoff" ? "var(--accent)" : "var(--text-secondary)",
          }}
        >
          <Share2 size={12} />
          <span>交接 (Handoff)</span>
        </button>
        <button
          type="button"
          onClick={() => setSubTab("web")}
          className="inline-flex items-center gap-1 rounded px-2.5 py-1"
          style={{
            background: subTab === "web" ? "var(--accent-soft)" : "transparent",
            color: subTab === "web" ? "var(--accent)" : "var(--text-secondary)",
          }}
        >
          <Globe size={12} />
          <span>网络检索</span>
        </button>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {subTab === "handoff" ? (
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
                className="w-full rounded border px-2 py-1 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
              <input
                value={filesCsv}
                onChange={(e) => setFilesCsv(e.target.value)}
                placeholder="附带工作区文件快照，逗号分隔（可选，如 src/main.rs, README.md）"
                className="mono w-full rounded border px-2 py-1 text-xs"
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

            {handoff && (
              <div
                className="space-y-2 rounded-md border p-2.5"
                style={{ borderColor: "var(--accent-border)", background: "var(--bg-canvas)" }}
              >
                <div className="flex items-center justify-between">
                  <span className="mono font-medium" style={{ color: "var(--accent)" }}>
                    {handoff.handoff_id.slice(0, 12)} · through #{handoff.through_seq}
                  </span>
                  <button
                    type="button"
                    onClick={async () => {
                      await navigator.clipboard.writeText(handoff.prompt);
                      setCopiedPrompt(true);
                      setTimeout(() => setCopiedPrompt(false), 1500);
                    }}
                    className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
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
        ) : (
          <div className="space-y-3">
            <div className="flex gap-1.5">
              <input
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void runWebSearch();
                }}
                placeholder="调用宿主机 web/search..."
                className="flex-1 rounded border px-2 py-1 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
              <button
                type="button"
                disabled={searching || !searchQuery.trim()}
                onClick={() => void runWebSearch()}
                className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium disabled:opacity-40"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                {searching && <Loader2 size={12} className="animate-spin" />}
                搜索
              </button>
            </div>

            {liveSearch && (
              <div className="space-y-1.5">
                <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                  即时结果 ({liveSearch.backend})
                </div>
                {liveSearch.error && (
                  <div className="rounded border p-2" style={{ borderColor: "var(--danger)", color: "var(--danger)" }}>
                    {liveSearch.error}
                  </div>
                )}
                {(liveSearch.results ?? []).map((r, i) => (
                  <a
                    key={i}
                    href={r.url}
                    target="_blank"
                    rel="noreferrer"
                    className="block rounded border p-2 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                  >
                    <div className="flex items-center justify-between font-medium" style={{ color: "var(--accent)" }}>
                      <span className="truncate">{r.title || r.url}</span>
                      <ExternalLink size={11} className="shrink-0" />
                    </div>
                    {r.snippet && (
                      <div className="mt-0.5 line-clamp-2" style={{ color: "var(--text-secondary)" }}>
                        {r.snippet}
                      </div>
                    )}
                  </a>
                ))}
              </div>
            )}

            <div className="space-y-2">
              <div className="text-[11px] font-medium" style={{ color: "var(--text-muted)" }}>
                本会话引用记录 ({sessionWeb?.items.length ?? 0})
              </div>
              {(sessionWeb?.items ?? []).map((item) => (
                <div
                  key={item.seq}
                  className="rounded border p-2"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                >
                  <div className="mb-1 flex items-center justify-between text-[11px]">
                    <span className="font-medium">{item.event.query}</span>
                    <span className="mono" style={{ color: "var(--text-muted)" }}>
                      {item.event.backend}
                    </span>
                  </div>
                  <div className="space-y-1">
                    {(item.event.citations ?? []).slice(0, 6).map((c, idx) => (
                      <a
                        key={idx}
                        href={c.url}
                        target="_blank"
                        rel="noreferrer"
                        className="flex items-center gap-1 truncate hover:underline"
                        style={{ color: "var(--accent)" }}
                      >
                        <ExternalLink size={10} className="shrink-0" />
                        <span className="truncate">{c.title || c.url}</span>
                      </a>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
