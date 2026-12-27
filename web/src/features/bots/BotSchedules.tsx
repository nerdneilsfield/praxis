import { useEffect, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RefreshCw, X } from "lucide-react";
import { rpc } from "../../rpc/connection";
import type { ScheduleKind, ScheduleInfo, SessionSummary } from "../../rpc/types.generated";
import { botSchedulesApi } from "./BotSchedulesApi";

const kinds = {
  at: ["仅一次", "10m 或带时区的 RFC3339 时间"],
  every: ["固定间隔", "30m 或 2h"],
  cron: ["Cron", "0 9 * * 1-5（主机时间）"],
};
const statuses: Record<string, string> = {
  queued: "排队中",
  retained: "待恢复",
  running: "运行中",
  finished: "已完成",
  failed: "失败",
  cancelled: "已取消",
};
const field = "min-w-0 rounded-md border border-[var(--border-default)] bg-[var(--bg-canvas)] px-3 py-2";
const button = "rounded-md px-3 py-2 hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-50";
const muted = "text-xs text-[var(--text-muted)]";
const time = (ms: number) => new Date(ms).toLocaleString();

export function BotSchedules({ bot, onClose }: { bot: SessionSummary; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
  }, []);
  const api = botSchedulesApi(rpc, bot);
  return (
    <dialog
      ref={dialog}
      aria-label="Bot 定时任务"
      onCancel={onClose}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
      className="m-auto max-h-[88dvh] w-[min(36rem,94vw)] overflow-y-auto rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/40"
    >
      <div className="space-y-4 p-4 [overflow-wrap:anywhere]">
        <header className="flex items-center justify-between gap-2">
          <div>
            <h2 className="font-semibold">{bot.name || bot.title || "未命名 Bot"} · 定时任务</h2>
            <p className={muted}>
              {bot.bot_scope === "workspace" ? bot.workspace : "全局"} · {bot.session_id}
            </p>
          </div>
          <button type="button" className={button} aria-label="关闭" onClick={onClose}>
            <X size={18} />
          </button>
        </header>
        {api ? (
          <Tasks key={bot.session_id} api={api} id={bot.session_id} />
        ) : (
          <p role="alert">无法确认目标 Bot，定时任务不可用。</p>
        )}
      </div>
    </dialog>
  );
}

function Tasks({ api, id }: { api: NonNullable<ReturnType<typeof botSchedulesApi>>; id: string }) {
  const client = useQueryClient();
  const [kind, setKind] = useState<ScheduleKind>("at");
  const [spec, setSpec] = useState("");
  const [prompt, setPrompt] = useState("");
  const [editing, setEditing] = useState<ScheduleInfo>();
  const form = useRef<HTMLFormElement>(null);
  function edit(row?: ScheduleInfo) {
    setEditing(row);
    setConfirm(undefined);
    setKind(row?.kind ?? "at");
    setSpec(row?.spec ?? "");
    setPrompt(row?.prompt ?? "");
    save.reset();
    form.current?.scrollIntoView({ block: "nearest" });
  }
  const [confirm, setConfirm] = useState<string>();
  const [history, setHistory] = useState(false);
  const listKey = ["schedules", id, "bot"];
  const list = useQuery({ queryKey: listKey, queryFn: api.list, staleTime: 0 });
  const runs = useQuery({
    queryKey: ["schedule-runs", id, "bot"],
    queryFn: api.runs,
    enabled: history,
    staleTime: 0,
  });
  const refresh = () => client.invalidateQueries({ queryKey: ["schedules"] });
  const save = useMutation({
    mutationFn: () =>
      editing ? api.update(editing, { kind, spec, prompt }) : api.add({ kind, spec, prompt }),
    onSuccess: () => {
      setHistory(false);
      setEditing(undefined);
      setSpec("");
      setPrompt("");
      return refresh();
    },
  });
  const remove = useMutation({
    mutationFn: api.remove,
    onSuccess: () => {
      setConfirm(undefined);
      save.reset();
      return refresh();
    },
  });
  const busy = save.isPending || remove.isPending;
  const view = history ? runs : list;
  return (
    <>
      <form
        ref={form}
        onSubmit={(event) => {
          event.preventDefault();
          if (!busy && spec.trim() && prompt.trim()) {
            setConfirm(undefined);
            remove.reset();
            save.mutate();
          }
        }}
      >
        <fieldset disabled={busy} className="grid gap-2">
          <legend className="mb-2 font-medium">{editing ? "修改计划" : "新建任务"}</legend>
          {editing && (
            <button type="button" onClick={() => edit()} className="justify-self-end text-[var(--accent)]">
              取消修改
            </button>
          )}
          <div className="grid grid-cols-[auto_1fr] gap-2">
            <select
              aria-label="触发方式"
              className={field}
              value={kind}
              onChange={(e) => {
                setKind(e.target.value as ScheduleKind);
                setSpec("");
              }}
            >
              {Object.entries(kinds).map(([value, [label]]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </select>
            <input
              required
              aria-label="时间规则"
              className={field}
              value={spec}
              placeholder={kinds[kind][1]}
              onChange={(e) => setSpec(e.target.value)}
            />
          </div>
          <textarea
            required
            aria-label="任务指令"
            className={field}
            rows={2}
            placeholder="到时发送给此 Bot 的指令"
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
          />
          <div className="flex items-center justify-between gap-3">
            <p className={muted}>创建后自动生效。Cron 和未注明时区的时间按主机时区执行，列表显示本地时间。</p>
            <button
              className={`${button} shrink-0 bg-[var(--signal)]/15 text-[var(--signal)]`}
              disabled={!spec.trim() || !prompt.trim()}
            >
              {save.isPending ? "保存中…" : editing ? "保存修改" : "创建任务"}
            </button>
          </div>
        </fieldset>
        {save.error && <p role="alert">{save.error.message}</p>}
        {save.data && <p role="status">已保存，下次触发时间为 {time(save.data.next_at)}</p>}
      </form>
      <section>
        <div className="flex items-center gap-1 border-b border-[var(--border-subtle)] pb-1">
          {["待触发", "最近 10 次运行"].map((label, index) => (
            <button
              key={label}
              aria-pressed={history === Boolean(index)}
              className={`${button} aria-pressed:text-[var(--signal)]`}
              onClick={() => {
                setHistory(Boolean(index));
                setConfirm(undefined);
              }}
            >
              {label}
            </button>
          ))}
          <button
            aria-label="刷新"
            className={`${button} ml-auto`}
            disabled={view.isFetching || busy}
            onClick={() => void view.refetch()}
          >
            <RefreshCw size={15} className={view.isFetching ? "animate-spin" : ""} />
          </button>
        </div>
        {view.isPending ? (
          <p role="status" className="py-4">
            加载中…
          </p>
        ) : view.error ? (
          <p role="alert">{view.error.message}</p>
        ) : view.data.length === 0 ? (
          <p className="py-4 text-center">{history ? "暂无运行记录" : "暂无待触发任务"}</p>
        ) : history ? (
          runs.data?.map((run) => (
            <article key={run.id} className="space-y-1 border-b border-[var(--border-subtle)] py-3">
              <p className={muted}>
                {time(run.scheduled_at)} · {statuses[run.status] ?? run.status}
              </p>
              <p className="whitespace-pre-wrap">{run.prompt}</p>
              {run.result && (
                <details>
                  <summary className="cursor-pointer">查看结果</summary>
                  <p className="whitespace-pre-wrap">{run.result}</p>
                </details>
              )}
            </article>
          ))
        ) : (
          list.data?.map((row) => (
            <article key={row.id} className="space-y-1 border-b border-[var(--border-subtle)] py-3">
              <p className="whitespace-pre-wrap">{row.prompt}</p>
              <div className="flex flex-wrap items-center justify-between gap-1">
                <p className={muted}>
                  {kinds[row.kind][0]} · {row.spec}
                  <br />
                  下次触发 {time(row.next_at)}
                </p>
                <button className={button} disabled={busy} onClick={() => edit(row)}>
                  修改
                </button>
                {confirm === row.id ? (
                  <div>
                    <button className={button} disabled={busy} onClick={() => setConfirm(undefined)}>
                      取消
                    </button>
                    <button
                      className={`${button} text-[var(--danger)]`}
                      disabled={busy}
                      onClick={() => remove.mutate(row)}
                    >
                      确认移除
                    </button>
                  </div>
                ) : (
                  <button
                    className={button}
                    disabled={busy || editing?.id === row.id}
                    onClick={() => setConfirm(row.id)}
                  >
                    移除
                  </button>
                )}
              </div>
            </article>
          ))
        )}
        {remove.error && <p role="alert">{remove.error.message}</p>}
      </section>
    </>
  );
}
