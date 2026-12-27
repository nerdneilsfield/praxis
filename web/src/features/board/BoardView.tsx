import React, { useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowLeft,
  Columns2,
  CornerDownLeft,
  ExternalLink,
  Pin,
  Search,
  Send,
  Square,
  Tag,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import { newClientMsgId } from "../../rpc/client";
import type { SessionSummary } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";

const SessionPreviewPane: React.FC<{
  session: SessionSummary;
  onOpen: () => void;
}> = ({ session, onOpen }) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);
  const [quickText, setQuickText] = useState("");
  const [sending, setSending] = useState(false);
  const sendingRef = useRef(false);

  const { data: page } = useQuery({
    queryKey: ["board-preview", session.session_id, session.last_seq],
    queryFn: () =>
      rpc.call("session/historyPage", {
        session_id: session.session_id,
        limit: 20,
      }),
  });

  const sendQuick = async (mode: "queue" | "steer") => {
    if (sendingRef.current) return;
    const submittedRaw = quickText;
    const text = submittedRaw.trim();
    if (!text) return;
    sendingRef.current = true;
    setSending(true);
    try {
      if (mode === "steer" && session.state !== "idle") {
        await rpc.call("inbox/steer", {
          session_id: session.session_id,
          text,
          turn_id: session.turn_id,
          client_msg_id: newClientMsgId(),
        });
      } else if (session.state !== "idle") {
        await rpc.call("inbox/queue", {
          session_id: session.session_id,
          workspace: session.workspace,
          text,
          client_msg_id: newClientMsgId(),
        });
      } else {
        await rpc.call("turn/start", {
          workspace: session.workspace,
          session_id: session.session_id,
          turn: { message: text },
          client_msg_id: newClientMsgId(),
        });
      }
      setQuickText((cur) => (cur === submittedRaw ? "" : cur));
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast("ok", "已投递指令");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  };

  const cancel = async () => {
    try {
      await rpc.call("turn/cancel", { session_id: session.session_id, turn_id: session.turn_id });
      pushToast("info", "已请求取消");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const recentEvents = (page?.events ?? []).slice(-6);

  return (
    <div
      className="flex min-h-[280px] flex-col rounded-md border lg:min-h-0"
      style={{ borderColor: "var(--border-default)", background: "var(--bg-surface)" }}
    >
      <div
        className="flex items-center justify-between gap-2 border-b px-3 py-2 text-xs"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div className="min-w-0">
          <div className="flex items-center gap-1.5 font-semibold">
            <span className="truncate">{session.name || session.title || session.session_id.slice(0, 8)}</span>
            {session.backend === "acp" && (
              <span
                className="mono rounded px-1 text-[10px]"
                style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
              >
                acp:{session.backend_profile}
              </span>
            )}
          </div>
          <div className="mono truncate text-[11px]" style={{ color: "var(--text-muted)" }}>
            {session.state} · #{session.last_seq}
            {session.own_cost_usd ? ` · $${session.own_cost_usd.toFixed(3)}` : ""}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {session.state !== "idle" && (
            <button
              type="button"
              onClick={() => void cancel()}
              className="rounded border p-1 hover:bg-[var(--danger-soft)]"
              style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
              title="取消回合"
            >
              <Square size={12} />
            </button>
          )}
          <button
            type="button"
            onClick={onOpen}
            className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
          >
            <ExternalLink size={12} />
            <span>打开</span>
          </button>
        </div>
      </div>

      <div className="flex-1 space-y-1.5 overflow-y-auto p-2.5 text-xs">
        {recentEvents.length === 0 ? (
          <div style={{ color: "var(--text-muted)" }}>暂无事件</div>
        ) : (
          recentEvents.map((ev) => {
            const p = (ev.payload ?? {}) as Record<string, unknown>;
            const snippet = String(p.content ?? p.text ?? p.command ?? p.summary ?? p.error ?? ev.kind).slice(0, 220);
            return (
              <div
                key={ev.seq}
                className="rounded border px-2 py-1"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
              >
                <div className="mb-0.5 flex justify-between text-[10px]" style={{ color: "var(--text-muted)" }}>
                  <span className="mono">{ev.kind}</span>
                  <span className="tabular">#{ev.seq}</span>
                </div>
                <div className="line-clamp-3 whitespace-pre-wrap break-words">{snippet}</div>
              </div>
            );
          })
        )}
      </div>

      <div
        className="flex items-center gap-1.5 border-t p-2"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <input
          value={quickText}
          onChange={(e) => setQuickText(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
            if (e.key === "Enter") void sendQuick("queue");
          }}
          placeholder="快速发送 / 排队..."
          className="flex-1 rounded border px-2 py-1 text-xs"
          style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
        />
        {session.state !== "idle" && session.backend !== "acp" && (
          <button
            type="button"
            disabled={sending || !quickText.trim()}
            onClick={() => void sendQuick("steer")}
            className="rounded border px-2 py-1 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-40"
            style={{ borderColor: "var(--border-default)", color: "var(--warn)" }}
            title="插话 steer"
          >
            <CornerDownLeft size={12} />
          </button>
        )}
        <button
          type="button"
          disabled={sending || !quickText.trim()}
          onClick={() => void sendQuick("queue")}
          className="rounded px-2.5 py-1 text-xs font-medium disabled:opacity-40"
          style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
        >
          <Send size={12} />
        </button>
      </div>
    </div>
  );
};

export const BoardView: React.FC = () => {
  const setViewMode = useAppStore((s) => s.setViewMode);
  const selectSession = useAppStore((s) => s.selectSession);
  const openRightTab = useAppStore((s) => s.openRightTab);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const decisions = useAppStore((s) => s.decisions);
  const pinnedSessions = useAppStore((s) => s.pinnedSessions);
  const togglePinnedSession = useAppStore((s) => s.togglePinnedSession);
  const sessionTags = useAppStore((s) => s.sessionTags);
  const setSessionTagsFor = useAppStore((s) => s.setSessionTagsFor);

  const [query, setQuery] = useState("");
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [tagFilter, setTagFilter] = useState<string | null>(null);
  const [editingTagsId, setEditingTagsId] = useState<string | null>(null);
  const [editingTagsText, setEditingTagsText] = useState("");

  const { data } = useQuery({
    queryKey: ["sessions"],
    queryFn: () => rpc.call("sessions/list", { all: true }),
  });

  const allTags = useMemo(() => {
    const set = new Set<string>();
    for (const tags of Object.values(sessionTags)) {
      for (const t of tags) set.add(t);
    }
    return Array.from(set).sort();
  }, [sessionTags]);

  const sessions = useMemo(() => {
    const q = query.trim().toLowerCase();
    const list = (data?.sessions ?? []).filter((s) => {
      if (selectedWorkspace && s.project !== selectedWorkspace && s.workspace !== selectedWorkspace) {
        return false;
      }
      if (tagFilter && !(sessionTags[s.session_id] ?? []).includes(tagFilter)) {
        return false;
      }
      if (!q) return true;
      return (
        (s.name || "").toLowerCase().includes(q) ||
        s.title.toLowerCase().includes(q) ||
        s.session_id.toLowerCase().includes(q) ||
        s.workspace.toLowerCase().includes(q) ||
        (sessionTags[s.session_id] ?? []).some((t) => t.toLowerCase().includes(q))
      );
    });
    return list.slice().sort((a, b) => {
      const ap = pinnedSessions.includes(a.session_id) ? 0 : 1;
      const bp = pinnedSessions.includes(b.session_id) ? 0 : 1;
      return ap - bp;
    });
  }, [data, selectedWorkspace, query, tagFilter, sessionTags, pinnedSessions]);

  const totalCost = useMemo(
    () => sessions.reduce((acc, s) => acc + (s.own_cost_usd ?? 0), 0),
    [sessions],
  );

  const compared = useMemo(() => {
    if (selectedIds.length > 0) {
      return selectedIds
        .map((id) => sessions.find((s) => s.session_id === id))
        .filter((s): s is SessionSummary => Boolean(s));
    }
    return sessions.slice(0, 2);
  }, [selectedIds, sessions]);

  const toggleSelect = (id: string) => {
    setSelectedIds((prev) => {
      if (prev.includes(id)) return prev.filter((x) => x !== id);
      if (prev.length >= 4) return [...prev.slice(1), id];
      return [...prev, id];
    });
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div
        className="stage-toolbar flex flex-wrap items-center justify-between gap-2 border-b px-4 py-2 text-xs"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
      >
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => setViewMode("chat")}
            className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
          >
            <ArrowLeft size={13} />
            <span>返回对话</span>
          </button>
          <span className="font-semibold">多会话看板</span>
          <span className="tabular" style={{ color: "var(--text-secondary)" }}>
            共 {sessions.length} 个 · 分格 {compared.length}/4 · 合计 ${totalCost.toFixed(3)}
          </span>
        </div>
        <div className="relative w-full sm:w-64">
          <Search
            size={13}
            className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
            style={{ color: "var(--text-muted)" }}
          />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="过滤名称 / ID / 路径..."
            className="w-full rounded border py-1 pl-8 pr-2 text-xs"
            style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
          />
        </div>
      </div>

      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3 lg:grid lg:grid-cols-[320px_minmax(0,1fr)] lg:overflow-hidden">
        {/* Session selection list */}
        <div
          className="max-h-[38dvh] shrink-0 overflow-y-auto rounded-md border p-2 lg:max-h-none"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
        >
          <div className="mb-1.5 flex items-center justify-between px-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
            <span>勾选最多 4 个会话同屏对比</span>
            {selectedIds.length > 0 && (
              <button type="button" onClick={() => setSelectedIds([])} className="hover:underline">
                清空勾选
              </button>
            )}
          </div>
          {allTags.length > 0 && (
            <div className="mb-2 flex flex-wrap gap-1 px-1">
              <button
                type="button"
                onClick={() => setTagFilter(null)}
                className="rounded border px-1.5 py-0.5 text-[10px]"
                style={{
                  borderColor: !tagFilter ? "var(--signal)" : "var(--border-subtle)",
                  color: !tagFilter ? "var(--signal)" : "var(--text-muted)",
                }}
              >
                全部
              </button>
              {allTags.map((t) => (
                <button
                  key={t}
                  type="button"
                  onClick={() => setTagFilter((cur) => (cur === t ? null : t))}
                  className="rounded border px-1.5 py-0.5 text-[10px]"
                  style={{
                    borderColor: tagFilter === t ? "var(--signal)" : "var(--border-subtle)",
                    background: tagFilter === t ? "var(--signal-soft)" : "transparent",
                    color: tagFilter === t ? "var(--signal)" : "var(--text-secondary)",
                  }}
                >
                  #{t}
                </button>
              ))}
            </div>
          )}
          <div className="space-y-1">
            {sessions.map((s) => {
              const checked = selectedIds.includes(s.session_id);
              const pinned = pinnedSessions.includes(s.session_id);
              const tags = sessionTags[s.session_id] ?? [];
              const waiting =
                s.waiting || Object.values(decisions).some((d) => d.session_id === s.session_id);
              return (
                <div
                  key={s.session_id}
                  style={{
                    paddingLeft: `${8 + Math.min(3, s.depth) * 12}px`,
                    background: checked ? "var(--bg-active)" : "transparent",
                  }}
                  className="group rounded px-2 py-1.5 text-xs hover:bg-[var(--bg-hover)]"
                >
                  <div className="flex items-center gap-1.5">
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={() => toggleSelect(s.session_id)}
                    />
                    <button
                      type="button"
                      onClick={() => toggleSelect(s.session_id)}
                      className="min-w-0 flex-1 text-left"
                    >
                      <div className="flex items-center gap-1">
                        {pinned && <Pin size={10} style={{ color: "var(--signal)" }} className="shrink-0" />}
                        <span className="truncate font-medium">
                          {s.name || s.title || s.session_id.slice(0, 8)}
                        </span>
                        {waiting && (
                          <span
                            className="inline-flex items-center gap-0.5 rounded px-1 text-[10px]"
                            style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
                          >
                            <AlertTriangle size={9} />
                            审批
                          </span>
                        )}
                      </div>
                      <div className="tabular flex flex-wrap items-center gap-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
                        <span>
                          {s.state} · Q{s.pending}
                          {s.own_cost_usd ? ` · $${s.own_cost_usd.toFixed(3)}` : ""}
                        </span>
                        {tags.map((t) => (
                          <span
                            key={t}
                            className="rounded px-1 text-[10px]"
                            style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                          >
                            #{t}
                          </span>
                        ))}
                      </div>
                    </button>
                    <button
                      type="button"
                      onClick={() => togglePinnedSession(s.session_id)}
                      className="rounded p-1 opacity-0 hover:bg-[var(--bg-elevated)] group-hover:opacity-100 [@media(hover:none)]:opacity-100"
                      style={{ color: pinned ? "var(--signal)" : "var(--text-muted)" }}
                      title={pinned ? "取消置顶" : "置顶会话"}
                    >
                      <Pin size={11} />
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        if (editingTagsId === s.session_id) {
                          setEditingTagsId(null);
                        } else {
                          setEditingTagsId(s.session_id);
                          setEditingTagsText(tags.join(", "));
                        }
                      }}
                      className="rounded p-1 opacity-0 hover:bg-[var(--bg-elevated)] group-hover:opacity-100 [@media(hover:none)]:opacity-100"
                      title="编辑标签"
                    >
                      <Tag size={11} />
                    </button>
                    {waiting && (
                      <button
                        type="button"
                        onClick={() => {
                          selectSession(s.session_id);
                          openRightTab("decisions");
                        }}
                        className="rounded p-1 hover:bg-[var(--warn-soft)]"
                        style={{ color: "var(--warn)" }}
                        title="处理此会话审批"
                      >
                        <AlertTriangle size={12} />
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() => selectSession(s.session_id)}
                      className="rounded p-1 hover:bg-[var(--bg-elevated)]"
                      title="进入此会话"
                    >
                      <ExternalLink size={12} />
                    </button>
                  </div>
                  {editingTagsId === s.session_id && (
                    <div className="mt-1.5 pl-5">
                      <input
                        autoFocus
                        value={editingTagsText}
                        onChange={(e) => setEditingTagsText(e.target.value)}
                        onBlur={() => {
                          setSessionTagsFor(s.session_id, editingTagsText.split(","));
                          setEditingTagsId(null);
                        }}
                        onKeyDown={(e) => {
                          if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
                          if (e.key === "Enter") {
                            setSessionTagsFor(s.session_id, editingTagsText.split(","));
                            setEditingTagsId(null);
                          } else if (e.key === "Escape") {
                            setEditingTagsId(null);
                          }
                        }}
                        placeholder="逗号分隔标签"
                        className="w-full rounded border px-1.5 py-1 text-[11px] outline-none"
                        style={{
                          borderColor: "var(--accent)",
                          background: "var(--bg-canvas)",
                          color: "var(--text-primary)",
                        }}
                      />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>

        {/* Up to 4-pane grid */}
        {compared.length === 0 ? (
          <div
            className="flex flex-col items-center justify-center rounded-md border text-xs"
            style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
          >
            <Columns2 size={24} className="mb-2 opacity-60" />
            <span>在左侧勾选会话以同屏监控和交互</span>
          </div>
        ) : (
          <div
            className={`grid min-h-0 gap-3 ${
              compared.length === 1
                ? "grid-cols-1"
                : compared.length === 2
                  ? "grid-cols-1 md:grid-cols-2"
                  : "grid-cols-1 md:grid-cols-2 md:grid-rows-2"
            }`}
          >
            {compared.map((s) => (
              <SessionPreviewPane
                key={s.session_id}
                session={s}
                onOpen={() => selectSession(s.session_id)}
              />
            ))}
          </div>
        )}
      </div>
    </div>
  );
};
export default BoardView;
