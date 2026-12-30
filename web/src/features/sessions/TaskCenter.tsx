import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronRight, ListChecks, X } from "lucide-react";
import { rpc } from "../../rpc/connection";
import { leaveSidebarBot, scopeLabel } from "../bots/botModel";
import { elapsed } from "../../utils/activity";
import { newClientMsgId } from "../../rpc/client";
import type { SessionSummary } from "../../rpc/types.generated";
import { useAppStore, useSuspendNativeBrowser } from "../../stores/app";

type Session = SessionSummary;

function label(s: Session) {
  return s.name || s.title || s.session_id;
}

function Detail({ session }: { session: Session }) {
  const { data, isError } = useQuery({
    queryKey: ["task-detail", session.session_id, session.last_seq],
    queryFn: () => rpc.call("session/historyPage", { timeline: true, session_id: session.session_id, limit: 80 }),
    retry: false,
  });
  if (!data) return <div>{isError ? "详情加载失败" : "加载中…"}</div>;
  const turn = session.turn_id ?? (session.state === "running" ? null : data.events.slice().reverse().find(e =>
    ["turn_finished", "turn_failed", "turn_cancelled", "turn_started"].includes(e.kind))?.turn_id);
  if (!turn) return <div>等待回合事件…</div>;
  const events = data.events.filter(e => e.turn_id === turn);
  const start = events.find(e => e.kind === "turn_started");
  const end = events.find(e => ["turn_finished", "turn_failed", "turn_cancelled"].includes(e.kind));
  const finish = end ? Date.parse(end.at ?? "") : Date.now();
  const duration = finish - Date.parse(start?.at ?? "");
  const payload = end?.payload as Record<string, unknown> | undefined;
  return (
    <div className="whitespace-pre-wrap break-words py-2">
      {duration >= 0 && <div>耗时 {elapsed(duration)}</div>}
      {String(payload?.reason ?? payload?.error ?? payload?.message ?? payload?.text ??
        (end?.kind === "turn_cancelled" ? "已取消" : "暂无结果"))}
    </div>
  );
}

const filters = ["需处理", "运行中", "全部"] as const;

function taskState(s: Session, waiting: boolean) {
  if (s.archived_at) return "已归档";
  if (s.waiting || waiting) return "待审批";
  if (s.state === "running") return "运行中";
  if (s.interrupted_seq != null) return "已中断";
  if (s.failed) return "失败";
  if (s.blocked) return "受阻";
  if (s.limited) return "已达上限";
  return "";
}

export function TaskCenter({ sessions, waiting }: { sessions: Session[]; waiting: Map<string, number> }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [open, setOpen] = useState(false);
  const [parent, setParent] = useState("");
  const [search, setSearch] = useState("");
  const [expanded, setExpanded] = useState("");
  const [filter, setFilter] = useState<(typeof filters)[number]>("需处理");
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    setExpanded("");
    list.current?.scrollTo(0, 0);
  }, [filter, search, parent]);
  const client = useQueryClient();
  const selectSession = useAppStore(s => s.selectSession);
  const toast = useAppStore(s => s.pushToast);
  useSuspendNativeBrowser(open);
  useEffect(() => {
    if (open) dialog.current?.showModal();
  }, [open]);

  const resume = useMutation({
    mutationFn: (s: Session) => rpc.call("turn/start", {
      session_id: s.session_id,
      workspace: s.workspace,
      client_msg_id: newClientMsgId(),
      turn: { continue: { failed_seq: s.interrupted_seq! } },
    }),
    onSuccess: () => client.invalidateQueries({ queryKey: ["sessions"] }),
    onError: error => toast("error", String(error)),
  });
  const tasks = sessions.flatMap(s => {
    const status = taskState(s, waiting.has(s.session_id));
    if (s.bot_instructions != null || (!s.parent && (!status || s.archived_at))) return [];
    const attention = !!status && status !== "运行中" && status !== "已归档";
    return [{ s, status, rank: attention ? 0 : status === "运行中" ? 1 : 2 }];
  });
  const count = tasks.filter(t => t.rank === 0).length;
  const button = "rounded px-2 py-1 text-[var(--accent)] hover:bg-[var(--bg-hover)] disabled:opacity-50";
  if (!open) return (
    <button type="button" className="flex min-w-0 items-center gap-1 rounded px-1 py-1 text-xs hover:bg-[var(--bg-hover)]"
      title={count ? `任务中心，${count} 项需处理` : "任务中心"} onClick={() => setOpen(true)}>
      <ListChecks size={14} className="shrink-0" /><span className="truncate">任务中心</span>
      {count > 0 && <span className="text-[var(--danger)]">{count}</span>}
    </button>
  );

  const parents = new Map(sessions.map(s => [s.session_id, label(s)]));
  const parentName = (s: Session) => s.parent ? parents.get(s.parent) ?? s.parent : "";
  const query = search.trim().toLowerCase();
  const matches = tasks.filter(({s}) => (!parent || s.parent === parent) && (!query ||
    [label(s), s.title, s.activity, s.workspace, s.project, parentName(s), s.blocked?.reason]
      .some(text => text?.toLowerCase().includes(query))));
  const attention = matches.filter(t => t.rank === 0);
  const groups = { "需处理": attention, "运行中": matches.filter(t => t.rank === 1),
    "全部": matches.sort((a, b) => a.rank - b.rank) };
  const rows = groups[filter];
  const detail = rows.find(t => t.s.session_id === expanded);
  const next = attention[attention.findIndex(t => t.s.session_id === expanded) + 1] ?? attention[0];
  function jump(s: Session) {
    dialog.current?.close();
    leaveSidebarBot();
    selectSession(s.session_id, { workspace: s.workspace });
    const state = useAppStore.getState();
    state.setViewMode("chat");
    if (s.waiting || waiting.has(s.session_id)) state.openRightTab("decisions");
    if (window.innerWidth < 768) state.setSidebarOpen(false);
  }
  return createPortal(
    <dialog ref={dialog} aria-label="任务中心"
      className="m-auto w-[min(94vw,780px)] overflow-hidden rounded-xl bg-[var(--bg-surface)] text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/40"
      onClose={() => { setOpen(false); setExpanded(""); setFilter("需处理"); setParent(""); setSearch(""); }}
      onClick={e => { if (e.target === dialog.current) dialog.current.close(); }}>
      <div className="flex h-[min(82dvh,640px)] flex-col">
        <header className="space-y-2 border-b border-[var(--border-subtle)] p-3">
          <div className="flex items-center justify-between">
            <strong>任务中心</strong>
            <button className={button} onClick={() => dialog.current?.close()}>关闭</button>
          </div>
          <input type="search" className="w-full rounded border border-[var(--border-default)] bg-transparent p-2"
            placeholder="搜索会话或工作区" aria-label="搜索会话或工作区" value={search} onChange={e => setSearch(e.target.value)} />
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <div className="flex gap-1">
              {filters.map(f => <button key={f} aria-pressed={filter === f} onClick={() => setFilter(f)}
                className="rounded-md px-2 py-2 hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]">
                {f} <span className="tabular">{groups[f].length}</span>
              </button>)}
            </div>
            <select aria-label="父会话筛选" className="min-h-8 max-w-full rounded bg-[var(--bg-input)] px-2 sm:max-w-[45%]" value={parent} onChange={e => setParent(e.target.value)}>
              <option value="">全部父会话</option>
              {[...new Set(tasks.flatMap(({s}) => s.parent ? [s.parent] : []))].map(id =>
                <option key={id} value={id}>{parents.get(id) ?? id}</option>)}
            </select>
          </div>
        </header>
        <div className="relative flex min-h-0 flex-1">
          <div ref={list} role="region" aria-label="任务列表" className={`min-w-0 flex-1 overflow-y-auto overscroll-contain px-2 ${detail ? "invisible sm:visible" : ""}`}>
            {!rows.length && <p className="py-10 text-center text-[var(--text-muted)]">
              {query || parent ? "没有匹配的任务" : filter === "需处理" ? "暂无需要处理的任务" : filter === "运行中" ? "暂无运行中的任务" : "暂无任务"}
            </p>}
            {rows.map(({ s, status, rank }) => {
              const selected = expanded === s.session_id;
              const color = rank === 0 ? (status === "待审批" ? "var(--warn)" : "var(--danger)")
                : rank === 1 ? "var(--accent)" : "var(--text-muted)";
              const summary = s.blocked?.reason || s.activity || (s.title !== label(s) && s.title);
              return (
                <div key={s.session_id} className="flex items-center gap-1 border-b border-[var(--border-subtle)] py-1 hover:bg-[var(--bg-hover)] data-[selected]:bg-[var(--accent-soft)]"
                  data-selected={selected || undefined}>
                  <button className="flex min-w-0 flex-1 items-center gap-2 border-l-2 px-2 py-1.5 text-left"
                    style={{ borderColor: rank === 0 ? color : "transparent" }} onClick={() => jump(s)}
                    title={`${label(s)} · ${s.workspace}${summary ? `\n${summary}` : ""}`}>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-medium">{label(s)}</span>
                      <span className="block truncate text-xs text-[var(--text-muted)]">
                        {[parentName(s), scopeLabel(s.project || s.workspace), summary].filter(Boolean).join(" · ")}
                      </span>
                    </span>
                    {status && <span className="shrink-0 text-xs" style={{color}}>{status}</span>}
                  </button>
                  {s.interrupted_seq != null && !s.archived_at && <button className={button} disabled={resume.isPending} onClick={() => resume.mutate(s)}>续做</button>}
                  <button className="rounded p-2 hover:bg-[var(--bg-input)]" aria-expanded={selected} aria-label={`任务详情 ${label(s)}`}
                    onClick={() => setExpanded(selected ? "" : s.session_id)}><ChevronRight size={16}/></button>
                </div>
              );
            })}
          </div>
          {detail && <section aria-label="任务详情" className="absolute inset-0 flex min-w-0 flex-col border-l border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3 sm:static sm:w-[46%]">
            <div className="flex items-center justify-between gap-1">
              <strong className="truncate">{label(detail.s)}</strong>
              <button className="rounded p-2 hover:bg-[var(--bg-hover)]" aria-label="返回任务列表" onClick={() => setExpanded("")}><X size={16}/></button>
            </div>
            <div key={expanded} className="min-h-0 flex-1 overflow-y-auto overscroll-contain text-xs [overflow-wrap:anywhere]">
              <p className="text-[var(--text-muted)]">{detail.s.workspace}</p>
              {detail.s.interrupted_seq != null && <p>中断请求 #{detail.s.interrupted_seq}</p>}
              {detail.s.blocked && <p>{detail.s.blocked.reason}</p>}
              <Detail session={detail.s} />
            </div>
            <div className="flex flex-wrap justify-between gap-1 pt-2 text-xs">
              <button className={button} onClick={() => jump(detail.s)}>{detail.status === "待审批" ? "去审批" : "打开会话"}</button>
              {next && next !== detail && <button className={button} onClick={() => setExpanded(next.s.session_id)}>下一条需处理</button>}
            </div>
          </section>}
        </div>
      </div>
    </dialog>, document.body,
  );
}
