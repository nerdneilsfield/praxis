import { createStore, useStore } from "zustand";
import { useQuery } from "@tanstack/react-query";
import { rpc, showConnectedSession, useConnection } from "../../rpc/connection";
import { useEffect, useRef, useState } from "react";
import { ArrowUpRight, Bot, X } from "lucide-react";
import type { SessionSummary } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { botName, status, targetsFor, taskDraft } from "./botModel";

const starters = [
  ["今日简报", "汇总可见 Chat 过去 24 小时的变化，按项目列出需要我决定的事项、证据和下一步。只读，不派活。"],
  ["跟进进度", "核对之前派发任务的回报，列出已验证、未回报和受阻的事项。不要重复派活。"],
  ["梳理计划", "根据你的长期职责，帮我把下面的目标拆成可验收的步骤，先给计划，等我确认。\n目标："],
];

export function BotWelcome({ bot }: { bot: SessionSummary }) {
  const append = useAppStore((s) => s.appendToDraft);
  return (
    <section className="mx-auto my-6 max-w-lg px-3 sm:my-16">
      <Bot size={28} className="text-[var(--signal)]" />
      <h2 className="mt-3 text-xl font-semibold [overflow-wrap:anywhere]">{botName(bot)}</h2>
      <p className="mt-2 mb-5 whitespace-pre-wrap text-sm leading-6 text-[var(--text-secondary)] [overflow-wrap:anywhere]">
        {bot.bot_instructions?.trim() || "告诉我你希望长期跟进的事情，也可以随时修改职责。"}
      </p>
      <p className="mb-3 text-xs text-[var(--text-muted)]">
        直接输入任务即可开始，无需关联 Chat。以下快捷操作只添加草稿。
      </p>
      {!bot.archived_at && (
        <div className="flex flex-wrap gap-2">
          {starters.map(([label, text]) => (
            <button
              key={label}
              title={text}
              onClick={() => append(bot.session_id, text)}
              className="inline-flex items-center gap-2 rounded-full border border-[var(--border-default)] px-3 py-2 text-xs hover:bg-[var(--bg-hover)]"
            >
              {label}
              <ArrowUpRight size={13} />
            </button>
          ))}
        </div>
      )}
    </section>
  );
}

function ChatRecap({ bot, chat }: { bot: SessionSummary; chat: SessionSummary }) {
  const recap = useQuery({
    queryKey: ["bot-recap", bot.session_id, chat.session_id, chat.last_seq],
    queryFn: async () => {
      const rows = await rpc.call("session/peerHistory", {
        session_id: bot.session_id,
        target: chat.session_id,
        view: "recap",
        calls: false,
        limit: 1,
      });
      return Array.isArray(rows) && typeof rows[0]?.text === "string" ? rows[0].text : "暂无摘要";
    },
    gcTime: 0,
  });
  return (
    <div className="mx-2 my-1 rounded-md bg-[var(--bg-shell)] p-3 text-xs">
      <pre className="whitespace-pre-wrap font-sans leading-5 [overflow-wrap:anywhere]">
        {recap.error?.message ?? recap.data ?? "正在读取摘要…"}
      </pre>
      <button
        type="button"
        className="mt-1 p-1 text-[var(--signal)]"
        disabled={recap.isFetching}
        onClick={() => void recap.refetch()}
      >
        刷新摘要
      </button>
    </div>
  );
}

export function BotTasks({
  bot,
  chats,
  onClose,
}: {
  bot: SessionSummary;
  chats: SessionSummary[];
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
  }, []);
  const [query, setQuery] = useState("");
  const conn = useConnection();
  const key = ["bot-coordination", bot.session_id];
  const initial = { selected: [] as string[], delegate: false, task: "" };
  const { data: store } = useQuery(
    {
      queryKey: key,
      initialData: () => createStore<typeof initial>(() => initial),
      enabled: false,
      gcTime: Infinity,
    },
    conn.queryClient,
  );
  const { selected, delegate, task } = useStore(store);
  const update = store.setState;
  const setSelected = (selected: string[]) => update({ selected });
  const [preview, setPreview] = useState<string>();

  const targets = targetsFor(bot, chats);
  const chosen = targets.filter((s) => selected.includes(s.session_id));
  const visible = targets.filter((s) =>
    [s.name, s.title, s.workspace, s.session_id].some((v) =>
      v?.toLowerCase().includes(query.trim().toLowerCase()),
    ),
  );
  const ready = chosen.length && chosen.length === selected.length && (!delegate || task.trim());
  return (
    <dialog
      ref={dialog}
      onCancel={onClose}
      aria-label="生成协调草稿"
      className="m-auto w-[min(36rem,94vw)] rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/40"
    >
      <form
        className="flex max-h-[90dvh] flex-col gap-3 p-4"
        onSubmit={(e) => {
          e.preventDefault();
          const { selected, delegate, task } = store.getState();
          const chosen = targets.filter((s) => selected.includes(s.session_id));
          if (!chosen.length || chosen.length !== selected.length || (delegate && !task.trim())) return;
          conn.store
            .getState()
            .appendToDraft(bot.session_id, taskDraft(chosen, delegate, task.trim() || "汇总进展和阻塞项。"));
          update(initial);
          onClose();
        }}
      >
        <header className="flex items-center justify-between">
          <h2 className="truncate font-semibold">{botName(bot)} · 生成协调草稿</h2>
          <button type="button" aria-label="关闭" className="p-2" onClick={onClose}>
            <X size={16} />
          </button>
        </header>
        <input
          autoFocus
          className="rounded-md border border-[var(--border-default)] px-3 py-2"
          type="search"
          aria-label="查找 Chat"
          placeholder="搜索工作区、Chat 名称或 ID"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <div className="max-h-[34dvh] min-h-14 overflow-y-auto">
          {!visible.length && (
            <p className="py-3 text-center text-[var(--text-muted)]">
              {targets.length ? "没有匹配的 Chat" : "当前范围没有可用的项目 Chat"}
            </p>
          )}
          {visible.map((s) => (
            <div key={s.session_id}>
              <div className="flex items-center">
                <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 rounded-lg px-2 py-2 hover:bg-[var(--bg-hover)]">
                  <input
                    type="checkbox"
                    checked={selected.includes(s.session_id)}
                    onChange={(e) =>
                      setSelected(
                        e.target.checked
                          ? [...selected, s.session_id]
                          : selected.filter((id) => id !== s.session_id),
                      )
                    }
                  />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate">{s.name || s.title || s.session_id}</span>
                    <span className="block break-all text-xs text-[var(--text-muted)]" title={s.session_id}>
                      {s.workspace} · {s.session_id.slice(0, 8)}
                    </span>
                  </span>
                  <span className="text-xs">{status(s)}</span>
                </label>
                <button
                  type="button"
                  className="p-2 text-xs text-[var(--signal)]"
                  onClick={() => {
                    if (showConnectedSession(conn, s.session_id)) onClose();
                  }}
                >
                  打开原聊天
                </button>
                <button
                  type="button"
                  aria-label={`查看摘要 ${s.name || s.title || s.session_id}`}
                  aria-expanded={preview === s.session_id}
                  className="p-2 text-xs text-[var(--signal)]"
                  onClick={() => setPreview(preview === s.session_id ? undefined : s.session_id)}
                >
                  {preview === s.session_id ? "收起" : "摘要"}
                </button>
              </div>
              {preview === s.session_id && <ChatRecap bot={bot} chat={s} />}
            </div>
          ))}
        </div>
        <div className="max-h-20 overflow-auto flex flex-wrap gap-2 text-xs">
          {chosen.map((s) => (
            <button
              type="button"
              className="flex max-w-full items-center gap-1 rounded bg-[var(--signal-soft)] px-2 py-1 text-[var(--signal)]"
              key={s.session_id}
              onClick={() => setSelected(selected.filter((id) => id !== s.session_id))}
            >
              <span className="truncate">
                {s.name || s.title} · {s.session_id.slice(0, 8)}
              </span>
              <X size={12} />
            </button>
          ))}
        </div>
        {chosen.length !== selected.length && (
          <button type="button" onClick={() => setSelected(chosen.map((s) => s.session_id))}>
            目标已变动，点击移除失效项
          </button>
        )}
        <div className="flex gap-5">
          {[false, true].map((v) => (
            <label key={String(v)} className="flex items-center gap-2">
              <input
                type="radio"
                name="coordination"
                checked={delegate === v}
                onChange={() => update({ delegate: v })}
              />
              {v ? "请 Bot 派发" : "只读汇总"}
            </label>
          ))}
        </div>
        <textarea
          required={delegate}
          aria-label="任务内容"
          rows={3}
          placeholder={delegate ? "写明每个 Chat 要交付的结果" : "汇总进展和阻塞项。"}
          value={task}
          onChange={(e) => update({ task: e.target.value })}
          className="shrink-0 rounded-md border border-[var(--border-default)] p-2"
        />
        <footer className="flex items-center justify-between gap-2 text-xs">
          <span className="text-[var(--text-muted)]">只写入 Bot 输入框，不向 Chat 发送</span>
          <button
            disabled={!ready}
            className="rounded-md bg-[var(--signal)] px-3 py-2 text-white disabled:opacity-50"
          >
            加入草稿 · {chosen.length}
          </button>
        </footer>
      </form>
    </dialog>
  );
}
