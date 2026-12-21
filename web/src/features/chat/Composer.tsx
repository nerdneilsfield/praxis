import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  CornerDownLeft,
  FastForward,
  ImagePlus,
  MessageSquarePlus,
  Pause,
  Play,
  Send,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { rpc, newClientMsgId } from "../../rpc/client";
import { prepareImageAttachment } from "../../rpc/auth";
import type { LiveSessionState } from "../../stores/app";
import { useAppStore } from "../../stores/app";
import { SLASH_COMMANDS, executeSlashOrBang } from "./slashCommands";

export interface ComposerProps {
  sessionId: string;
  workspace: string;
  isAcp: boolean;
  currentMode?: string;
  live: LiveSessionState;
  onStartBtw: (question: string) => void;
  onRefreshSession: () => void;
  onJumpToSeq?: (sessionId: string, seq: number) => void;
}

export const Composer: React.FC<ComposerProps> = ({
  sessionId,
  workspace,
  isAcp,
  currentMode,
  live,
  onStartBtw,
  onRefreshSession,
  onJumpToSeq,
}) => {
  const draft = useAppStore((s) => s.drafts[sessionId]) ?? { text: "", images: [] };
  const composerHistory = useAppStore((s) => s.composerHistory);
  const pushComposerHistory = useAppStore((s) => s.pushComposerHistory);
  const setDraftText = useAppStore((s) => s.setDraftText);
  const addDraftImage = useAppStore((s) => s.addDraftImage);
  const removeDraftImage = useAppStore((s) => s.removeDraftImage);
  const clearDraft = useAppStore((s) => s.clearDraft);
  const setPendingQueue = useAppStore((s) => s.setPendingQueue);
  const setBtwOpen = useAppStore((s) => s.setBtwOpen);
  const pushToast = useAppStore((s) => s.pushToast);

  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [slashIndex, setSlashIndex] = useState(0);
  const [atFiles, setAtFiles] = useState<string[]>([]);
  const [atIndex, setAtIndex] = useState(0);
  const [editingQueueSeq, setEditingQueueSeq] = useState<number | null>(null);
  const [historyIdx, setHistoryIdx] = useState<number | null>(null);

  // Reset per-session transient composer state when switching sessions.
  useEffect(() => {
    setEditingQueueSeq(null);
    setAtFiles([]);
    setAtIndex(0);
    setSlashIndex(0);
  }, [sessionId]);

  // Auto-resize textarea height (1..10 lines)
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(220, Math.max(40, el.scrollHeight))}px`;
  }, [draft.text]);

  // Slash command completion
  const slashMatches = useMemo(() => {
    const t = draft.text;
    if (!t.startsWith("/") || t.includes("\n")) return [];
    const token = t.split(/\s+/)[0].toLowerCase();
    return SLASH_COMMANDS.filter((c) => c.name.startsWith(token)).slice(0, 8);
  }, [draft.text]);

  // `@file` workspace completion
  const atToken = useMemo(() => {
    const match = /(?:^|\s)@([^\s]*)$/.exec(draft.text);
    return match ? match[1] : null;
  }, [draft.text]);

  useEffect(() => {
    if (atToken === null || !workspace) {
      setAtFiles([]);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      void rpc
        .call("workspace/complete", { workspace, prefix: atToken, recursive: true })
        .then((res) => {
          if (!cancelled) {
            setAtFiles(res.entries.slice(0, 10));
            setAtIndex(0);
          }
        })
        .catch(() => {
          if (!cancelled) setAtFiles([]);
        });
    }, 120);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [atToken, workspace]);

  const handleFiles = async (files: FileList | File[]) => {
    for (const f of Array.from(files)) {
      if (!f.type.startsWith("image/")) continue;
      try {
        const prepared = await prepareImageAttachment(f);
        const previewUrl = URL.createObjectURL(f);
        addDraftImage(sessionId, { ...prepared, previewUrl });
      } catch (err) {
        pushToast("error", `处理图片失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    }
  };

  const sendAction = async (mode: "auto" | "queue" | "steer" | "redirect") => {
    const text = draft.text.trim();
    const images = draft.images.map(({ mime, data, name }) => ({ mime, data, name }));
    if (!text && images.length === 0) return;

    setSubmitting(true);
    try {
      // Editing an existing queued item in place
      if (editingQueueSeq !== null) {
        await rpc.call("inbox/queue", {
          session_id: sessionId,
          workspace,
          text,
          replaces: editingQueueSeq,
          replace_images: images.length > 0 ? true : undefined,
          images: images.length > 0 ? images : undefined,
          client_msg_id: newClientMsgId(),
        });
        setEditingQueueSeq(null);
        clearDraft(sessionId);
        const p = await rpc.call("session/pending", { session_id: sessionId });
        setPendingQueue(sessionId, p.pending, p.paused);
        pushToast("ok", "已更新待交付消息");
        return;
      }

      // Slash commands or !sh / !py
      if (mode === "auto" && (text.startsWith("/") || text.startsWith("!sh ") || text.startsWith("!py "))) {
        const handled = await executeSlashOrBang(text, {
          sessionId,
          workspace,
          busy: live.busy,
          turnId: live.turnId,
          currentMode,
          onStartBtw,
          onRefreshSession,
          onJumpToSeq,
        });
        if (handled) {
          pushComposerHistory(text);
          setHistoryIdx(null);
          clearDraft(sessionId);
          return;
        }
      }

      const effectiveMode = mode === "auto" ? (live.busy ? "queue" : "start") : mode;
      const client_msg_id = newClientMsgId();

      if (effectiveMode === "start") {
        await rpc.call("turn/start", {
          workspace,
          session_id: sessionId,
          turn: { message: text },
          images: images.length > 0 ? images : undefined,
          client_msg_id,
        });
      } else if (effectiveMode === "queue") {
        await rpc.call("inbox/queue", {
          session_id: sessionId,
          workspace,
          text,
          images: images.length > 0 ? images : undefined,
          client_msg_id,
        });
      } else if (effectiveMode === "steer") {
        await rpc.call("inbox/steer", {
          session_id: sessionId,
          text,
          turn_id: live.turnId,
          images: images.length > 0 ? images : undefined,
          client_msg_id,
        });
      } else if (effectiveMode === "redirect") {
        await rpc.call("inbox/redirect", {
          session_id: sessionId,
          text,
          turn_id: live.turnId,
          images: images.length > 0 ? images : undefined,
          client_msg_id,
        });
      }
      if (text) pushComposerHistory(text);
      setHistoryIdx(null);
      clearDraft(sessionId);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (slashMatches.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSlashIndex((i) => (i + 1) % slashMatches.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setSlashIndex((i) => (i - 1 + slashMatches.length) % slashMatches.length);
        return;
      }
      if (e.key === "Tab") {
        e.preventDefault();
        const picked = slashMatches[slashIndex] ?? slashMatches[0];
        if (picked) {
          setDraftText(sessionId, picked.needsArg ? `${picked.name} ` : picked.name);
        }
        return;
      }
    }

    if (atFiles.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setAtIndex((i) => (i + 1) % atFiles.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setAtIndex((i) => (i - 1 + atFiles.length) % atFiles.length);
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        e.preventDefault();
        const picked = atFiles[atIndex] ?? atFiles[0];
        if (picked) {
          const next = draft.text.replace(/@([^\s]*)$/, `@${picked} `);
          setDraftText(sessionId, next);
          setAtFiles([]);
        }
        return;
      }
    }

    // Input history recall (ArrowUp / ArrowDown when empty or browsing history)
    if (
      e.key === "ArrowUp" &&
      !e.shiftKey &&
      composerHistory.length > 0 &&
      (draft.text === "" || historyIdx !== null)
    ) {
      const el = textareaRef.current;
      if (!el || el.selectionStart === 0) {
        e.preventDefault();
        const nextIdx =
          historyIdx === null ? composerHistory.length - 1 : Math.max(0, historyIdx - 1);
        setHistoryIdx(nextIdx);
        setDraftText(sessionId, composerHistory[nextIdx]);
        return;
      }
    }
    if (e.key === "ArrowDown" && !e.shiftKey && historyIdx !== null) {
      e.preventDefault();
      if (historyIdx >= composerHistory.length - 1) {
        setHistoryIdx(null);
        setDraftText(sessionId, "");
      } else {
        const nextIdx = historyIdx + 1;
        setHistoryIdx(nextIdx);
        setDraftText(sessionId, composerHistory[nextIdx]);
      }
      return;
    }

    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      void sendAction("auto");
    }
  };

  const togglePauseQueue = async () => {
    try {
      const res = await rpc.call(live.paused ? "inbox/resume" : "inbox/pause", {
        session_id: sessionId,
        workspace,
      });
      setPendingQueue(sessionId, res.pending, res.paused);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const moveQueueItem = async (seq: number, before: number | null) => {
    try {
      const res = await rpc.call("inbox/move", { session_id: sessionId, seq, before });
      setPendingQueue(sessionId, res.pending, res.paused);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const dismissQueueItem = async (seq: number) => {
    try {
      await rpc.call("inbox/dismiss", { session_id: sessionId, seq });
      const res = await rpc.call("session/pending", { session_id: sessionId });
      setPendingQueue(sessionId, res.pending, res.paused);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const cancelTurn = async () => {
    try {
      await rpc.call("turn/cancel", { session_id: sessionId, turn_id: live.turnId });
      pushToast("info", "已请求取消回合");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div
      className="px-3 pb-3 pt-1.5 sm:px-6"
      style={{
        background: "var(--bg-canvas)",
      }}
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault();
        if (e.dataTransfer.files?.length) void handleFiles(e.dataTransfer.files);
      }}
    >
      <div className="relative mx-auto max-w-4xl">
        {/* Pending Inbox Queue Bar */}
        {(live.pending.length > 0 || live.paused) && (
          <div
            className="mb-2 rounded-md border p-2 text-xs"
            style={{
              borderColor: "var(--border-default)",
              background: "var(--bg-surface)",
            }}
          >
            <div className="mb-1.5 flex items-center justify-between">
              <span className="font-medium" style={{ color: "var(--text-secondary)" }}>
                收件箱待交付 ({live.pending.length}){live.paused ? " · 已暂停" : ""}
              </span>
              <button
                type="button"
                onClick={() => void togglePauseQueue()}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--accent)" }}
              >
                {live.paused ? <Play size={12} /> : <Pause size={12} />}
                <span>{live.paused ? "恢复队列" : "暂停队列"}</span>
              </button>
            </div>
            <div className="space-y-1">
              {live.pending.map((item, idx) => (
                <div
                  key={item.seq}
                  className="flex items-center gap-2 rounded px-2 py-1"
                  style={{ background: "var(--bg-elevated)" }}
                >
                  <span className="mono tabular shrink-0" style={{ color: "var(--text-muted)" }}>
                    #{item.seq}
                  </span>
                  <span
                    className="shrink-0 rounded px-1 text-[10px]"
                    style={{
                      background: "var(--bg-surface)",
                      color: item.kind === "steer" ? "var(--warn)" : "var(--text-secondary)",
                    }}
                  >
                    {item.kind}
                  </span>
                  <button
                    type="button"
                    onClick={() => {
                      setEditingQueueSeq(item.seq);
                      setDraftText(sessionId, item.text);
                    }}
                    className="min-w-0 flex-1 truncate text-left hover:underline"
                    title="点击载入输入框编辑"
                  >
                    {item.text}
                  </button>
                  <div className="flex shrink-0 items-center gap-0.5">
                    {idx > 0 && (
                      <button
                        type="button"
                        onClick={() => void moveQueueItem(item.seq, live.pending[idx - 1].seq)}
                        className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                        title="上移"
                      >
                        <ArrowUp size={12} />
                      </button>
                    )}
                    {idx < live.pending.length - 1 && (
                      <button
                        type="button"
                        onClick={() =>
                          void moveQueueItem(
                            item.seq,
                            idx + 2 < live.pending.length ? live.pending[idx + 2].seq : null,
                          )
                        }
                        className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                        title="下移"
                      >
                        <ArrowDown size={12} />
                      </button>
                    )}
                    {!item.from && (
                      <button
                        type="button"
                        onClick={() => void dismissQueueItem(item.seq)}
                        className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                        style={{ color: "var(--danger)" }}
                        title="移除"
                      >
                        <Trash2 size={12} />
                      </button>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {/* Slash completion popover */}
        {slashMatches.length > 0 && (
          <div
            className="absolute bottom-full left-0 z-30 mb-1.5 w-full max-w-lg overflow-hidden rounded-md border"
            style={{
              background: "var(--bg-surface)",
              borderColor: "var(--border-default)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
            {slashMatches.map((c, idx) => (
              <button
                key={c.name}
                type="button"
                onMouseDown={(e) => {
                  e.preventDefault();
                  setDraftText(sessionId, c.needsArg ? `${c.name} ` : c.name);
                  textareaRef.current?.focus();
                }}
                className="flex w-full items-center justify-between gap-3 px-3 py-1.5 text-left text-xs"
                style={{
                  background: idx === slashIndex ? "var(--bg-active)" : "transparent",
                }}
              >
                <span className="mono font-medium" style={{ color: "var(--accent)" }}>
                  {c.usage}
                </span>
                <span className="truncate" style={{ color: "var(--text-secondary)" }}>
                  {c.desc}
                </span>
              </button>
            ))}
          </div>
        )}

        {/* @file completion popover */}
        {atFiles.length > 0 && slashMatches.length === 0 && (
          <div
            className="absolute bottom-full left-0 z-30 mb-1.5 w-full max-w-lg overflow-hidden rounded-md border"
            style={{
              background: "var(--bg-surface)",
              borderColor: "var(--border-default)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
            {atFiles.map((entry, idx) => (
              <button
                key={entry}
                type="button"
                onMouseDown={(e) => {
                  e.preventDefault();
                  const next = draft.text.replace(/@([^\s]*)$/, `@${entry} `);
                  setDraftText(sessionId, next);
                  setAtFiles([]);
                  textareaRef.current?.focus();
                }}
                className="mono flex w-full items-center px-3 py-1.5 text-left text-xs"
                style={{
                  background: idx === atIndex ? "var(--bg-active)" : "transparent",
                }}
              >
                @{entry}
              </button>
            ))}
          </div>
        )}

        {/* Sculpted Floating Composer Dock (kimi-code & opencode-v2 inspired) */}
        <div
          className="praxis-composer-dock rounded-2xl border p-2.5"
          style={{
            borderColor: editingQueueSeq !== null ? "var(--warn)" : "var(--border-default)",
          }}
        >
          {editingQueueSeq !== null && (
            <div
              className="mb-1.5 flex items-center justify-between rounded px-2 py-1 text-xs"
              style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
            >
              <span>正在编辑待交付消息 #{editingQueueSeq}</span>
              <button
                type="button"
                onClick={() => {
                  setEditingQueueSeq(null);
                  clearDraft(sessionId);
                }}
                className="hover:underline"
              >
                取消编辑
              </button>
            </div>
          )}

          {draft.images.length > 0 && (
            <div className="mb-2 flex flex-wrap gap-2">
              {draft.images.map((img, i) => (
                <div
                  key={`${img.previewUrl}-${i}`}
                  className="relative overflow-hidden rounded border"
                  style={{ borderColor: "var(--border-default)" }}
                >
                  <img src={img.previewUrl} alt={img.name || "attachment"} className="h-14 w-auto object-cover" />
                  <button
                    type="button"
                    onClick={() => removeDraftImage(sessionId, i)}
                    className="absolute right-0.5 top-0.5 rounded-full bg-black/70 p-0.5 text-white"
                    aria-label="移除图片"
                  >
                    <X size={11} />
                  </button>
                </div>
              ))}
            </div>
          )}

          <textarea
            ref={textareaRef}
            rows={1}
            value={draft.text}
            onChange={(e) => {
              setDraftText(sessionId, e.target.value);
              setSlashIndex(0);
            }}
            onKeyDown={handleKeyDown}
            onPaste={(e) => {
              const items = e.clipboardData?.items;
              if (!items) return;
              const imgs: File[] = [];
              for (const it of Array.from(items)) {
                if (it.type.startsWith("image/")) {
                  const f = it.getAsFile();
                  if (f) imgs.push(f);
                }
              }
              if (imgs.length > 0) {
                e.preventDefault();
                void handleFiles(imgs);
              }
            }}
            placeholder={
              live.busy
                ? "回合运行中 — Enter 排队，或使用下方「插话」「改向」/ /命令..."
                : "输入消息、/命令、@文件，或 !sh / !py 直接执行..."
            }
            className="w-full resize-none bg-transparent px-1.5 py-1 text-sm leading-relaxed focus:outline-none"
          />

          <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 border-t pt-1.5" style={{ borderColor: "var(--border-subtle)" }}>
            <div className="flex items-center gap-1">
              <input
                ref={fileInputRef}
                type="file"
                accept="image/png,image/jpeg,image/gif,image/webp"
                multiple
                className="hidden"
                onChange={(e) => {
                  if (e.target.files) void handleFiles(e.target.files);
                  e.target.value = "";
                }}
              />
              <button
                type="button"
                onClick={() => fileInputRef.current?.click()}
                className="inline-flex h-7 items-center gap-1 rounded px-2 text-xs hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-secondary)" }}
                title="添加图片（也支持粘贴或拖拽）"
              >
                <ImagePlus size={14} />
                <span className="hidden sm:inline">图片</span>
              </button>
              {!isAcp && (
                <button
                  type="button"
                  onClick={() => setBtwOpen(sessionId, !live.btw.open)}
                  className="inline-flex h-7 items-center gap-1 rounded-full px-2.5 text-xs hover:bg-[var(--bg-hover)]"
                  style={{
                    color: live.btw.open ? "var(--accent)" : "var(--text-secondary)",
                    background: live.btw.open ? "var(--accent-soft)" : "transparent",
                  }}
                  title="打开旁路快问 (BTW)"
                >
                  <MessageSquarePlus size={14} />
                  <span>BTW</span>
                </button>
              )}
              {currentMode && (
                <button
                  type="button"
                  onClick={() =>
                    void rpc
                      .call("control/apply", {
                        session_id: sessionId,
                        workspace,
                        control: { set_mode: currentMode === "plan" ? "build" : "plan" },
                      })
                      .then(() => {
                        onRefreshSession();
                        pushToast("ok", `已切换至 ${currentMode === "plan" ? "Build" : "Plan"} 模式`);
                      })
                      .catch((err) =>
                        pushToast("error", err instanceof Error ? err.message : String(err)),
                      )
                  }
                  className="inline-flex h-6 items-center gap-1 rounded-full border px-2 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: currentMode === "plan" ? "var(--signal)" : "var(--border-subtle)",
                    background: currentMode === "plan" ? "var(--signal-soft)" : "var(--bg-elevated)",
                    color: currentMode === "plan" ? "var(--signal)" : "var(--text-secondary)",
                  }}
                  title="点击切换 Build / Plan 工作模式 (/plan)"
                >
                  <span>{currentMode === "plan" ? "Plan" : "Build"}</span>
                </button>
              )}
              <span className="hidden text-[11px] lg:inline" style={{ color: "var(--text-muted)" }}>
                Shift+Enter 换行 · ↑ 历史
              </span>
            </div>

            <div className="flex items-center gap-1.5">
              {live.busy && (
                <>
                  <button
                    type="button"
                    onClick={() => void cancelTurn()}
                    className="inline-flex h-7 items-center gap-1 rounded-md border px-2.5 text-xs font-medium hover:bg-[var(--danger-soft)]"
                    style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
                  >
                    <Square size={11} />
                    <span>取消</span>
                  </button>
                  <button
                    type="button"
                    disabled={submitting || isAcp || (!draft.text.trim() && draft.images.length === 0)}
                    onClick={() => void sendAction("steer")}
                    title={isAcp ? "ACP 会话不支持 steer，请使用排队或改向" : "不中断回合补充指示"}
                    className="inline-flex h-7 items-center gap-1 rounded-md border px-2.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40"
                    style={{ borderColor: "var(--border-default)", color: "var(--warn)" }}
                  >
                    <CornerDownLeft size={12} />
                    <span>插话</span>
                  </button>
                  <button
                    type="button"
                    disabled={submitting || (!draft.text.trim() && draft.images.length === 0)}
                    onClick={() => void sendAction("redirect")}
                    title="中止当前方向并立刻执行新要求"
                    className="inline-flex h-7 items-center gap-1 rounded-md border px-2.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40"
                    style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                  >
                    <FastForward size={12} />
                    <span>改向</span>
                  </button>
                </>
              )}
              <button
                type="button"
                disabled={submitting || (!draft.text.trim() && draft.images.length === 0)}
                onClick={() => void sendAction("auto")}
                className="inline-flex h-7 items-center gap-1.5 rounded-md px-3 text-xs font-medium disabled:opacity-40"
                style={{
                  background: "var(--accent)",
                  color: "var(--text-inverse)",
                }}
              >
                <Send size={12} />
                <span>
                  {editingQueueSeq !== null
                    ? "保存修改"
                    : live.busy
                      ? "排队"
                      : "发送"}
                </span>
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};
