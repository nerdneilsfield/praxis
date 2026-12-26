import { useState } from "react";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { rpc } from "../../rpc/connection";
import { RpcError } from "../../rpc/client";
import type { ExternalSession } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";

const button = "rounded-md border border-[var(--border-subtle)] px-2 py-1.5 hover:bg-[var(--bg-hover)] disabled:opacity-50";
const field = "min-w-0 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-base)] px-2 py-1.5";

export default function ExternalSessions() {
  const [source, setSource] = useState("codex");
  const [query, setQuery] = useState("");
  const [children, setChildren] = useState(false);
  const [selectedId, setSelectedId] = useState<string>();
  const client = useQueryClient();
  const list = useQuery({
    queryKey: ["external", source],
    queryFn: () => rpc.call("external/list", { source }),
    retry: false,
  });
  const listError = list.error instanceof RpcError && list.error.code === -32601
    ? "当前主机的 Praxis daemon 不支持外部会话。请升级并重启该主机上的 daemon。"
    : list.error?.message;
  const selected = list.data?.sessions.find(s => s.id === selectedId && s.available);
  function refresh() {
    void list.refetch();
    if (selectedId) {
      void client.resetQueries({ queryKey: ["external-read", source, selectedId] });
    }
  }
  const term = query.trim().toLowerCase();
  const rows = list.data?.sessions.filter(s => (children || !s.child) &&
    (!term || [s.title, s.workspace, s.id].some(v => v.toLowerCase().includes(term))));
  return <div className="flex h-[70dvh] flex-col gap-3 p-3 text-xs">
    <div className="flex flex-wrap items-center gap-2">
      <select className={field} aria-label="会话来源" value={source}
        onChange={e => { setSource(e.target.value); setSelectedId(undefined); }}>
        <option value="codex">Codex</option><option value="agy">AGY</option>
      </select>
      <input className={field + " flex-1"} placeholder="搜索标题、工作区或 ID" value={query} onChange={e => setQuery(e.target.value)} />
      <label className="flex items-center gap-1"><input type="checkbox" checked={children} onChange={e => setChildren(e.target.checked)} />含子代理</label>
      <button className={button} onClick={refresh} title="刷新列表并回到最新一页">刷新</button>
    </div>
    <div className="grid min-h-0 flex-1 grid-rows-[30%_1fr] gap-3 sm:grid-cols-[32%_1fr] sm:grid-rows-1">
      <div className="overflow-y-auto">
        {list.isPending ? "读取中…" : listError || (!rows?.length && "没有匹配的会话")}
        {rows?.map(s => <button key={s.id} disabled={!s.available}
          className="block w-full rounded-md p-2 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
          style={{ background: selected?.id === s.id ? "var(--accent-soft)" : undefined }}
          title={s.title + "\n" + s.workspace + "\n" + s.id}
          onClick={() => setSelectedId(s.id)}>
          <div className="line-clamp-2 font-medium">{s.title}</div>
          <div className="my-1 truncate opacity-70" dir="rtl">{s.workspace}</div>
          <span className="opacity-70">{new Date(s.updated_at * 1000).toLocaleString()}{s.child && " · 子代理"}{!s.available && " · 缺少记录"}</span>
        </button>)}
      </div>
      {selected ? <Transcript key={selected.id} session={selected} /> :
        <p className="m-auto opacity-70">选择会话只读查看，不会启动代理。</p>}
    </div>
  </div>;
}

function Transcript({ session }: { session: ExternalSession }) {
  const { source, id } = session;
  const [workspace, setWorkspace] = useState(session.workspace);
  const [busy, setBusy] = useState(false);
  const client = useQueryClient();
  const history = useInfiniteQuery({
    queryKey: ["external-read", source, id],
    initialPageParam: undefined as number | undefined,
    queryFn: ({ pageParam }) => rpc.call("external/read", { source, id, before: pageParam }),
    getNextPageParam: page => page.before || undefined,
    retry: false,
    gcTime: 0,
  });

  async function open(resume: boolean) {
    setBusy(true);
    const store = useAppStore.getState();
    try {
      const result = await rpc.call("external/import", {
        source, id, resume, workspace: resume ? undefined : workspace.trim(),
      }, { timeoutMs: 120000 });
      void client.invalidateQueries({ queryKey: ["sessions"] });
      void client.invalidateQueries({ queryKey: ["workspaces"] });
      store.selectSession(result.session_id, { workspace: result.workspace });
      store.setActiveModal(null);
    } catch (err) {
      store.pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const total = history.data?.pages[0].total;
  return <div className="flex min-h-0 min-w-0 flex-col gap-2">
    <div className="truncate font-medium" title={id}>{session.title}</div>
    <div className="min-h-0 flex-1 overflow-auto rounded-md bg-[var(--bg-base)] p-3">
      {history.isPending ? "读取中…" : history.error?.message || (total === 0 && "没有可导入的对话文本")}
      {history.hasNextPage && <button className={button} disabled={history.isFetchingNextPage}
        onClick={() => void history.fetchNextPage()}>加载更早的消息（共 {total} 条）</button>}
      {history.data?.pages.slice().reverse().map(page => <div key={page.before}>
        {page.messages.map((m, i) => <div key={i} className="my-3">
          <div className="mb-1 font-medium text-[var(--accent)]">{m.role === "user" ? "用户" : "助手"} · {m.at}</div>
          <div className="whitespace-pre-wrap break-words text-sm">{m.text}</div>
        </div>)}
      </div>)}
    </div>
    <div className="flex gap-2">
      <input className={field + " flex-1"} placeholder="副本目标工作区" aria-label="副本目标工作区" value={workspace} onChange={e => setWorkspace(e.target.value)} />
      <button className={button} disabled={busy || !total || !workspace.trim()} onClick={() => void open(false)}>导入副本</button>
    </div>
    <div className="flex items-center gap-2">
      <p className="flex-1 opacity-70">副本只包含对话文本。继续原会话会在原工作区启动 ACP，后续消息写入原会话。</p>
      <button className={button} disabled={busy || !total || !session.workspace} onClick={() => void open(true)}>{busy ? "处理中…" : "继续原会话"}</button>
    </div>
  </div>;
}
