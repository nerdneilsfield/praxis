import { useState } from "react";
import { useQuery, useMutation } from "@tanstack/react-query";
import { CalendarRange, Columns3, List, Plus, RefreshCw } from "lucide-react";
import { useConnection } from "../../rpc/connection";
import { sendWithReceipt } from "../../rpc/send";
import type { SharedTask, TaskChange, TaskStatus } from "../../rpc/types.generated";
import "./tasks.css";

const labels: Record<TaskStatus, string> = {
  pending: "待办",
  in_progress: "进行中",
  blocked: "阻塞",
  done: "完成",
  cancelled: "已取消",
};
const states = Object.keys(labels) as TaskStatus[];
const day = 86400000;
const dayOf = (date: string) => Date.parse(date) / day;
const closed = (task: SharedTask) => task.status === "done" || task.status === "cancelled";
const views = [
  ["清单", List],
  ["看板", Columns3],
  ["甘特图", CalendarRange],
] as const;

export default function Tasks() {
  const host = useConnection();
  return <TaskBoard key={host.key} host={host.key} />;
}

function TaskBoard({ host }: { host: string }) {
  const rpc = useConnection().client;
  const [view, setView] = useState<string>("清单");
  const [filter, setFilter] = useState("*");
  const [query, setQuery] = useState("");
  const [form, setForm] = useState<TaskChange | null>(null);
  const [notice, setNotice] = useState("");
  const list = useQuery({
    queryKey: ["shared-tasks", host],
    queryFn: () => rpc.call("tasks/list", {}),
    refetchInterval: 10000,
  });
  const sessions = useQuery({
    queryKey: ["task-assignees", host],
    queryFn: () => rpc.call("sessions/list", { all: true }),
  });
  const rows = list.data?.tasks ?? [];
  const people = new Map([
    ["", "未分配"],
    ["owner", "我"],
  ]);
  for (const s of sessions.data?.sessions ?? [])
    people.set(
      s.session_id,
      `${s.bot_scope ? "Bot" : "Chat"} · ${s.name || s.title || "未命名"} · ${s.session_id.slice(0, 6)}`,
    );
  for (const t of rows)
    if (t.assignee && !people.has(t.assignee)) people.set(t.assignee, t.assignee.slice(0, 8));
  const choices = Array.from(people, ([id, name]) => (
    <option key={id} value={id}>
      {name}
    </option>
  ));
  const change = useMutation({
    mutationFn: (p: TaskChange) => sendWithReceipt(rpc, "tasks/change", p),
    onSuccess: (t) => {
      setNotice(`已保存 #${t.id}`);
      setForm(null);
      void list.refetch();
    },
  });
  const dispatch = useMutation({
    mutationFn: async (t: SharedTask) => {
      const session = sessions.data?.sessions.find((s) => s.session_id === t.assignee);
      if (!session) throw Error("负责人不在当前可用会话中");
      const current = (await rpc.call("tasks/list", { id: t.id })).tasks[0];
      if (!current || current.version !== t.version) throw Error("任务已更新，请刷新后重新派发");
      return sendWithReceipt(rpc, "inbox/queue", {
        session_id: session.session_id,
        workspace: session.workspace,
        text: `请用 praxis.tasks.claim(${t.id}) 认领并完成共享任务 #${t.id}「${t.title}」，核对任务详情，完成后用 praxis.tasks.update 记录结果。\n${t.notes}`,
      });
    },
    onSuccess: (r) => setNotice(`${r.turn_id ? "已启动" : "已排队"} · 消息 #${r.seq}`),
  });
  const pending = change.isPending || dispatch.isPending;
  const error = change.error || dispatch.error || list.error || sessions.error;
  function edit(t?: SharedTask, parent?: number) {
    setNotice("");
    change.reset();
    dispatch.reset();
    setForm(
      t
        ? {
            action: "update",
            id: t.id,
            version: t.version,
            title: t.title,
            notes: t.notes,
            status: t.status,
            assignee: t.assignee ?? "",
            start_date: t.start_date ?? "",
            due_date: t.due_date ?? "",
          }
        : { action: "create", parent_id: parent, status: "pending" },
    );
  }
  const byId = new Map(rows.map((t) => [t.id, t]));
  const children = new Map<number, SharedTask[]>();
  for (const t of rows) {
    const id = t.parent_id ?? 0;
    if (!children.has(id)) children.set(id, []);
    children.get(id)!.push(t);
  }
  const visible = rows.filter(
    (t) =>
      (filter === "*" || (t.assignee ?? "") === filter) &&
      `#${t.id} ${t.title} ${t.notes}`.toLowerCase().includes(query.trim().toLowerCase()),
  );
  const hierarchy: [SharedTask, number][] = [];
  const ids = new Set(visible.map((t) => t.id));
  function visit(parent: number, depth: number) {
    for (const t of children.get(parent) ?? []) {
      if (ids.has(t.id)) hierarchy.push([t, depth]);
      visit(t.id, depth + 1);
    }
  }
  visit(0, 0);
  const card = (t: SharedTask, depth = 0) => {
    const sub = children.get(t.id) ?? [];
    return (
      <article key={t.id} data-state={t.status} style={{ marginInlineStart: Math.min(4, depth) * 14 }}>
        <button className="task-title" onClick={() => edit(t)}>
          <small>#{t.id}</small> {t.title}
        </button>
        <div className="task-meta">
          {t.parent_id && <button onClick={() => edit(byId.get(t.parent_id!))}>↳ #{t.parent_id}</button>}
          {people.get(t.assignee ?? "")}
          {t.due_date && <time>{t.due_date} 截止</time>}
          {sub.length > 0 && (
            <span>
              子任务 {sub.filter(closed).length}/{sub.length}
            </span>
          )}
        </div>
        <div className="task-line">
          <select
            disabled={pending}
            aria-label={`#${t.id} 状态`}
            value={t.status}
            onChange={(e) =>
              change.mutate({
                action: "update",
                id: t.id,
                version: t.version,
                status: e.target.value as TaskStatus,
              })
            }
          >
            {states.map((s) => (
              <option key={s} value={s}>
                {labels[s]}
              </option>
            ))}
          </select>
          {!closed(t) && (
            <>
              <button disabled={pending} onClick={() => edit(undefined, t.id)}>
                ＋ 子任务
              </button>
              {!t.assignee ? (
                <button
                  disabled={pending}
                  onClick={() => change.mutate({ action: "claim", id: t.id, version: t.version })}
                >
                  我来认领
                </button>
              ) : (
                t.assignee !== "owner" && (
                  <button disabled={pending} onClick={() => dispatch.mutate(t)}>
                    派发执行
                  </button>
                )
              )}
            </>
          )}
        </div>
      </article>
    );
  };
  return (
    <section className="shared-tasks">
      <div className="task-line">
        {views.map(([label, Icon]) => (
          <button key={label} aria-pressed={view === label} onClick={() => setView(label)}>
            <Icon size={15} />
            {label}
          </button>
        ))}
        <button
          aria-label="刷新任务"
          onClick={() => {
            void list.refetch();
            void sessions.refetch();
          }}
        >
          <RefreshCw size={14} />
        </button>
        <button className="task-primary" disabled={pending || !!form} onClick={() => edit()}>
          <Plus size={15} />
          新建任务
        </button>
      </div>
      {error ? <p role="alert">{error.message}</p> : notice && <p role="status">{notice}</p>}
      {form ? (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            change.mutate(form);
          }}
        >
          <strong>
            {form.id
              ? `编辑 #${form.id}`
              : form.parent_id
                ? `添加子任务 · #${form.parent_id}`
                : "新建共享任务"}
          </strong>
          <label>
            标题
            <input
              autoFocus
              required
              value={form.title ?? ""}
              onChange={(e) => setForm({ ...form, title: e.target.value })}
            />
          </label>
          <label>
            说明与交付记录
            <textarea
              rows={4}
              value={form.notes ?? ""}
              onChange={(e) => setForm({ ...form, notes: e.target.value })}
            />
          </label>
          <label>
            负责人
            <select
              value={form.assignee ?? ""}
              onChange={(e) => setForm({ ...form, assignee: e.target.value })}
            >
              {choices}
            </select>
          </label>
          <div className="task-line">
            {(["start_date", "due_date"] as const).map((k) => (
              <label key={k}>
                {k === "start_date" ? "开始" : "截止"}
                <input
                  type="date"
                  value={form[k] ?? ""}
                  onChange={(e) => setForm({ ...form, [k]: e.target.value })}
                />
              </label>
            ))}
          </div>
          <small>保存分配后，可在任务卡上单独派发执行。</small>
          <div className="task-line">
            <button
              type="button"
              disabled={pending}
              onClick={() => {
                change.reset();
                setForm(null);
              }}
            >
              取消
            </button>
            <button className="task-primary" disabled={pending || !form.title?.trim()}>
              保存任务
            </button>
          </div>
        </form>
      ) : (
        <>
          <div className="task-line">
            <input
              type="search"
              aria-label="搜索任务"
              placeholder="查找标题、编号或说明"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            <select aria-label="筛选负责人" value={filter} onChange={(e) => setFilter(e.target.value)}>
              <option value="*">全部负责人</option>
              {choices}
            </select>
            <small>{visible.filter((t) => !closed(t)).length} 项未完成</small>
          </div>
          {list.isLoading ? (
            "正在加载…"
          ) : !visible.length ? (
            <p>{rows.length ? "没有匹配的任务" : "暂无共享任务。新建一项，交给自己、Bot 或 Chat。"}</p>
          ) : view === "清单" ? (
            hierarchy.map(([t, d]) => card(t, d))
          ) : view === "看板" ? (
            <div className="task-board">
              {states.map((s) => {
                const lane = visible.filter((t) => t.status === s);
                return (
                  <section
                    key={s}
                    onDragOver={(e) => e.preventDefault()}
                    onDrop={(e) => {
                      e.preventDefault();
                      const t = byId.get(Number(e.dataTransfer.getData("application/x-praxis-task")));
                      if (t && !pending && t.status !== s)
                        change.mutate({ action: "update", id: t.id, version: t.version, status: s });
                    }}
                  >
                    <strong>
                      {labels[s]} · {lane.length}
                    </strong>
                    {lane.map((t) => (
                      <div
                        draggable
                        key={t.id}
                        onDragStart={(e) => e.dataTransfer.setData("application/x-praxis-task", String(t.id))}
                      >
                        {card(t)}
                      </div>
                    ))}
                  </section>
                );
              })}
            </div>
          ) : (
            <Gantt tasks={hierarchy} edit={edit} />
          )}
        </>
      )}
    </section>
  );
}

function Gantt({ tasks, edit }: { tasks: [SharedTask, number][]; edit: (t: SharedTask) => void }) {
  const days = tasks.flatMap(([t]) => [t.start_date, t.due_date].filter((d): d is string => !!d).map(dayOf));
  const first = days.length ? Math.min(...days) : 0;
  const span = days.length ? Math.max(...days) - first + 1 : 1;
  const ticks = Math.min(6, span);
  return (
    <div className="task-gantt">
      <div>
        <strong>排期</strong>
        <div className="task-scale">
          {days.length > 0 &&
            Array.from({ length: ticks }, (_, i) => (
              <time key={i}>
                {new Date(day * (first + Math.round(((span - 1) * i) / Math.max(1, ticks - 1))))
                  .toISOString()
                  .slice(0, 10)}
              </time>
            ))}
        </div>
      </div>
      {tasks.map(([t, depth]) => {
        const start = t.start_date || t.due_date;
        const end = t.due_date || start;
        return (
          <div key={t.id} data-state={t.status}>
            <button style={{ paddingLeft: Math.min(depth, 4) * 12 }} onClick={() => edit(t)}>
              #{t.id} {t.title}
            </button>
            <div>
              {start && end ? (
                <button
                  className="task-bar"
                  aria-label={`${t.title} ${start} 至 ${end}`}
                  title={`${start} 至 ${end} · ${labels[t.status]}`}
                  style={{
                    marginLeft: `${((dayOf(start) - first) / span) * 100}%`,
                    width: `${((dayOf(end) - dayOf(start) + 1) / span) * 100}%`,
                  }}
                  onClick={() => edit(t)}
                />
              ) : (
                <button onClick={() => edit(t)}>＋ 设置排期</button>
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
}
