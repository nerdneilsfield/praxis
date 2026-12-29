import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ListChecks } from "lucide-react";
import { rpc } from "../../rpc/connection";
import { leaveSidebarBot } from "../bots/botModel";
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
  const seconds = (finish - Date.parse(start?.at ?? "")) / 1000;
  const payload = end?.payload as Record<string, unknown> | undefined;
  return (
    <div className="whitespace-pre-wrap break-words py-2">
      {seconds >= 0 && <div>耗时 {seconds.toFixed(1)} 秒</div>}
      {String(payload?.reason ?? payload?.error ?? payload?.message ?? payload?.text ??
        (end?.kind === "turn_cancelled" ? "已取消" : "暂无结果"))}
    </div>
  );
}

export function TaskCenter({ sessions, waiting }: { sessions: Session[]; waiting: Map<string, number> }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [open, setOpen] = useState(false);
  const [parent, setParent] = useState("");
  const [search, setSearch] = useState("");
  const [expanded, setExpanded] = useState("");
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
  const interrupted = sessions.filter(s => s.interrupted_seq != null && !s.archived_at);
  const button = "rounded px-2 py-1 text-[var(--accent)] hover:bg-[var(--bg-hover)] disabled:opacity-50";
  if (!open) return (
    <button type="button" className="flex min-w-0 items-center gap-1 rounded px-1 py-1 text-xs hover:bg-[var(--bg-hover)]"
      title={interrupted.length ? `任务中心，${interrupted.length} 个中断请求` : "任务中心"} onClick={() => setOpen(true)}>
      <ListChecks size={14} className="shrink-0" /><span className="truncate">任务中心</span>
      {interrupted.length > 0 && <span className="text-[var(--danger)]">{interrupted.length}</span>}
    </button>
  );

  const parents = new Map(sessions.map(s => [s.session_id, label(s)]));
  const agents = sessions.filter(s => s.parent);
  const matches = (s: Session) => (label(s) + " " + s.workspace).toLowerCase().includes(search.trim().toLowerCase());
  const requests = interrupted.filter(matches);
  const children = agents.filter(s => matches(s) && (!parent || s.parent === parent));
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
      className="m-auto max-h-[85vh] w-[min(92vw,640px)] rounded-xl bg-[var(--bg-surface)] p-4 text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/40"
      onClose={() => { setOpen(false); setExpanded(""); }}
      onClick={e => { if (e.target === dialog.current) dialog.current.close(); }}>
      <div className="flex items-center justify-between">
        <strong>任务中心</strong>
        <button className={button} onClick={() => dialog.current?.close()}>关闭</button>
      </div>
      <input className="my-3 w-full rounded border border-[var(--border-default)] bg-transparent p-2"
        placeholder="筛选会话或工作区" value={search} onChange={e => setSearch(e.target.value)} />
      <h3 className="font-semibold">中断请求 ({requests.length})</h3>
      {requests.map(s => (
        <div key={s.session_id} className="flex items-center gap-2 py-2">
          <button className="min-w-0 flex-1 truncate text-left" onClick={() => jump(s)}>
            {label(s)} · {s.workspace} #{s.interrupted_seq}
          </button>
          <button className={button} disabled={resume.isPending} onClick={() => resume.mutate(s)}>续做</button>
        </div>
      ))}
      <div className="mt-4 flex items-center justify-between gap-2">
        <strong>子代理 ({children.length})</strong>
        <select className="max-w-[60%] bg-[var(--bg-surface)]" value={parent} onChange={e => setParent(e.target.value)}>
          <option value="">全部父会话</option>
          {[...new Set(agents.map(s => s.parent!))].map(id =>
            <option key={id} value={id}>{parents.get(id) ?? id}</option>)}
        </select>
      </div>
      {children.map(s => {
        const pending = s.waiting || waiting.has(s.session_id);
        const selected = expanded === s.session_id;
        return (
          <div key={s.session_id} className="border-b border-[var(--border-subtle)] py-2 text-xs">
            <div className="flex items-center gap-2">
              <button className="min-w-0 flex-1 truncate text-left" aria-expanded={selected}
                onClick={() => setExpanded(selected ? "" : s.session_id)}>
                {selected ? "▾" : "▸"} {label(s)} · {s.workspace}
              </button>
              <span>{pending ? "待审批" : s.state === "running" ? "运行中" : s.failed ? "失败" : "空闲"}</span>
              <button className={button} onClick={() => jump(s)}>{pending ? "去审批" : "打开会话"}</button>
            </div>
            {selected && <Detail session={s} />}
          </div>
        );
      })}
    </dialog>, document.body,
  );
}
