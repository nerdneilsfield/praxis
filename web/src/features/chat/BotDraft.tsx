import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { isActiveConnection } from "../../rpc/active";
import { useConnection } from "../../rpc/connection";
import { useAppStore } from "../../stores/app";
import { botName } from "../bots/botModel";
import type { Message } from "./Timeline";
import { parseUserAttachments } from "./chatMarkdown";

export function BotDraftSource({ sessionId }: { sessionId: string }) {
  const conn = useConnection();
  const source = useAppStore((s) => s.drafts[sessionId]?.source);
  if (!source) return null;
  return (
    <div className="flex items-center gap-3 border-b border-[var(--border-subtle)] px-3 py-2 text-xs">
      <span className="min-w-0 flex-1 truncate">草稿来源 · {source.title} · 消息 #{source.seq}</span>
      <button type="button" className="text-[var(--accent)]" onClick={() => {
        conn.showChat(source.sessionId);
        void conn.sync.jumpWithinSession(source.sessionId, source.seq);
      }}>返回原消息</button>
    </div>
  );
}

export function BotDraftDialog({ sessionId, message, selection, onClose }: {
  sessionId: string;
  message: Message;
  selection: string;
  onClose: () => void;
}) {
  const conn = useConnection();
  const generation = conn.generation;
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => { dialog.current?.showModal(); }, []);
  const [id, setId] = useState("");
  const [useSelection, setUseSelection] = useState(Boolean(selection));
  const directory = useQuery({
    queryKey: ["sessions", "with-archived"],
    queryFn: () => conn.client.call("sessions/list", { all: true, include_archived: true }),
    refetchOnMount: "always",
    retry: false,
  });
  const sessions = directory.data?.sessions ?? [];
  const source = sessions.find((s) => s.session_id === sessionId);
  const bots = sessions.filter((s) => s.bot_instructions != null && !s.archived_at &&
    s.session_id !== sessionId && (s.bot_scope === "global" ||
      (s.bot_scope === "workspace" && source?.workspace && s.workspace === source.workspace)));
  const target = bots.find((s) => s.session_id === id);
  const draft = useAppStore((s) => s.drafts[id]);
  const parsed = message.kind === "user" ? parseUserAttachments(message.text) : { body: message.text, attachments: [] };
  const snippet = useSelection ? selection : parsed.body;
  const count = message.kind === "user" ? message.images.length + parsed.attachments.length : message.media?.length ?? 0;
  const title = source?.name || source?.title || sessionId;
  const ready = directory.isSuccess && directory.fetchStatus === "idle" && source && target && snippet.trim();

  function append() {
    if (!ready || !isActiveConnection(conn, generation)) return;
    conn.store.getState().appendToDraft(id, snippet, { sessionId, seq: message.seq, title });
    onClose();
    window.location.hash = `#/bots/${encodeURIComponent(id)}`;
  }

  return (
    <dialog ref={dialog} onCancel={onClose} aria-label="交给 Bot"
      className="m-auto max-h-[85dvh] w-[min(92vw,32rem)] space-y-3 overflow-auto rounded-xl bg-[var(--bg-surface)] p-4 text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/30">
      <h2 className="font-semibold">交给 Bot</h2>
      <p className="break-all text-xs text-[var(--text-muted)]">来源 · {title} · 消息 #{message.seq}</p>
      <p className="break-all">目标主机 · {conn.label || conn.key}</p>
      {directory.isError || (directory.isSuccess && !source) ? (
        <p role="alert">无法读取当前会话。<button onClick={() => void directory.refetch()}>重新加载</button></p>
      ) : directory.fetchStatus !== "idle" ? <p>正在获取当前主机的 Bot…</p> : !bots.length ? (
        <p>没有可用的同工作区或全局 Bot。</p>
      ) : (
        <select aria-label="目标 Bot" value={id} onChange={(e) => setId(e.target.value)}
          className="w-full rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2">
          <option value="">选择目标 Bot</option>
          {bots.map((bot) => <option key={bot.session_id} value={bot.session_id}>
            {botName(bot)} · {bot.bot_scope === "global" ? "全局" : "同工作区"} · {bot.session_id}
          </option>)}
        </select>
      )}
      {target && <p className="break-all">目标工作区 · {target.workspace || "未指定"}</p>}
      {selection && <div className="flex gap-4">
        <label><input type="radio" checked={useSelection} onChange={() => setUseSelection(true)} /> 仅选区</label>
        <label><input type="radio" checked={!useSelection} onChange={() => setUseSelection(false)} /> 整条消息</label>
      </div>}
      <pre className="max-h-52 overflow-auto whitespace-pre-wrap break-words rounded bg-[var(--bg-canvas)] p-3 font-sans">{snippet.trim() ? snippet : "没有可追加的文字"}</pre>
      <p className="text-xs text-[var(--text-muted)]">{count ? `原消息有 ${count} 项附件或媒体，仅追加上方文字，不转移文件。` : "仅追加上方文字，不附加文件。"}</p>
      <p>{draft?.text || draft?.images.length || draft?.files?.length || draft?.comments?.length ? "已有草稿和附件会保留，内容追加到末尾。" : "将在目标 Bot 中创建草稿。"}不会自动发送。</p>
      <div className="flex justify-end gap-4">
        <button type="button" onClick={onClose}>返回</button>
        <button type="button" disabled={!ready} className="rounded bg-[var(--bg-hover)] px-3 py-2 text-[var(--accent)] disabled:opacity-40" onClick={append}>追加到草稿并打开</button>
      </div>
    </dialog>
  );
}
