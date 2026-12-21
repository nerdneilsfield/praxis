import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowDown,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  FileDiff,
  Loader2,
  Sparkles,
  Terminal,
  X,
} from "lucide-react";
import { rpc, newClientMsgId } from "../../rpc/client";
import { blobImageUrl } from "../../rpc/auth";
import type { SessionEvent, UiPanelInfo } from "../../rpc/types.generated";
import { useAppStore, type DetailLevel, type LiveSessionState } from "../../stores/app";
import { RichMarkdown } from "../../components/RichMarkdown";
import { DiffViewer } from "../../components/DiffViewer";

interface ExecPair {
  kind: "exec";
  seq: number;
  callId: string;
  tool: string;
  command: string;
  running: boolean;
  ok: boolean;
  exitCode?: number | null;
  durationMs?: number;
  output?: string;
  error?: string;
  outputId?: string | null;
  truncated?: boolean;
}

type TimelineItem =
  | { kind: "user"; seq: number; text: string; images: Array<{ sha256: string; name?: string }>; origin?: string; at?: string }
  | { kind: "assistant"; seq: number; text: string; reasoning?: string; at?: string }
  | ExecPair
  | { kind: "exec_group"; seq: number; items: ExecPair[] }
  | { kind: "workspace_changed"; seq: number; files: Array<{ path: string; added?: number; removed?: number }>; diff?: string }
  | { kind: "ui_table"; seq: number; title: string; markdown: string }
  | { kind: "ui_panel"; seq: number; panel: UiPanelInfo }
  | { kind: "result_published"; seq: number; title: string; body: string; artifacts: string[] }
  | { kind: "notice"; seq: number; tone: "info" | "warn" | "error" | "ok"; label: string; text: string };

function extractAssistantFromModelOutput(payload: unknown): {
  text: string;
  reasoning: string;
} {
  const textParts: string[] = [];
  const reasoningParts: string[] = [];
  const items = Array.isArray(payload)
    ? payload
    : payload && typeof payload === "object" && Array.isArray((payload as Record<string, unknown>).output)
      ? ((payload as Record<string, unknown>).output as unknown[])
      : null;

  if (items) {
    for (const item of items) {
      if (!item || typeof item !== "object") continue;
      const obj = item as Record<string, unknown>;
      if (Array.isArray(obj.reasoning_content)) {
        for (const rc of obj.reasoning_content) {
          if (typeof rc === "string" && rc) reasoningParts.push(rc);
        }
      } else if (typeof obj.reasoning_content === "string" && obj.reasoning_content) {
        reasoningParts.push(obj.reasoning_content);
      }

      if (obj.type === "message" && Array.isArray(obj.content)) {
        for (const part of obj.content) {
          if (part && typeof part === "object") {
            const p = part as Record<string, unknown>;
            if (typeof p.text === "string" && p.text) textParts.push(p.text);
          }
        }
      } else if (obj.type === "reasoning") {
        if (typeof obj.text === "string" && obj.text) reasoningParts.push(obj.text);
        if (Array.isArray(obj.summary)) {
          for (const s of obj.summary) {
            if (s && typeof s === "object" && typeof (s as Record<string, unknown>).text === "string") {
              reasoningParts.push(String((s as Record<string, unknown>).text));
            }
          }
        }
      }
    }
  } else if (payload && typeof payload === "object" && typeof (payload as Record<string, unknown>).text === "string") {
    textParts.push(String((payload as Record<string, unknown>).text));
  }
  return {
    text: textParts.join("\n").trim(),
    reasoning: reasoningParts.join("\n").trim(),
  };
}

function parseExecutionOutput(raw: unknown): {
  display?: string;
  outputId?: string | null;
  truncated?: boolean;
  error?: string;
} {
  if (typeof raw !== "string" || !raw) return {};
  const trimmed = raw.trim();
  if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
    try {
      const obj = JSON.parse(trimmed) as Record<string, unknown>;
      const outputId =
        typeof obj.outputId === "string"
          ? obj.outputId
          : typeof obj.output_id === "string"
            ? obj.output_id
            : null;
      const truncated = Boolean(obj.truncated || outputId);
      const parts: string[] = [];
      if (typeof obj.output === "string" && obj.output) parts.push(obj.output);
      if (typeof obj.stdout === "string" && obj.stdout) parts.push(obj.stdout);
      if (typeof obj.stderr === "string" && obj.stderr) parts.push(obj.stderr);
      const errStr = typeof obj.error === "string" && obj.error ? obj.error : undefined;
      if (parts.length > 0 || errStr || outputId) {
        return {
          display: parts.join("\n") || errStr || trimmed,
          outputId,
          truncated,
          error: errStr,
        };
      }
    } catch {
      // Fall through to plain string display.
    }
  }
  return { display: raw };
}

function buildTimelineItems(events: SessionEvent[], detailLevel: DetailLevel): TimelineItem[] {
  const raw: TimelineItem[] = [];
  const startedMap = new Map<string, number>(); // execution_id -> index in raw

  for (const ev of events) {
    const p = (ev.payload ?? {}) as Record<string, unknown>;
    switch (ev.kind) {
      case "user_message": {
        const text = String(p.content ?? p.text ?? "");
        const imgs = Array.isArray(p.images)
          ? (p.images as Array<Record<string, unknown>>)
              .filter((i) => typeof i.sha256 === "string")
              .map((i) => ({
                sha256: String(i.sha256),
                name: typeof i.name === "string" ? i.name : undefined,
              }))
          : [];
        const originObj = p.origin as Record<string, unknown> | undefined;
        const origin = originObj
          ? `${String(originObj.channel ?? "")}${originObj.user ? `:${String(originObj.user)}` : ""}`
          : undefined;
        raw.push({ kind: "user", seq: ev.seq, text, images: imgs, origin, at: ev.at });
        break;
      }
      case "model_output": {
        const { text, reasoning } = extractAssistantFromModelOutput(ev.payload);
        if (text || reasoning) {
          raw.push({ kind: "assistant", seq: ev.seq, text, reasoning, at: ev.at });
        }
        break;
      }
      case "turn_finished": {
        const text = typeof p.text === "string" ? p.text.trim() : "";
        // Avoid duplicating model_output if previous item already rendered identical text.
        const prev = raw[raw.length - 1];
        if (text && !(prev && prev.kind === "assistant" && prev.text === text)) {
          raw.push({ kind: "assistant", seq: ev.seq, text, at: ev.at });
        }
        break;
      }
      case "execution_started": {
        const callId = String(p.execution_id ?? p.call_id ?? ev.seq);
        const item: ExecPair = {
          kind: "exec",
          seq: ev.seq,
          callId,
          tool: String(p.tool ?? p.language ?? "exec"),
          command: String(p.command ?? p.code ?? ""),
          running: true,
          ok: true,
        };
        startedMap.set(callId, raw.length);
        raw.push(item);
        break;
      }
      case "execution_finished": {
        const callId = String(p.execution_id ?? p.call_id ?? ev.seq);
        const exitCode = typeof p.exit_code === "number" ? p.exit_code : null;
        const parsedOut = parseExecutionOutput(p.output ?? p.result);
        const ok =
          p.ok === false ||
          p.timed_out === true ||
          Boolean(p.error) ||
          Boolean(parsedOut.error) ||
          (exitCode !== null && exitCode !== 0)
            ? false
            : true;
        const finished: ExecPair = {
          kind: "exec",
          seq: ev.seq,
          callId,
          tool: String(p.tool ?? p.language ?? "exec"),
          command: String(p.command ?? p.code ?? ""),
          running: false,
          ok,
          exitCode,
          durationMs: typeof p.duration_ms === "number" ? p.duration_ms : undefined,
          output: parsedOut.display,
          error: typeof p.error === "string" ? p.error : parsedOut.error,
          outputId:
            typeof p.output_id === "string"
              ? p.output_id
              : typeof p.outputId === "string"
                ? p.outputId
                : (parsedOut.outputId ?? null),
          truncated: Boolean(p.truncated || parsedOut.truncated),
        };
        const existingIdx = startedMap.get(callId);
        if (existingIdx !== undefined && raw[existingIdx]?.kind === "exec") {
          const prev = raw[existingIdx] as ExecPair;
          raw[existingIdx] = {
            ...finished,
            command: finished.command || prev.command,
            tool: finished.tool || prev.tool,
          };
        } else {
          raw.push(finished);
        }
        break;
      }
      case "workspace_changed": {
        const filesRaw = Array.isArray(p.files) ? p.files : [];
        const files = filesRaw.map((f) => {
          if (typeof f === "string") return { path: f };
          const obj = (f ?? {}) as Record<string, unknown>;
          return {
            path: String(obj.path ?? ""),
            added: typeof obj.added === "number" ? obj.added : undefined,
            removed: typeof obj.removed === "number" ? obj.removed : undefined,
          };
        });
        raw.push({
          kind: "workspace_changed",
          seq: ev.seq,
          files,
          diff: typeof p.diff === "string" ? p.diff : undefined,
        });
        break;
      }
      case "ui_table": {
        const title = String(p.title ?? "表格");
        const cols = Array.isArray(p.columns) ? (p.columns as string[]) : [];
        const rows = Array.isArray(p.rows) ? (p.rows as unknown[][]) : [];
        const header = `| ${cols.join(" | ")} |`;
        const sep = `| ${cols.map(() => "---").join(" | ")} |`;
        const body = rows.map((r) => `| ${r.map((c) => String(c ?? "")).join(" | ")} |`).join("\n");
        raw.push({ kind: "ui_table", seq: ev.seq, title, markdown: `${header}\n${sep}\n${body}` });
        break;
      }
      case "ui_panel": {
        const id = String(p.id ?? ev.seq);
        const rev = Number(p.revision ?? 0);
        const panel: UiPanelInfo = {
          id,
          session_id: "",
          turn_id: ev.turn_id,
          key: typeof p.key === "string" ? p.key : null,
          title: String(p.title ?? ""),
          body: String(p.body ?? ""),
          actions: Array.isArray(p.actions) ? (p.actions as UiPanelInfo["actions"]) : [],
          revision: rev,
          updated_at: typeof p.updated_at === "number" ? p.updated_at : Date.now(),
        };
        const existingIdx = raw.findIndex((x) => x.kind === "ui_panel" && x.panel.id === id);
        if (existingIdx >= 0) {
          const prev = raw[existingIdx];
          if (prev.kind === "ui_panel" && rev >= prev.panel.revision) {
            raw[existingIdx] = { kind: "ui_panel", seq: ev.seq, panel };
          }
        } else {
          raw.push({ kind: "ui_panel", seq: ev.seq, panel });
        }
        break;
      }
      case "result_published": {
        raw.push({
          kind: "result_published",
          seq: ev.seq,
          title: String(p.title ?? "发布结果"),
          body: String(p.body ?? p.summary ?? ""),
          artifacts: Array.isArray(p.artifacts) ? p.artifacts.map(String) : [],
        });
        break;
      }
      case "agent_report": {
        raw.push({
          kind: "notice",
          seq: ev.seq,
          tone: "info",
          label: "子代理报告",
          text: String(p.summary ?? p.text ?? JSON.stringify(p)),
        });
        break;
      }
      case "hook_output":
      case "session_notice": {
        const text = String(p.text ?? p.message ?? p.output ?? "");
        if (text) {
          raw.push({
            kind: "notice",
            seq: ev.seq,
            tone: "info",
            label: ev.kind === "hook_output" ? "Hook 输出" : "通知",
            text,
          });
        }
        break;
      }
      case "turn_failed": {
        raw.push({
          kind: "notice",
          seq: ev.seq,
          tone: "error",
          label: "回合失败",
          text: String(p.reason ?? p.error ?? p.message ?? "未知错误"),
        });
        break;
      }
      case "turn_cancelled": {
        raw.push({
          kind: "notice",
          seq: ev.seq,
          tone: "warn",
          label: "回合已取消",
          text: String(p.reason ?? "已停止当前回合，已完成的工作已保留"),
        });
        break;
      }
      default:
        break;
    }
  }

  // In compact mode (detailLevel === 0), coalesce consecutive successful executions into one summary row (matching TUI).
  if (detailLevel !== 0) return raw;

  const compacted: TimelineItem[] = [];
  for (const item of raw) {
    if (item.kind === "exec" && item.ok && !item.running) {
      const prev = compacted[compacted.length - 1];
      if (prev && prev.kind === "exec_group") {
        prev.items.push(item);
      } else if (prev && prev.kind === "exec" && prev.ok && !prev.running) {
        compacted[compacted.length - 1] = {
          kind: "exec_group",
          seq: prev.seq,
          items: [prev, item],
        };
      } else {
        compacted.push(item);
      }
    } else {
      compacted.push(item);
    }
  }
  return compacted;
}

const ExecCard: React.FC<{
  item: ExecPair;
  sessionId: string;
  detailLevel: DetailLevel;
  expanded: boolean;
  onToggle: () => void;
}> = ({ item, sessionId, detailLevel, expanded, onToggle }) => {
  const [fullOutput, setFullOutput] = useState<string | null>(null);
  const [loadingOutput, setLoadingOutput] = useState(false);

  const showDetails = expanded || detailLevel >= 2 || (!item.ok && detailLevel >= 1);
  const firstLine = (item.command || "").split("\n")[0]?.slice(0, 140) || "(command)";
  const dur =
    item.durationMs !== undefined
      ? item.durationMs >= 1000
        ? `${(item.durationMs / 1000).toFixed(1)}s`
        : `${item.durationMs}ms`
      : "";

  const loadArchivedOutput = async () => {
    setLoadingOutput(true);
    try {
      const page = await rpc.call("session/callOutput", {
        session_id: sessionId,
        seq: item.seq,
        limit: 200,
      });
      setFullOutput(page.lines.join("\n") + (page.eof ? "" : "\n...（已截断，可继续分页）"));
    } catch (err) {
      setFullOutput(`加载完整输出失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setLoadingOutput(false);
    }
  };

  return (
    <div
      className="my-1.5 rounded-md border-l-2 pl-3"
      style={{
        borderColor: item.running ? "var(--warn)" : item.ok ? "var(--ok)" : "var(--danger)",
      }}
    >
      <button
        type="button"
        onClick={onToggle}
        className="flex w-full items-center gap-2 rounded py-1 text-left text-xs hover:bg-[var(--bg-hover)]"
      >
        {showDetails ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        {item.running ? (
          <Loader2 size={13} className="animate-spin" style={{ color: "var(--warn)" }} />
        ) : item.ok ? (
          <CheckCircle2 size={13} style={{ color: "var(--ok)" }} />
        ) : (
          <AlertTriangle size={13} style={{ color: "var(--danger)" }} />
        )}
        <span className="mono shrink-0" style={{ color: "var(--text-secondary)" }}>
          {item.tool}
        </span>
        <span className="mono truncate" style={{ color: "var(--text-primary)" }}>
          {firstLine}
        </span>
        <span className="tabular ml-auto shrink-0" style={{ color: "var(--text-muted)" }}>
          {!item.ok && item.exitCode !== null && item.exitCode !== undefined
            ? `exit ${item.exitCode} `
            : ""}
          {dur}
        </span>
      </button>

      {showDetails && (
        <div
          className="mt-1 space-y-2 rounded-md border p-2.5 text-xs"
          style={{
            background: "var(--bg-code)",
            borderColor: "var(--border-subtle)",
          }}
        >
          {item.command && (
            <pre className="mono m-0 max-h-60 overflow-auto whitespace-pre-wrap break-all text-xs">
              {item.command}
            </pre>
          )}
          {(fullOutput ?? item.output ?? item.error) && (
            <div className="border-t pt-2" style={{ borderColor: "var(--border-subtle)" }}>
              <pre
                className="mono m-0 max-h-80 overflow-auto whitespace-pre-wrap break-all text-xs"
                style={{ color: item.ok ? "var(--text-secondary)" : "var(--danger)" }}
              >
                {fullOutput ?? item.output ?? item.error}
              </pre>
            </div>
          )}
          {(item.truncated || item.outputId) && !fullOutput && (
            <button
              type="button"
              disabled={loadingOutput}
              onClick={() => void loadArchivedOutput()}
              className="rounded border px-2 py-0.5 text-xs hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
            >
              {loadingOutput ? "读取中..." : "加载完整输出 (session/callOutput)"}
            </button>
          )}
        </div>
      )}
    </div>
  );
};

export interface TimelineProps {
  sessionId: string;
  workspace: string;
  live: LiveSessionState;
  onLoadOlder: () => void;
  onReloadLatest: () => void;
}

export const Timeline: React.FC<TimelineProps> = ({
  sessionId,
  workspace,
  live,
  onLoadOlder,
  onReloadLatest,
}) => {
  const detailLevel = useAppStore((s) => s.detailLevel);
  const toggleCallExpanded = useAppStore((s) => s.toggleCallExpanded);
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile);
  const openRightTab = useAppStore((s) => s.openRightTab);
  const clearUnreadNew = useAppStore((s) => s.clearUnreadNew);
  const bumpUnreadNew = useAppStore((s) => s.bumpUnreadNew);
  const setHighlightSeq = useAppStore((s) => s.setHighlightSeq);
  const pushToast = useAppStore((s) => s.pushToast);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const pinnedToBottomRef = useRef(true);
  const prevCountRef = useRef(0);
  const [lightboxUrl, setLightboxUrl] = useState<string | null>(null);
  const [expandedGroups, setExpandedGroups] = useState<Record<number, boolean>>({});
  const [nowMs, setNowMs] = useState(() => Date.now());

  const items = useMemo(
    () => buildTimelineItems(live.events, detailLevel),
    [live.events, detailLevel],
  );

  // Tick retry countdown once per second while retrying.
  const retryAt = live.progress?.retry?.retry_at ?? null;
  useEffect(() => {
    if (!retryAt) return;
    const t = setInterval(() => setNowMs(Date.now()), 500);
    return () => clearInterval(t);
  }, [retryAt]);

  // Auto-follow bottom when pinned; track unread count when user scrolled up.
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    if (pinnedToBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    } else if (items.length > prevCountRef.current) {
      bumpUnreadNew(sessionId);
    }
    prevCountRef.current = items.length;
  }, [items.length, live.streamText, live.streamReasoning, sessionId, bumpUnreadNew]);

  // Scroll to highlighted seq after search jump.
  useEffect(() => {
    if (!live.highlightSeq) return;
    const el = document.getElementById(`seq-${sessionId}-${live.highlightSeq}`);
    if (el) {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      const timer = setTimeout(() => setHighlightSeq(sessionId, null), 3000);
      return () => clearTimeout(timer);
    }
  }, [live.highlightSeq, live.events.length, sessionId, setHighlightSeq]);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const atBottom = distFromBottom < 48;
    pinnedToBottomRef.current = atBottom;
    if (atBottom && live.unreadNewWhileScrolled > 0) {
      clearUnreadNew(sessionId);
    }
  };

  const scrollToBottom = () => {
    const el = scrollRef.current;
    if (!el) return;
    pinnedToBottomRef.current = true;
    el.scrollTop = el.scrollHeight;
    clearUnreadNew(sessionId);
  };

  const triggerPanelAction = async (panel: UiPanelInfo, actionName: string, label: string) => {
    try {
      const msg = `[panel:${panel.id} action:${actionName}] ${label}`;
      if (live.busy) {
        await rpc.call("inbox/queue", {
          session_id: sessionId,
          text: msg,
          client_msg_id: newClientMsgId(),
        });
      } else {
        await rpc.call("turn/start", {
          workspace,
          session_id: sessionId,
          turn: { message: msg },
          client_msg_id: newClientMsgId(),
        });
      }
      pushToast("ok", `已触发面板动作「${label}」`);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scrollRef}
        onScroll={handleScroll}
        className="flex-1 overflow-y-auto px-4 py-4 sm:px-6"
      >
        <div className="mx-auto max-w-4xl space-y-3">
          {live.hasMore && (
            <div className="flex justify-center pb-2">
              <button
                type="button"
                disabled={live.loadingMore}
                onClick={onLoadOlder}
                className="inline-flex items-center gap-1.5 rounded-md border px-3 py-1 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-50"
                style={{
                  borderColor: "var(--border-default)",
                  color: "var(--text-secondary)",
                }}
              >
                {live.loadingMore && <Loader2 size={12} className="animate-spin" />}
                <span>{live.loadingMore ? "加载中..." : "加载更早记录"}</span>
              </button>
            </div>
          )}

          {!live.loaded ? (
            <div className="space-y-3 py-8">
              {[1, 2, 3].map((n) => (
                <div
                  key={n}
                  className="h-16 animate-pulse rounded-md"
                  style={{ background: "var(--bg-elevated)" }}
                />
              ))}
            </div>
          ) : items.length === 0 && !live.busy ? (
            <div
              className="my-12 rounded-lg border border-dashed p-8 text-center"
              style={{ borderColor: "var(--border-default)" }}
            >
              <div className="text-sm font-medium">新会话已就绪</div>
              <p className="mt-1.5 text-xs" style={{ color: "var(--text-secondary)" }}>
                直接输入任务目标，或输入 <code className="mono">/</code> 调用命令、
                <code className="mono">@</code> 引用工作区文件、<code className="mono">!sh</code> /{" "}
                <code className="mono">!py</code> 直接执行解释器。
              </p>
            </div>
          ) : null}

          {items.map((item) => {
            const isHighlighted = live.highlightSeq === item.seq;
            const ringStyle = isHighlighted
              ? { boxShadow: "0 0 0 2px var(--accent)", borderRadius: "6px" }
              : undefined;

            if (item.kind === "user") {
              return (
                <div
                  key={`u-${item.seq}`}
                  id={`seq-${sessionId}-${item.seq}`}
                  style={{ ...ringStyle, borderColor: "var(--user-bar)" }}
                  className="rounded-md border-l-2 bg-[var(--bg-surface)] px-3.5 py-2.5"
                >
                  <div className="mb-1 flex items-center justify-between text-xs">
                    <span className="font-semibold" style={{ color: "var(--user-bar)" }}>
                      你{item.origin ? ` · ${item.origin}` : ""}
                    </span>
                    <span className="mono tabular" style={{ color: "var(--text-muted)" }}>
                      #{item.seq}
                    </span>
                  </div>
                  <div className="whitespace-pre-wrap break-words text-sm">{item.text}</div>
                  {item.images.length > 0 && (
                    <div className="mt-2 flex flex-wrap gap-2">
                      {item.images.map((img, i) => {
                        const url = blobImageUrl(sessionId, img.sha256);
                        return (
                          <button
                            key={`${img.sha256}-${i}`}
                            type="button"
                            onClick={() => setLightboxUrl(url)}
                            className="overflow-hidden rounded border hover:opacity-90"
                            style={{ borderColor: "var(--border-default)" }}
                          >
                            <img
                              src={url}
                              alt={img.name || `image #${i + 1}`}
                              className="h-24 w-auto object-cover"
                              loading="lazy"
                            />
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            }

            if (item.kind === "assistant") {
              const showReasoning = Boolean(item.reasoning) && detailLevel >= 1;
              return (
                <div
                  key={`a-${item.seq}`}
                  id={`seq-${sessionId}-${item.seq}`}
                  style={{ ...ringStyle, borderColor: "var(--assistant-bar)" }}
                  className="border-l-2 pl-3.5 py-1"
                >
                  <div className="mb-1 flex items-center justify-between text-xs">
                    <span className="font-semibold" style={{ color: "var(--assistant-bar)" }}>
                      Praxis
                    </span>
                    <span className="mono tabular" style={{ color: "var(--text-muted)" }}>
                      #{item.seq}
                    </span>
                  </div>
                  {showReasoning && (
                    <details
                      open={detailLevel >= 2}
                      className="mb-2 rounded border px-2.5 py-1.5 text-xs"
                      style={{
                        borderColor: "var(--border-subtle)",
                        background: "var(--bg-surface)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      <summary className="cursor-pointer select-none">
                        思考 · {item.reasoning!.length} 字
                      </summary>
                      <div className="mt-1.5 whitespace-pre-wrap leading-relaxed">
                        {item.reasoning}
                      </div>
                    </details>
                  )}
                  {item.text && (
                    <RichMarkdown
                      content={item.text}
                      workspace={workspace}
                      onOpenWorkspaceLink={(rel) =>
                        openWorkspaceFile({ workspace, path: rel, mode: "preview" })
                      }
                    />
                  )}
                </div>
              );
            }

            if (item.kind === "exec") {
              const key = `${item.seq}:${item.callId}`;
              return (
                <div key={`e-${key}`} id={`seq-${sessionId}-${item.seq}`} style={ringStyle}>
                  <ExecCard
                    item={item}
                    sessionId={sessionId}
                    detailLevel={detailLevel}
                    expanded={Boolean(live.expandedCalls[key])}
                    onToggle={() => toggleCallExpanded(sessionId, key)}
                  />
                </div>
              );
            }

            if (item.kind === "exec_group") {
              const isOpen = Boolean(expandedGroups[item.seq]);
              const totalMs = item.items.reduce((acc, x) => acc + (x.durationMs ?? 0), 0);
              const last = item.items[item.items.length - 1];
              return (
                <div
                  key={`eg-${item.seq}`}
                  id={`seq-${sessionId}-${item.seq}`}
                  style={ringStyle}
                  className="my-1"
                >
                  <button
                    type="button"
                    onClick={() =>
                      setExpandedGroups((m) => ({ ...m, [item.seq]: !isOpen }))
                    }
                    className="flex w-full items-center gap-2 rounded-md border px-2.5 py-1.5 text-xs hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: "var(--border-subtle)",
                      background: "var(--bg-surface)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    {isOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    <Terminal size={13} style={{ color: "var(--ok)" }} />
                    <span className="tabular font-medium" style={{ color: "var(--text-primary)" }}>
                      {item.items.length} 次调用
                    </span>
                    <span className="mono truncate">最近 {last.tool}</span>
                    <span className="tabular ml-auto" style={{ color: "var(--text-muted)" }}>
                      {totalMs >= 1000 ? `${(totalMs / 1000).toFixed(1)}s` : `${totalMs}ms`}
                    </span>
                  </button>
                  {isOpen && (
                    <div className="mt-1 pl-2">
                      {item.items.map((sub) => {
                        const key = `${sub.seq}:${sub.callId}`;
                        return (
                          <ExecCard
                            key={key}
                            item={sub}
                            sessionId={sessionId}
                            detailLevel={detailLevel}
                            expanded={Boolean(live.expandedCalls[key])}
                            onToggle={() => toggleCallExpanded(sessionId, key)}
                          />
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            }

            if (item.kind === "workspace_changed") {
              const added = item.files.reduce((a, f) => a + (f.added ?? 0), 0);
              const removed = item.files.reduce((a, f) => a + (f.removed ?? 0), 0);
              return (
                <div
                  key={`wc-${item.seq}`}
                  id={`seq-${sessionId}-${item.seq}`}
                  className="rounded-md border px-3 py-2 text-xs"
                  style={{
                    borderColor: "var(--border-default)",
                    background: "var(--bg-surface)",
                  }}
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <FileDiff size={14} style={{ color: "var(--accent)" }} />
                    <span className="font-medium">改动 {item.files.length} 个文件</span>
                    {(added > 0 || removed > 0) && (
                      <span className="mono tabular">
                        <span style={{ color: "var(--ok)" }}>+{added}</span>{" "}
                        <span style={{ color: "var(--danger)" }}>-{removed}</span>
                      </span>
                    )}
                    <button
                      type="button"
                      onClick={() => openRightTab("diff")}
                      className="ml-auto rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                      style={{ color: "var(--accent)" }}
                    >
                      查看 Diff
                    </button>
                  </div>
                  {item.files.length > 0 && (
                    <div className="mt-1.5 flex flex-wrap gap-1.5">
                      {item.files.slice(0, 12).map((f) => (
                        <button
                          key={f.path}
                          type="button"
                          onClick={() =>
                            openWorkspaceFile({ workspace, path: f.path, mode: "preview" })
                          }
                          className="mono rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor: "var(--border-subtle)",
                            color: "var(--text-secondary)",
                          }}
                        >
                          {f.path}
                        </button>
                      ))}
                    </div>
                  )}
                  {item.diff && detailLevel >= 2 && (
                    <div className="mt-2">
                      <DiffViewer diff={item.diff} maxHeight="280px" />
                    </div>
                  )}
                </div>
              );
            }

            if (item.kind === "ui_table") {
              return (
                <div
                  key={`ut-${item.seq}`}
                  className="rounded-md border p-3"
                  style={{
                    borderColor: "var(--border-default)",
                    background: "var(--bg-surface)",
                  }}
                >
                  <div className="mb-1.5 text-xs font-semibold">{item.title}</div>
                  <RichMarkdown content={item.markdown} workspace={workspace} />
                </div>
              );
            }

            if (item.kind === "ui_panel") {
              const p = item.panel;
              return (
                <div
                  key={`up-${p.id}`}
                  className="rounded-md border p-3"
                  style={{
                    borderColor: "var(--accent-border)",
                    background: "var(--bg-surface)",
                  }}
                >
                  <div className="mb-1.5 flex items-center justify-between text-xs">
                    <span className="font-semibold">{p.title || "面板"}</span>
                    <span className="mono tabular" style={{ color: "var(--text-muted)" }}>
                      r{p.revision}
                    </span>
                  </div>
                  <RichMarkdown content={p.body} workspace={workspace} />
                  {p.actions && p.actions.length > 0 && (
                    <div className="mt-2.5 flex flex-wrap gap-1.5">
                      {p.actions.map((act) => (
                        <button
                          key={act.name}
                          type="button"
                          onClick={() => void triggerPanelAction(p, act.name, act.label)}
                          className="rounded-md border px-2.5 py-1 text-xs font-medium hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor:
                              act.kind === "primary"
                                ? "var(--accent)"
                                : act.kind === "danger"
                                  ? "var(--danger)"
                                  : "var(--border-default)",
                            color:
                              act.kind === "primary"
                                ? "var(--accent)"
                                : act.kind === "danger"
                                  ? "var(--danger)"
                                  : "var(--text-primary)",
                          }}
                        >
                          {act.label}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              );
            }

            if (item.kind === "result_published") {
              return (
                <div
                  key={`rp-${item.seq}`}
                  className="rounded-md border p-3"
                  style={{
                    borderColor: "var(--ok)",
                    background: "var(--ok-soft)",
                  }}
                >
                  <div className="mb-1 flex items-center gap-1.5 text-xs font-semibold" style={{ color: "var(--ok)" }}>
                    <Sparkles size={13} />
                    <span>{item.title}</span>
                  </div>
                  <RichMarkdown content={item.body} workspace={workspace} />
                  {item.artifacts.length > 0 && (
                    <div className="mt-2 flex flex-wrap gap-1.5 text-xs">
                      {item.artifacts.map((a) => (
                        <button
                          key={a}
                          type="button"
                          onClick={() => openRightTab("jobs")}
                          className="mono rounded border px-1.5 py-0.5"
                          style={{ borderColor: "var(--border-default)" }}
                        >
                          artifact:{a.slice(0, 8)}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              );
            }

            // Notice / Error / Cancelled
            const toneColor =
              item.tone === "error"
                ? "var(--danger)"
                : item.tone === "warn"
                  ? "var(--warn)"
                  : "var(--text-secondary)";
            return (
              <div
                key={`n-${item.seq}`}
                id={`seq-${sessionId}-${item.seq}`}
                style={{
                  ...ringStyle,
                  borderColor: item.tone === "error" ? "var(--danger)" : "var(--border-subtle)",
                  background: item.tone === "error" ? "var(--danger-soft)" : "var(--bg-surface)",
                }}
                className="rounded-md border px-3 py-2 text-xs"
              >
                <span className="mr-2 font-semibold" style={{ color: toneColor }}>
                  {item.label}
                </span>
                <span className="whitespace-pre-wrap break-words" style={{ color: "var(--text-primary)" }}>
                  {item.text}
                </span>
              </div>
            );
          })}

          {/* Live streaming area (reasoning + text + active progress/retry) */}
          {(live.busy || live.streamText || live.streamReasoning) && (
            <div
              className="rounded-md border border-l-2 p-3"
              style={{
                borderColor: "var(--border-default)",
                borderLeftColor: "var(--warn)",
                background: "var(--bg-surface)",
              }}
            >
              <div className="mb-2 flex flex-wrap items-center gap-2 text-xs">
                <Loader2 size={13} className="animate-spin" style={{ color: "var(--accent)" }} />
                <span className="font-medium" style={{ color: "var(--text-primary)" }}>
                  {live.progress?.phase || "运行中"}
                </span>
                {live.progress?.tool && (
                  <span className="mono" style={{ color: "var(--text-secondary)" }}>
                    {live.progress.tool}
                  </span>
                )}
                {live.progress?.command && (
                  <span className="mono truncate max-w-md" style={{ color: "var(--text-muted)" }}>
                    {live.progress.command.split("\n")[0]}
                  </span>
                )}
                {live.progress?.retry && (
                  <span
                    className="tabular inline-flex items-center gap-1 rounded px-1.5 py-0.5"
                    style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
                  >
                    <Clock size={11} />
                    重试 {live.progress.retry.attempt}/{live.progress.retry.max_attempts}
                    {live.progress.retry.retry_at
                      ? ` (${Math.max(0, Math.ceil((live.progress.retry.retry_at - nowMs) / 1000))}s)`
                      : ""}
                  </span>
                )}
              </div>

              {live.progress?.progress && (
                <div className="mb-2 text-xs" style={{ color: "var(--text-secondary)" }}>
                  <div className="flex items-center justify-between">
                    <span>{live.progress.progress.label}</span>
                    {live.progress.progress.current !== null &&
                      live.progress.progress.current !== undefined &&
                      live.progress.progress.total ? (
                      <span className="tabular">
                        {live.progress.progress.current}/{live.progress.progress.total}
                      </span>
                    ) : null}
                  </div>
                  {live.progress.progress.current !== null &&
                  live.progress.progress.current !== undefined &&
                  live.progress.progress.total ? (
                    <div
                      className="mt-1 h-1.5 overflow-hidden rounded-full"
                      style={{ background: "var(--bg-elevated)" }}
                    >
                      <div
                        className="h-full"
                        style={{
                          width: `${Math.min(100, (live.progress.progress.current / live.progress.progress.total) * 100)}%`,
                          background: "var(--accent)",
                        }}
                      />
                    </div>
                  ) : null}
                </div>
              )}

              {live.streamReasoning && (
                <details
                  open={!live.streamToolStarted && detailLevel >= 1}
                  className="mb-2 rounded border px-2.5 py-1.5 text-xs"
                  style={{
                    borderColor: "var(--border-subtle)",
                    background: "var(--bg-code)",
                    color: "var(--text-secondary)",
                  }}
                >
                  <summary className="cursor-pointer select-none">
                    实时思考 · {live.streamReasoning.length} 字
                  </summary>
                  <div className="mt-1.5 whitespace-pre-wrap leading-relaxed">
                    {live.streamReasoning}
                  </div>
                </details>
              )}

              {live.streamText && (
                <RichMarkdown content={live.streamText} workspace={workspace} />
              )}
            </div>
          )}
        </div>
      </div>

      {/* Detached jump window banner */}
      {live.detachedWindow && (
        <div
          className="flex items-center justify-center gap-3 border-t px-3 py-1.5 text-xs"
          style={{
            borderColor: "var(--accent-border)",
            background: "var(--accent-soft)",
            color: "var(--accent)",
          }}
        >
          <span>当前正在查看历史搜索窗口（未包含最新记录）</span>
          <button
            type="button"
            onClick={onReloadLatest}
            className="rounded border px-2 py-0.5 font-medium hover:bg-[var(--bg-surface)]"
            style={{ borderColor: "var(--accent)" }}
          >
            回到最新记录
          </button>
        </div>
      )}

      {/* Unread jump-to-bottom pill */}
      {live.unreadNewWhileScrolled > 0 && (
        <button
          type="button"
          onClick={scrollToBottom}
          className="absolute bottom-3 left-1/2 flex -translate-x-1/2 items-center gap-1.5 rounded-full border px-3 py-1 text-xs font-medium shadow-md"
          style={{
            background: "var(--bg-elevated)",
            borderColor: "var(--accent-border)",
            color: "var(--accent)",
          }}
        >
          <ArrowDown size={13} />
          <span className="tabular">{live.unreadNewWhileScrolled} 条新内容 · 回到底部</span>
        </button>
      )}

      {/* Image lightbox */}
      {lightboxUrl && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-6"
          style={{ background: "rgba(0,0,0,0.8)" }}
          onClick={() => setLightboxUrl(null)}
        >
          <button
            type="button"
            onClick={() => setLightboxUrl(null)}
            className="absolute right-4 top-4 rounded-md p-2 text-white hover:bg-white/10"
            aria-label="关闭预览"
          >
            <X size={20} />
          </button>
          <img
            src={lightboxUrl}
            alt="预览"
            className="max-h-[90vh] max-w-[92vw] rounded-md object-contain"
            onClick={(e) => e.stopPropagation()}
          />
        </div>
      )}
    </div>
  );
};
