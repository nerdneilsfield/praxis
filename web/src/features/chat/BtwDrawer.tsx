import React, { useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { GitFork, Loader2, RotateCcw, Send, Square, Trash2, X } from "lucide-react";
import { rpc } from "../../rpc/connection";
import type { BtwState } from "../../stores/app";
import { useAppStore } from "../../stores/app";
import { RichMarkdown } from "../../components/RichMarkdown";

export const BtwDrawer: React.FC<{
  sessionId: string;
  workspace: string;
  btw: BtwState;
  onAsk: (question: string) => void;
  onCancel: () => void;
  onClear: () => void;
}> = ({ sessionId, workspace, btw, onAsk, onCancel, onClear }) => {
  const queryClient = useQueryClient();
  const setBtwOpen = useAppStore((s) => s.setBtwOpen);
  const setBtwDraft = useAppStore((s) => s.setBtwDraft);
  const selectSession = useAppStore((s) => s.selectSession);
  const pushToast = useAppStore((s) => s.pushToast);
  const chatWide = useAppStore((s) => s.chatWide);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const listScrollRef = useRef<HTMLDivElement | null>(null);
  const pinnedToBottomRef = useRef(true);
  const prevTurnCountRef = useRef(btw.turns.length);

  useEffect(() => {
    if (!btw.open) return;
    const el = listScrollRef.current;
    if (!el) return;
    const addedTurn = btw.turns.length > prevTurnCountRef.current;
    prevTurnCountRef.current = btw.turns.length;
    if (addedTurn) {
      pinnedToBottomRef.current = true;
    }
    if (pinnedToBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [btw.open, btw.turns.length, btw.streamingAnswer, btw.running, btw.error]);

  if (!btw.open) return null;

  const isCoarse =
    typeof window !== "undefined" && window.matchMedia("(pointer: coarse)").matches;

  const forkToNewSession = async () => {
    const validTurns = btw.turns.filter((t) => t.question && t.answer);
    if (validTurns.length === 0) return;
    try {
      const forked = await rpc.call("session/fork", {
        session_id: sessionId,
        workspace,
        btw_turns: validTurns,
      });
      setBtwOpen(sessionId, false);
      selectSession(forked.session_id, {
        workspace: forked.workspace || workspace,
      });
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast("ok", "已将旁路对话派生为新会话");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const retryLast = () => {
    const last = btw.turns[btw.turns.length - 1];
    if (last?.question) onAsk(last.question);
  };

  return (
    <div
      className="flex max-h-[45dvh] flex-col border-t px-4 py-3 sm:px-6"
      style={{
        borderColor: "var(--accent-border)",
        background: "var(--bg-surface)",
      }}
    >
      <div className={`mx-auto flex min-h-0 w-full flex-1 flex-col ${chatWide ? "max-w-7xl" : "max-w-4xl"}`}>
        <div className="mb-2 flex shrink-0 items-center justify-between gap-2 text-xs">
          <div className="flex min-w-0 items-center gap-2">
            <span className="shrink-0 font-semibold" style={{ color: "var(--accent)" }}>
              BTW 旁路对话
            </span>
            <span className="hidden sm:inline" style={{ color: "var(--text-muted)" }}>
              继承当前上下文（不写入主历史、不阻塞主回合）
            </span>
          </div>
          <div className="flex items-center gap-1">
            {btw.turns.some((t) => t.answer) && (
              <button
                type="button"
                onClick={() => void forkToNewSession()}
                className="inline-flex items-center gap-1 rounded px-2 py-0.5 hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--accent)" }}
                title="将此旁路对话派生为独立会话"
              >
                <GitFork size={12} />
                <span>派生会话</span>
              </button>
            )}
            <button
              type="button"
              onClick={onClear}
              className="rounded p-1 hover:bg-[var(--bg-hover)]"
              title="清空旁路话题"
            >
              <Trash2 size={13} />
            </button>
            <button
              type="button"
              onClick={() => setBtwOpen(sessionId, false)}
              className="rounded p-1 hover:bg-[var(--bg-hover)]"
              title="收起 BTW"
            >
              <X size={14} />
            </button>
          </div>
        </div>

        <div
          ref={listScrollRef}
          onScroll={() => {
            const el = listScrollRef.current;
            if (!el) return;
            pinnedToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
          }}
          className="mb-2 min-h-0 flex-1 space-y-2 overflow-y-auto overscroll-contain"
        >
          {btw.turns.map((t, idx) => {
            const isLast = idx === btw.turns.length - 1;
            const body = isLast && btw.running ? btw.streamingAnswer : t.answer;
            return (
              <div
                key={idx}
                className="rounded-md border p-2.5 text-xs"
                style={{
                  borderColor: "var(--border-subtle)",
                  background: "var(--bg-canvas)",
                }}
              >
                <div className="mb-1 font-medium" style={{ color: "var(--user-bar)" }}>
                  Q: {t.question}
                </div>
                {body ? (
                  <RichMarkdown content={body} workspace={workspace} />
                ) : isLast && btw.running ? (
                  <div className="flex items-center gap-1.5" style={{ color: "var(--text-muted)" }}>
                    <Loader2 size={12} className="animate-spin" />
                    <span>思考中...</span>
                  </div>
                ) : null}
              </div>
            );
          })}
          {btw.error && (
            <div
              className="flex items-center justify-between rounded border px-2.5 py-1.5 text-xs"
              style={{
                borderColor: "var(--danger)",
                background: "var(--danger-soft)",
                color: "var(--danger)",
              }}
            >
              <span>{btw.error}</span>
              <button
                type="button"
                onClick={retryLast}
                className="inline-flex items-center gap-1 underline"
              >
                <RotateCcw size={12} />
                重试
              </button>
            </div>
          )}
        </div>

        <div className="flex shrink-0 items-end gap-2">
          <textarea
            ref={inputRef}
            rows={1}
            enterKeyHint={isCoarse ? "enter" : "send"}
            value={btw.draft}
            onChange={(e) => setBtwDraft(sessionId, e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !isCoarse && !e.nativeEvent.isComposing) {
                e.preventDefault();
                if (btw.draft.trim() && !btw.running) {
                  const q = btw.draft.trim();
                  setBtwDraft(sessionId, "");
                  onAsk(q);
                }
              }
            }}
            placeholder="顺便问一句（不打断主回合）..."
            className="flex-1 resize-none rounded-md border px-2.5 py-1.5 text-xs"
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-default)",
            }}
          />
          {btw.running ? (
            <button
              type="button"
              onClick={onCancel}
              className="inline-flex h-8 items-center gap-1 rounded-md border px-2.5 text-xs"
              style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
            >
              <Square size={11} />
              <span>停止</span>
            </button>
          ) : (
            <button
              type="button"
              disabled={!btw.draft.trim()}
              onClick={() => {
                const q = btw.draft.trim();
                if (!q) return;
                setBtwDraft(sessionId, "");
                onAsk(q);
              }}
              className="inline-flex h-8 items-center gap-1 rounded-md px-3 text-xs font-medium disabled:opacity-40"
              style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
            >
              <Send size={12} />
              <span>提问</span>
            </button>
          )}
        </div>
      </div>
    </div>
  );
};
