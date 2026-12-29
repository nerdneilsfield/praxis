import { useState } from "react";
import {
  Library,
  Telescope,
  ListChecks,
  Waypoints,
  MessagesSquare,
  ChartColumn,
  Search,
  Trash2,
  Bookmark,
} from "lucide-react";
import {
  roles,
  type BotTemplate,
  cadenceLabels,
  nextLocalHour,
  type TaskSetup,
  type Cadence,
} from "./botModel";
import type { SessionSummary } from "../../rpc/types.generated";

const symbols = {
  个人事务: ListChecks,
  研究情报: Telescope,
  项目协作: Waypoints,
  知识管理: Library,
  内容沟通: MessagesSquare,
  运营分析: ChartColumn,
  我的模板: Bookmark,
};
const categories = ["推荐", ...Object.keys(symbols), "全部"];

export function BotStarters({
  create,
  browse,
}: {
  create: (template?: BotTemplate) => void;
  browse: () => void;
}) {
  return (
    <section className="mx-auto flex w-full max-w-lg flex-col items-center gap-4 px-4 py-10 text-center">
      <h2 className="text-xl font-semibold">创建 Bot</h2>
      <p className="text-sm text-[var(--text-secondary)]">选择一个起点，再指定 Bot 的工作区和任务。</p>
      <div className="w-full divide-y divide-[var(--border-subtle)]">
        {roles.slice(0, 3).map((role) => {
          const Icon = symbols[role.category as keyof typeof symbols];
          return (
            <button
              key={role.name}
              onClick={() => create(role)}
              className="flex w-full items-center gap-3 rounded-lg px-2 py-3 text-left hover:bg-[var(--bg-hover)]"
            >
              <Icon size={19} className="shrink-0 text-[var(--accent)]" />
              <span>
                <strong className="block text-sm font-medium">{role.name}</strong>
                <span className="text-xs text-[var(--text-muted)]">{role.summary}</span>
              </span>
            </button>
          );
        })}
      </div>
      <div className="flex flex-wrap justify-center gap-2 text-sm">
        <button
          className="rounded-lg bg-[var(--text-primary)] px-3 py-2 font-medium text-[var(--bg-shell)]"
          onClick={() => create()}
        >
          空白 Bot
        </button>
        <button
          className="rounded-lg px-3 py-2 text-[var(--accent)] hover:bg-[var(--bg-hover)]"
          onClick={browse}
        >
          全部模板
        </button>
      </div>
    </section>
  );
}
export function BotLibrary({
  personal,
  create,
  remove,
}: {
  personal: BotTemplate[];
  create: (r: BotTemplate) => void;
  remove: (name: string) => void;
}) {
  const [category, setCategory] = useState("推荐");
  const [query, setQuery] = useState("");
  const term = query.trim().toLowerCase();
  const visible = term
    ? [...personal, ...roles].filter((r) =>
        [r.summary, r.category, r.name, r.output, r.firstTask, r.instructions]
          .join(" ")
          .toLowerCase()
          .includes(term),
      )
    : category === "推荐"
      ? roles.slice(0, 6)
      : category === "全部"
        ? [...personal, ...roles]
        : category === "我的模板"
          ? personal
          : roles.filter((r) => r.category === category);
  return (
    <section aria-label="Bot 模板库" className="space-y-3">
      <label className="flex min-h-10 items-center gap-2 rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] px-3 text-[var(--text-muted)]">
        <Search size={16} />
        <input
          type="search"
          className="w-full min-w-0 bg-transparent py-2 text-base text-[var(--text-primary)] outline-none sm:text-sm"
          aria-label="搜索全部模板"
          placeholder={`搜索 ${roles.length + personal.length} 个模板，例如会议、选型、日程`}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      </label>
      <div className="flex flex-wrap gap-1" aria-label="模板分类">
        {categories.map((c) => (
          <button
            type="button"
            key={c}
            aria-pressed={!term && category === c}
            onClick={() => {
              setCategory(c);
              setQuery("");
            }}
            className="min-h-9 rounded-md px-2 text-[0.8125rem] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:font-semibold aria-pressed:text-[var(--accent)]"
          >
            {c}
          </button>
        ))}
      </div>
      <div className="grid gap-2 [grid-template-columns:repeat(auto-fit,minmax(min(100%,18rem),1fr))]">
        {visible.map((role) => {
          const Icon = symbols[role.category as keyof typeof symbols];
          return (
            <div className="relative" key={role.category + role.name}>
              <button
                onClick={() => create(role)}
                className="group flex h-full w-full items-start gap-3 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4 text-left hover:border-[var(--accent)] hover:bg-[var(--bg-hover)]"
              >
                <Icon size={19} className="mt-0.5 shrink-0 text-[var(--signal)]" />
                <span className="min-w-0">
                  <strong className="block truncate pr-6 text-[0.9375rem] font-semibold">{role.name}</strong>
                  <span className="mt-1 block text-[0.8125rem] leading-relaxed text-[var(--text-secondary)] [overflow-wrap:anywhere]">
                    {role.summary}
                  </span>
                </span>
              </button>
              {role.setup && (
                <button
                  aria-label={`移除模板 ${role.name}`}
                  className="absolute right-1 top-1 rounded p-2 hover:text-[var(--danger)]"
                  onClick={() => remove(role.name)}
                >
                  <Trash2 size={15} />
                </button>
              )}
            </div>
          );
        })}
      </div>
      {!visible.length && (
        <p className="py-4 text-sm text-[var(--text-muted)]">
          {term ? "没有匹配的模板" : "创建时选择「保存为模板」，可以复用职责、任务、交付要求和执行时间。"}
        </p>
      )}
    </section>
  );
}

const field =
  "mt-1 block w-full min-w-0 rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] p-2 text-base font-normal sm:text-sm";
export function BotTaskFields({
  existing,
  task,
  change,
  chats,
}: {
  existing: boolean;
  task: TaskSetup;
  change: (patch: Partial<TaskSetup>) => void;
  chats: SessionSummary[];
}) {
  const [search, setSearch] = useState("");
  return (
    <div className="mt-3 space-y-3 text-sm font-medium">
      <label className="block">
        {existing ? "任务内容" : "第一项任务"}
        <textarea
          className={field}
          rows={3}
          placeholder={existing ? "说说希望 Bot 完成的事" : "说说希望 Bot 完成的事，留空仅创建助手"}
          required={task.cadence !== "draft"}
          value={task.firstTask}
          onChange={(e) => change({ firstTask: e.target.value })}
        />
      </label>
      <label className="block">
        交付要求
        <textarea
          className={field}
          rows={2}
          value={task.output}
          placeholder="例如对比表、附出处的清单、文件路径"
          onChange={(e) => change({ output: e.target.value })}
        />
      </label>
      {chats.length > 0 && (
        <details className="rounded-lg border border-[var(--border-default)] px-3">
          <summary className="cursor-pointer py-2.5">
            参考对话 · {task.sources.length ? `已选 ${task.sources.length} 个` : "按需查找"}
          </summary>
          <p className="mb-2 text-xs font-normal text-[var(--text-secondary)]">
            指定本次任务的参考范围，不改变 Bot 的访问权限。
          </p>
          <input
            type="search"
            className={field}
            aria-label="筛选参考对话"
            placeholder="按名称、目录或 ID 查找"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          <div className="max-h-44 overflow-y-auto py-2">
            {chats
              .filter((c) =>
                [c.name, c.title, c.workspace, c.session_id]
                  .join(" ")
                  .toLowerCase()
                  .includes(search.toLowerCase()),
              )
              .map((c) => (
                <label key={c.session_id} className="flex min-h-10 items-center gap-2 py-1 font-normal">
                  <input
                    type="checkbox"
                    checked={task.sources.includes(c.session_id)}
                    onChange={(e) =>
                      change({
                        sources: e.target.checked
                          ? [...task.sources, c.session_id]
                          : task.sources.filter((id) => id !== c.session_id),
                      })
                    }
                  />
                  <span className="min-w-0 truncate">
                    {c.name || c.title || "未命名"}
                    <span className="block truncate font-mono text-xs text-[var(--text-muted)]">
                      {c.session_id.slice(0, 8)} · {c.workspace}
                    </span>
                  </span>
                </label>
              ))}
          </div>
        </details>
      )}
      <div className="flex flex-wrap items-end gap-2">
        <label className="min-w-0 grow">
          执行方式
          <select
            className={field}
            value={task.cadence}
            onChange={(e) => {
              const cadence = e.target.value as Cadence;
              change(cadence === "at" && !task.date ? { cadence, date: nextLocalHour() } : { cadence });
            }}
          >
            {Object.entries(cadenceLabels).map(([id, label]) => (
              <option value={id} key={id}>
                {label}
              </option>
            ))}
          </select>
        </label>
        {task.cadence === "weekly" && (
          <label>
            星期
            <select
              className={field}
              value={task.weekday}
              onChange={(e) => change({ weekday: Number(e.target.value) })}
            >
              {Array.from("日一二三四五六").map((c, i) => (
                <option key={c} value={i}>
                  周{c}
                </option>
              ))}
            </select>
          </label>
        )}
        {["daily", "weekly", "weekdays"].includes(task.cadence) && (
          <label>
            主机时间
            <input
              type="time"
              className={field}
              required
              value={task.time}
              onChange={(e) => change({ time: e.target.value })}
            />
          </label>
        )}
        {task.cadence === "at" && (
          <label className="min-w-0">
            本地时间
            <input
              type="datetime-local"
              className={field}
              required
              value={task.date}
              onChange={(e) => change({ date: e.target.value })}
            />
          </label>
        )}
        {task.cadence === "every" && (
          <label className="min-w-0">
            间隔
            <input
              className={field}
              placeholder="30m 或 2h"
              required
              value={task.interval}
              onChange={(e) => change({ interval: e.target.value })}
            />
          </label>
        )}
      </div>
      <p className="text-xs font-normal leading-relaxed text-[var(--text-muted)]">
        {task.cadence === "draft"
          ? "只填入草稿，稍后在 Bot 对话中发送。"
          : task.cadence === "now"
            ? "立即发送任务，忙碌时排队。结果保存在 Bot 对话。"
            : "由主机定时执行，浏览器可以关闭。结果保存在 Bot 对话，可在「定时任务」管理。"}
      </p>
    </div>
  );
}
