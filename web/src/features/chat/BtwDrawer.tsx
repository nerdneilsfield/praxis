import React, { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { GitFork, Maximize2, Minimize2, Plus, Send, Square, Trash2, X } from "lucide-react";
import { useConnection } from "../../rpc/connection";
import { sendWithReceipt } from "../../rpc/send";
import { useAppStore } from "../../stores/app";
import { RichMarkdown } from "../../components/RichMarkdown";
import { PromptEnhancer } from "../prompts/PromptEnhancer";
import { botHref } from "../bots/botModel";
import {
  contextKey,
  contextOptions,
  followups,
  historyOf,
  modelKey,
  readScope,
  topicOf,
  type BtwState,
  type Topic,
} from "./discussion";

interface Props {
  sessionId: string;
  workspace: string;
  acp: boolean;
  canSteer: boolean;
  model: string;
  btw: BtwState;
  onAsk: (question: string, grill: boolean, native: boolean) => void;
  onCancel: () => void;
}
const button =
  "inline-flex min-h-8 shrink-0 items-center justify-center gap-1 rounded-lg px-2 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-40";
const field =
  "min-w-0 rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] px-2 py-1.5 text-sm";
const modes = { btw: "BTW", grill: "Grill Me", optimize: "优化提示词" };
const title = (topic: Topic) =>
  topic.name || (topic.source || topic.turns[0]?.question || topic.draft)?.slice(0, 32) || "新话题";

export function BtwDrawer(props: Props) {
  const topic = topicOf(props.btw);
  if (!props.btw.open || !topic) return null;
  return <Discussion key={`${props.sessionId}:${topic.id}`} {...props} topic={topic} />;
}

function Discussion({
  sessionId: sid,
  workspace,
  btw,
  topic,
  acp,
  model,
  canSteer,
  onAsk,
  onCancel,
}: Props & { topic: Topic }) {
  const { client, store, storage } = useConnection();
  const cache = useQueryClient();
  const live = useAppStore((s) => s.sessions[sid]);
  const state = store.getState();
  const main = useAppStore((s) => s.drafts[sid]);
  const [wide, setWide] = useState(false);
  const [native, setNative] = useState(false);
  const [choice, setChoice] = useState(() => storage.getItem(modelKey) || "");
  const [scope, setScope] = useState(() => readScope(storage));
  const [sending, setSending] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [target, setTarget] = useState("");
  const [editing, setEditing] = useState(false);
  const body = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const draft = useRef<HTMLTextAreaElement>(null);
  const active = Boolean(btw.requestId);
  const busy = active || sending;
  const grill = topic.mode === "grill";
  const optimizing = topic.mode === "optimize";
  const turns = historyOf(topic);
  const last = topic.turns.at(-1);
  const patch = (values: Partial<Topic>) => store.getState().editTopic(sid, values);
  const close = () => store.getState().setBtwOpen(sid, false);
  const catalog = useQuery({
    queryKey: ["models", workspace],
    queryFn: () => client.call("models/list", { workspace: workspace || undefined }),
    enabled: !optimizing,
  });
  const data = catalog.data as { current?: string; models?: { key: string; usable?: boolean }[] } | undefined;
  const available = data?.models?.filter((m) => m.usable !== false).map((m) => m.key) ?? [];
  const chosen = choice || data?.current || "";
  const missing = !!data && !available.includes(chosen);
  const directory = useQuery({
    queryKey: ["sessions/list"],
    queryFn: () => client.call("sessions/list", {}),
    enabled: optimizing,
  });
  const bots = (directory.data?.sessions ?? []).filter(
    (s) =>
      s.bot_instructions != null &&
      s.session_id !== sid &&
      !s.archived_at &&
      (s.bot_scope === "global" || s.workspace === workspace),
  );
  const text = topic.result?.trim() || "";
  const useNative = native && !grill && !acp;
  const prompt =
    topic.draft.trim() ||
    (grill && topic.decisions && turns.length ? "根据已确认的决定继续，信息足够时整理共识。" : "");
  useEffect(() => {
    if (body.current && follow.current) body.current.scrollTop = body.current.scrollHeight;
  }, [btw.streamingAnswer, topic.turns.length, last?.answer]);
  function changeMode(mode: Topic["mode"]) {
    if (mode === topic.mode) return;
    setScope(readScope(storage));
    setChoice(storage.getItem(modelKey) || "");
    const seed = topic.source ?? topic.turns[0]?.question ?? (topic.draft || main?.text);
    patch({
      mode,
      ...(mode !== "btw" && seed ? { source: seed } : {}),
      ...(mode === "grill" && !topic.turns.length && !topic.draft && seed ? { draft: seed } : {}),
    });
  }
  function ask() {
    if (busy || !prompt || (!useNative && (missing || !chosen))) return;
    follow.current = true;
    onAsk(prompt, grill, useNative);
  }
  function decide(lines: string[]) {
    const previous = topic.decisions
      .split("\n")
      .filter((row) => row && !lines.some((line) => row.startsWith(line.split(" → ")[0] + " → ")));
    const selected = new Set([...previous, ...lines]);
    patch({ decisions: [...selected].join("\n") });
  }
  function savePref(key: string, value: string) {
    try {
      storage.setItem(key, value);
      return true;
    } catch {
      state.pushToast("error", "无法保存讨论设置");
      return false;
    }
  }
  async function deliver(method: "new" | "fork" | "append" | "bot" | "queue" | "steer") {
    if (busy) return;
    setSending(true);
    try {
      if (method === "fork" || method === "new") {
        const result =
          method === "fork"
            ? await client.call("session/fork", { session_id: sid, btw_turns: turns })
            : await client.call("session/create", { workspace });
        const draft = optimizing && text ? text : topic.decisions.trim();
        if (draft) store.getState().setDraftText(result.session_id, draft);
        void cache.invalidateQueries({ queryKey: ["sessions/list"] });
        window.location.hash = "";
        store.getState().selectSession(result.session_id, { workspace: result.workspace || workspace });
      } else if (method === "append" || method === "bot") {
        const dest = method === "bot" ? target : sid;
        const current = store.getState().drafts[dest];
        if (current?.queueEdit) throw new Error("请先退出目标会话的队列编辑");
        store.getState().appendToDraft(dest, text);
        if (method === "bot") window.location.hash = botHref(dest);
      } else {
        const params = { session_id: sid, text, turn_id: live.turnId };
        if (method === "steer") {
          const res = await sendWithReceipt(client, "inbox/steer", params);
          toast.success(res.retained ? "消息已保留" : "已提交补充", { style: { pointerEvents: "none" } });
        } else {
          await sendWithReceipt(client, "inbox/queue", { session_id: sid, workspace, text });
          toast.success(live.busy ? "已加入队列" : "已提交到当前对话", { style: { pointerEvents: "none" } });
        }
      }
      close();
    } catch (e) {
      state.pushToast("error", e instanceof Error ? e.message : String(e));
    } finally {
      setSending(false);
    }
  }
  const actions = (
    <div className="flex max-w-full flex-wrap items-center gap-1">
      <button className={button} disabled={busy} onClick={() => void deliver("append")}>
        追加到草稿
      </button>
      <button className={button} disabled={busy} onClick={() => void deliver("queue")}>
        {live.busy || live.paused ? "加入队列" : "发送到当前 Chat"}
      </button>
      {live.busy && canSteer && live.turnId && (
        <button className={button} disabled={busy} onClick={() => void deliver("steer")}>
          Steer 当前回合
        </button>
      )}
      <button className={button} disabled={busy || !workspace} onClick={() => void deliver("new")}>
        新 Chat 草稿
      </button>
      {bots.length > 0 && (
        <>
          <select
            aria-label="目标 Bot"
            className={`${field} max-w-40`}
            value={target}
            onChange={(e) => setTarget(e.target.value)}
          >
            <option value="">选择 Bot</option>
            {bots.map((b) => (
              <option key={b.session_id} value={b.session_id}>
                {b.name || b.title || b.session_id}
              </option>
            ))}
          </select>
          <button
            className={button}
            disabled={busy || !bots.some((b) => b.session_id === target)}
            onClick={() => void deliver("bot")}
          >
            交给 Bot 草稿
          </button>
        </>
      )}
    </div>
  );
  return (
    <section
      aria-label="旁路讨论"
      className={`btw-drawer flex min-w-0 shrink-0 flex-col overflow-hidden border-y border-[var(--border-default)] bg-[var(--bg-surface)] text-[var(--text-primary)] ${wide || optimizing ? "fixed inset-0 z-[85] m-auto h-[94dvh] w-[min(960px,98vw)] rounded-2xl border shadow-2xl" : "h-[min(54dvh,560px)]"}`}
    >
      <header className="flex flex-wrap items-center gap-1 border-b border-[var(--border-subtle)] px-2 py-1.5">
        <div className="flex items-center gap-0.5 rounded-lg bg-[var(--bg-input)] p-0.5">
          {(Object.keys(modes) as Topic["mode"][]).map((mode) => (
            <button
              type="button"
              key={mode}
              className={`${button} aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]`}
              aria-pressed={topic.mode === mode}
              disabled={busy}
              onClick={() => changeMode(mode)}
            >
              {modes[mode]}
            </button>
          ))}
        </div>
        <div className="ml-auto flex gap-0.5">
          {!optimizing && (
            <button
              className={button}
              aria-label={wide ? "缩小讨论" : "放大讨论"}
              onClick={() => setWide(!wide)}
            >
              {wide ? <Minimize2 size={15} /> : <Maximize2 size={15} />}
            </button>
          )}
          <button className={button} aria-label="关闭旁路讨论" onClick={close}>
            <X size={16} />
          </button>
        </div>
      </header>
      <div className="flex flex-wrap items-center gap-1 px-2 py-1">
        {editing ? (
          <input
            autoFocus
            aria-label="话题名称"
            className={`${field} flex-1`}
            value={topic.name}
            placeholder={title(topic)}
            onChange={(e) => patch({ name: e.target.value })}
            onKeyDown={(e) => {
              if (e.key === "Enter") setEditing(false);
            }}
            onBlur={() => setEditing(false)}
          />
        ) : (
          <select
            className={`${field} flex-1 basis-24`}
            aria-label="切换话题"
            disabled={busy}
            value={topic.id}
            onChange={(e) => state.switchTopic(sid, e.target.value)}
          >
            {btw.topics.map((t, i) => (
              <option key={t.id} value={t.id}>
                {i + 1} · {title(t)}
              </option>
            ))}
          </select>
        )}
        <button className={button} disabled={busy} onClick={() => setEditing(true)}>
          改名
        </button>
        <button
          className={button}
          aria-label="新话题"
          title="新话题"
          disabled={busy}
          onClick={() => state.switchTopic(sid)}
        >
          <Plus size={15} />
        </button>
        {turns.length > 0 && !acp && (
          <button
            className={button}
            title="派生为独立会话"
            disabled={busy}
            onClick={() => void deliver("fork")}
          >
            <GitFork size={14} />
            派生
          </button>
        )}
        {deleting ? (
          <>
            <button className={button} onClick={() => state.switchTopic(sid, undefined, true)}>
              确认删除话题
            </button>
            <button className={button} onClick={() => setDeleting(false)}>
              保留
            </button>
          </>
        ) : (
          <button className={button} aria-label="删除话题" disabled={busy} onClick={() => setDeleting(true)}>
            <Trash2 size={14} />
          </button>
        )}
      </div>
      {btw.error && (
        <div role="alert" className="px-3 text-xs text-[var(--danger)]">
          {btw.error}
        </div>
      )}
      {optimizing ? (
        <PromptEnhancer
          sessionId={sid}
          workspace={workspace}
          topic={topic}
          actions={actions}
          onClose={close}
          onSaveTemplate={(template) => {
            close();
            window.dispatchEvent(
              new CustomEvent("praxis:open-prompts", { detail: { sessionId: sid, template } }),
            );
          }}
        />
      ) : (
        <>
          <div
            ref={body}
            onScroll={(event) => {
              const el = event.currentTarget;
              follow.current = el.scrollHeight - el.clientHeight - el.scrollTop < 24;
            }}
            className="min-h-0 flex-1 space-y-3 overflow-y-auto px-3 py-2 text-sm"
          >
            {!topic.turns.length && (
              <p className="text-[var(--text-muted)]">
                {grill
                  ? "说说你想做的事。先查能查到的事实，再问会改变方案的问题。可随时生成提示词。"
                  : "在这里单独讨论，不向主会话发送消息。话题保存在本机。"}
              </p>
            )}
            {topic.turns.map((t, i) => (
              <div key={i} className="space-y-2">
                <p className="whitespace-pre-wrap break-words font-medium text-[var(--accent)]">
                  {t.question}
                </p>
                <RichMarkdown
                  content={t.choices?.length ? t.summary || "" : t.answer || btw.streamingAnswer || "思考中…"}
                  workspace={workspace}
                />
                {t.choices?.map((q, j) => (
                  <div key={j} className="space-y-2 rounded-lg border border-[var(--border-subtle)] p-3">
                    <strong>
                      {j + 1}. {q.question}
                    </strong>
                    <p className="text-xs text-[var(--text-secondary)]">{q.reason}</p>
                    {[q.recommendation, ...q.alternatives].map((v, n) => {
                      const opt = q.question + " → " + v;
                      return (
                        <button
                          className="block w-full rounded-md bg-[var(--bg-input)] p-2 text-left text-sm hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)]"
                          key={n}
                          disabled={busy}
                          aria-pressed={topic.decisions.split("\n").includes(opt)}
                          onClick={() => decide([opt])}
                        >
                          {n === 0 ? "推荐 · " : ""}
                          {v}
                        </button>
                      );
                    })}
                  </div>
                ))}
                {t.choices?.length && i === topic.turns.length - 1 ? (
                  <div className="flex flex-wrap gap-2">
                    <button
                      className={button}
                      disabled={busy}
                      onClick={() => decide(t.choices!.map((q) => q.question + " → " + q.recommendation))}
                    >
                      接受本轮推荐
                    </button>
                    <button
                      className={button}
                      onClick={() =>
                        patch({
                          draft: [topic.draft, "跳过本轮未决定的问题，继续讨论其他关键选择。"]
                            .filter(Boolean)
                            .join("\n"),
                        })
                      }
                    >
                      跳过本轮
                    </button>
                  </div>
                ) : null}
                {t.sources?.length ? (
                  <details className="break-all text-xs text-[var(--text-muted)]">
                    <summary>参考与只读操作</summary>
                    {t.sources.join(" · ")}
                  </details>
                ) : null}
              </div>
            ))}
          </div>
          <div className="max-h-[55%] shrink-0 space-y-1.5 overflow-auto border-t border-[var(--border-subtle)] px-2 py-2">
            {(grill || topic.decisions) && (
              <details open={!!topic.decisions}>
                <summary className="cursor-pointer text-xs text-[var(--text-muted)]">
                  我的决定 · {topic.decisions.split("\n").filter(Boolean).length} 项
                </summary>
                <textarea
                  aria-label="我的决定"
                  rows={2}
                  className={`${field} w-full resize-y`}
                  value={topic.decisions}
                  onChange={(e) => patch({ decisions: e.target.value })}
                />
              </details>
            )}
            <div className="flex items-center gap-1 overflow-x-auto">
              <select
                aria-label="快捷追问"
                className={`${field} max-w-32`}
                value=""
                onChange={(e) => {
                  patch({ draft: [topic.draft, e.target.value].filter(Boolean).join("\n") });
                  draft.current?.focus();
                }}
              >
                <option value="">快捷追问</option>
                {followups.map(([name, q]) => (
                  <option key={name} value={q}>
                    {name}
                  </option>
                ))}
              </select>
              <button
                disabled={busy}
                className={`${button} text-[var(--accent)]`}
                onClick={() => changeMode("optimize")}
              >
                生成提示词
              </button>
              {main?.text && (
                <button
                  className={button}
                  disabled={busy}
                  onClick={() => patch({ draft: [topic.draft, main.text].filter(Boolean).join("\n") })}
                >
                  带入主草稿
                </button>
              )}
            </div>
            <textarea
              ref={draft}
              className={`${field} block w-full resize-y`}
              rows={2}
              value={topic.draft}
              aria-label="旁路输入"
              placeholder={grill ? "描述需求，或直接回答上面的问题" : "输入旁路问题，Enter 发送"}
              onChange={(e) => patch({ draft: e.target.value })}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  ask();
                }
              }}
            />
            <div className="flex min-w-0 items-center gap-1">
              <select
                aria-label="讨论模型"
                className={`${field} flex-1`}
                disabled={busy}
                value={useNative ? "native" : chosen}
                onChange={(e) => {
                  if (e.target.value === "native") {
                    setNative(true);
                    return;
                  }
                  const next = e.target.value === ":main" ? model : e.target.value;
                  if (savePref(modelKey, next)) {
                    setNative(false);
                    setChoice(next);
                  }
                }}
              >
                {!grill && !acp && <option value="native">原生 BTW · 主模型流式</option>}
                {model && available.includes(model) && <option value=":main">使用主模型 · {model}</option>}
                {missing && <option value={chosen}>请选择模型</option>}
                {available.map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
              </select>
              {!useNative && (
                <select
                  className={`${field} flex-1`}
                  aria-label="讨论上下文"
                  value={scope}
                  disabled={busy}
                  onChange={(e) => {
                    const next = e.target.value as typeof scope;
                    if (savePref(contextKey, next)) setScope(next);
                  }}
                >
                  {Object.entries(contextOptions).map(([v, label]) => (
                    <option key={v} value={v}>
                      {label}
                    </option>
                  ))}
                </select>
              )}
              {active ? (
                <button className={button} onClick={onCancel}>
                  <Square size={13} /> 停止
                </button>
              ) : (
                <button
                  className={`${button} bg-[var(--accent-soft)] text-[var(--accent)]`}
                  disabled={!prompt || (!useNative && (missing || !chosen))}
                  onClick={ask}
                >
                  <Send size={14} />
                  {grill ? "追问" : "提问"}
                </button>
              )}
            </div>
            {catalog.error && !useNative && (
              <div role="alert" className="text-xs text-[var(--danger)]">
                {catalog.error.message}
              </div>
            )}
          </div>
        </>
      )}
    </section>
  );
}
