import { artifactDrag, downloadDragProps, fileDrag } from "../../utils/fileDrag";
import { topicOf } from "./discussion";
import { CopyMessageId } from "./MessageReferenceActions";
import { BotDraftDialog, BotDraftSource } from "./BotDraft";
import { activityText, elapsed } from "../../utils/activity";
import React, { useCallback, useDeferredValue, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useShallow } from "zustand/react/shallow";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Bot,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Clock,
  Copy,
  Download,
  FileDiff,
  Bug,
  ChartNoAxesCombined,
  GitCommitHorizontal,
  FoldVertical,
  GitFork,
  Loader2,
  MessageSquarePlus,
  MoreHorizontal,
  Navigation,
  Paperclip,
  Pencil,
  Pin,
  RotateCcw,
  Search,
  Share2,
  ShieldCheck,
  Sparkles,
  Star,
  Terminal,
  X,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import { newClientMsgId } from "../../rpc/client";
import { blobImageUrl, mintArtifactDownloadUrl, rawWorkspaceFileUrl } from "../../rpc/auth";
import type { SessionEvent, SessionForkResult, SessionsListResult, UiPanelInfo } from "../../rpc/types.generated";
import {
  useAppStore,
  useSuspendNativeBrowser,
  type TimelineDetailConfig,
} from "../../stores/app";
import { downloadChat, messageSender, extractAssistantFromModelOutput, parseUserAttachments, readChatMessages, type ChatMessage } from "./chatMarkdown";
import { InteractiveReply, RichMarkdown, hasChatMath } from "../../components/RichMarkdown";
import { DiffViewer } from "../../components/DiffViewer";
import { HankoMark } from "../../components/HankoMark";
import { ZoomLightbox } from "../../components/ZoomLightbox";
import { SelectionCommentBar } from "../../components/SelectionCommentBar";
import { copyText } from "@/utils/clipboard";
import {
  dateDayKey,
  formatDaySeparator,
  formatFullDateTime,
  formatShortTime,
} from "../../utils/time";
import { ConversationToc, type TocTurnEntry } from "./ConversationToc";
import { TimelineSearchBar } from "./TimelineSearchBar";

interface AcpSubagentChild {
  id: string;
  status?: string;
  message?: string;
}

interface AcpSubagentInfo {
  provider: string;
  action: string;
  label: string;
  prompt?: string;
  model?: string;
  reasoning_effort?: string;
  agents: AcpSubagentChild[];
}

interface ExecPair {
  kind: "exec";
  seq: number;
  startSeq?: number;
  turnId: string;
  at?: string;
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
  subagent?: AcpSubagentInfo;
}

function parseAcpSubagent(raw: unknown): AcpSubagentInfo | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const obj = raw as Record<string, unknown>;
  const provider = typeof obj.provider === "string" ? obj.provider : "";
  const action = typeof obj.action === "string" ? obj.action : "";
  const label = typeof obj.label === "string" ? obj.label : "";
  if (!provider && !label) return undefined;
  const agentsRaw = Array.isArray(obj.agents) ? obj.agents : [];
  const agents: AcpSubagentChild[] = [];
  for (const a of agentsRaw) {
    if (!a || typeof a !== "object") continue;
    const ao = a as Record<string, unknown>;
    if (typeof ao.id !== "string" || !ao.id) continue;
    agents.push({
      id: ao.id,
      status: typeof ao.status === "string" && ao.status ? ao.status : undefined,
      message: typeof ao.message === "string" && ao.message ? ao.message : undefined,
    });
  }
  return {
    provider: provider || "acp",
    action: action || "spawn",
    label: label || "Subagent",
    prompt: typeof obj.prompt === "string" && obj.prompt ? obj.prompt : undefined,
    model: typeof obj.model === "string" && obj.model ? obj.model : undefined,
    reasoning_effort:
      typeof obj.reasoning_effort === "string" && obj.reasoning_effort
        ? obj.reasoning_effort
        : undefined,
    agents,
  };
}

function mergeAcpSubagent(
  prev: AcpSubagentInfo | undefined,
  next: AcpSubagentInfo | undefined,
): AcpSubagentInfo | undefined {
  if (!prev) return next;
  if (!next) return prev;
  return {
    provider: next.provider || prev.provider,
    action: next.action || prev.action,
    label: next.label || prev.label,
    prompt: next.prompt ?? prev.prompt,
    model: next.model ?? prev.model,
    reasoning_effort: next.reasoning_effort ?? prev.reasoning_effort,
    agents: next.agents.length > 0 ? next.agents : prev.agents,
  };
}

interface ChangedFileEntry {
  path: string;
  status?: string;
  added?: number;
  removed?: number;
}

type MediaArtifact = { id: string; mime: string };
type PreviewMedia = { kind: "image" | "audio"; src?: string; artifact?: MediaArtifact };
type AssistantMedia = PreviewMedia | { kind: "file"; artifact: MediaArtifact };

const mediaTypes = {
  image: /^image\/(?:png|jpeg|jpg|webp|gif|avif|bmp)$/i,
  audio: /^audio\/(?:mpeg|mp3|wav|x-wav|ogg|opus|webm|mp4|aac|flac|l16|pcm)(?:;(?:rate|channels)=\d+)*$/i,
};

// Keep non-final chunks on three-byte boundaries so base64 padding only occurs at EOF.
export async function readTimelineArtifact(sessionId: string, artifact: MediaArtifact, signal?: AbortSignal) {
  const chunks: string[] = [];
  let offset = 0;
  for (;;) {
    signal?.throwIfAborted();
    const part = await rpc.call("artifacts/read", {
      session_id: sessionId, ref: artifact.id, offset, limit: 65535,
    });
    if (part.session_id !== sessionId || part.id !== artifact.id ||
        (part.mime && part.mime !== artifact.mime) || part.nextOffset <= offset) {
      throw new Error("媒体归档与当前消息不匹配");
    }
    chunks.push(part.data);
    if (part.eof) return `data:${artifact.mime};base64,${chunks.join("")}`;
    offset = part.nextOffset;
  }
}

function assistantMedia(output: unknown): AssistantMedia[] {
  const media: AssistantMedia[] = [];
  if (!Array.isArray(output)) return media;
  for (const item of output) {
    if (item?.type !== "message" || !Array.isArray(item.content)) continue;
    for (const part of item.content) {
      if (part?.type !== "output_text") continue;
      if (typeof part.artifact_id === "string" && part.artifact_id) {
        const mime = typeof part.mime_type === "string" && part.mime_type ? part.mime_type : "application/octet-stream";
        const kind = mediaTypes.image.test(mime) ? "image" : mediaTypes.audio.test(mime) ? "audio" : "file";
        media.push({ kind, artifact: { id: part.artifact_id, mime } });
        continue;
      }
      for (const kind of ["image", "audio"] as const) {
        const url = part[`${kind}_url`];
        if (url == null) continue;
        const match = typeof url === "string" && /^data:([^,]+);base64,[a-z0-9+/]+={0,2}$/i.exec(url);
        const src = match && mediaTypes[kind].test(match[1]) ? url : undefined;
        media.push({ kind, src });
      }
    }
  }
  return media;
}

function ArchivedMedia({ sessionId, media, artifact, onOpenLightbox }: {
  sessionId: string;
  media: PreviewMedia;
  artifact: MediaArtifact;
  onOpenLightbox: (url: string) => void;
}) {
  const { data, isError, refetch } = useQuery({
    queryKey: ["timeline-media", sessionId, artifact.id, artifact.mime],
    queryFn: ({ signal }) => readTimelineArtifact(sessionId, artifact, signal),
    staleTime: Infinity,
    retry: false,
  });
  if (isError) return <button type="button" className="text-xs underline" onClick={() => void refetch()}>
    媒体归档读取失败，点击重试
  </button>;
  if (!data) return <span className="text-xs">正在读取媒体归档…</span>;
  return <>
    <MediaPreview media={{ kind: media.kind, src: data }} onOpenLightbox={onOpenLightbox} />
    {media.kind === "image" && <a href={data} download={`image-${artifact.id}.${artifact.mime.split("/")[1]}`} className="text-xs underline">下载图片</a>}
  </>;
}

export function TimelineMedia({ sessionId, media, onOpenLightbox }: {
  sessionId: string;
  media: AssistantMedia;
  onOpenLightbox: (url: string) => void;
}) {
  if (media.kind === "file") {
    const { id, mime } = media.artifact;
    const download = async () => {
      try {
        const link = document.createElement("a");
        link.href = await mintArtifactDownloadUrl(id, sessionId);
        link.click();
      } catch (err) {
        useAppStore.getState().pushToast("error", `归档下载失败：${String(err)}`);
      }
    };
    return (
      <button type="button" onClick={download} title={`下载 ${id} · 可拖出`}
        {...artifactDrag(sessionId, id, id, mime)}
        className="mt-2 inline-flex max-w-full items-center gap-1 rounded border px-2 py-1 text-xs hover:bg-[var(--bg-hover)]"
        style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}>
        <Download size={12} className="shrink-0" />
        <span className="truncate">下载附件 · {mime}</span>
      </button>
    );
  }
  return media.artifact ? (
    <ArchivedMedia sessionId={sessionId} media={media} artifact={media.artifact} onOpenLightbox={onOpenLightbox} />
  ) : <MediaPreview media={media} onOpenLightbox={onOpenLightbox} />;
}

function MediaPreview({ media, onOpenLightbox }: {
  media: PreviewMedia;
  onOpenLightbox: (url: string) => void;
}) {
  const [failed, setFailed] = useState(false);
  const { kind, src } = media;
  const label = kind === "image" ? "图片" : "音频";
  if (!src || failed) {
    return <p className="mt-2 text-xs text-[var(--text-muted)]">
      {label}{failed ? "解码失败或当前设备不支持" : "未加载，仅支持内嵌或归档媒体"}
      {src && <a href={src} download className="ml-2 underline">下载{label}</a>}
    </p>;
  }
  if (kind === "audio") {
    return <audio controls preload="none" aria-label="回复音频" className="mt-2 max-w-full"
      src={src} onError={() => setFailed(true)}>当前设备不支持音频播放</audio>;
  }
  return (
    <button type="button" className="mt-2 block max-w-full overflow-hidden rounded hover:opacity-90"
      onClick={() => onOpenLightbox(src)} aria-label="放大查看回复图片">
      <img src={src} alt="回复图片" loading="lazy" decoding="async"
        className="max-h-80 max-w-full object-contain" onError={() => setFailed(true)} />
    </button>
  );
}

type TimelineItem =
  | { kind: "day"; key: string; label: string }
  | {
      kind: "user";
      seq: number;
      turnId: string;
      text: string;
      images: Array<{ sha256: string; name?: string }>;
      origin?: string;
      sender?: string;
      from?: string;
      at?: string;
    }
  | { kind: "assistant"; seq: number; timing?: string; sourceSeqs?: number[]; turnId: string; text: string; media?: AssistantMedia[]; reasoning?: string; at?: string }
  | ExecPair
  | { kind: "exec_group"; seq: number; at?: string; items: ExecPair[] }
  | {
      kind: "workspace_changed";
      seq: number;
      sourceSeqs?: number[];
      turnId?: string;
      at?: string;
      files: ChangedFileEntry[];
      diff?: string;
    }
  | { kind: "ui_table"; seq: number; at?: string; title: string; code: string; markdown: string }
  | { kind: "ui_panel"; seq: number; at?: string; panel: UiPanelInfo }
  | { kind: "result_published"; seq: number; at?: string; title: string; body: string; artifacts: string[] }
  | {
      kind: "notice";
      seq: number;
      at?: string;
      tone: "info" | "warn" | "error" | "ok";
      label: string;
      text: string;
    };

export type Message = Extract<TimelineItem, { kind: "user" | "assistant" }>;
interface Preview {
  files: { path: string; status: string; diff: string | null; truncated: boolean; binary: boolean }[];
  conflicts: string[];
  can_apply: boolean;
  expected_seq: number;
  turn_id?: string;
}

const FILE_EDIT_TOOL_RE =
  /^(?:edit|write|patch|file_write|write_file|edit_file|apply_patch|create_file|delete_file|multi_edit|str_replace|notebook_edit|replace_file_content|multi_replace_file_content)$/i;
const FILE_EDIT_OP_RE = /(?:^|[_.:/-])(?:edit|write|patch|create_file|delete_file|str_replace)(?:$|[_.:/-])/i;

function normalizeChangedPath(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim().replace(/^\.\//, "");
  if (!trimmed || trimmed === "/dev/null" || trimmed.includes("\n") || trimmed.length > 320) {
    return null;
  }
  return trimmed;
}

function extractFilePathsFromExecPayload(p: Record<string, unknown>): string[] {
  const found = new Set<string>();
  const add = (candidate: unknown) => {
    const clean = normalizeChangedPath(candidate);
    if (clean) found.add(clean);
  };

  const tool = String(p.tool ?? p.language ?? "");
  const isEditTool = FILE_EDIT_TOOL_RE.test(tool) || FILE_EDIT_OP_RE.test(tool);

  if (Array.isArray(p.operations)) {
    for (const op of p.operations) {
      if (!op || typeof op !== "object") continue;
      const o = op as Record<string, unknown>;
      const method = String(o.method ?? "");
      if (FILE_EDIT_OP_RE.test(method)) {
        add(o.target ?? o.path ?? o.file_path);
      }
    }
  }

  if (isEditTool) {
    add(p.path);
    add(p.file_path);
    add(p.file);
    add(p.target_file);
    add(p.TargetFile);
    if (Array.isArray(p.files)) {
      for (const f of p.files) {
        if (typeof f === "string") add(f);
        else if (f && typeof f === "object") add((f as Record<string, unknown>).path);
      }
    }
    if (Array.isArray(p.paths)) {
      for (const f of p.paths) add(f);
    }

    const rawCmd = typeof p.command === "string" ? p.command : typeof p.arguments === "string" ? p.arguments : "";
    const trimmed = rawCmd.trim();
    if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
      try {
        const parsed = JSON.parse(trimmed) as Record<string, unknown>;
        add(parsed.path);
        add(parsed.file_path);
        add(parsed.file);
        add(parsed.target_file);
        add(parsed.TargetFile);
        if (Array.isArray(parsed.files)) {
          for (const f of parsed.files) {
            if (typeof f === "string") add(f);
            else if (f && typeof f === "object") add((f as Record<string, unknown>).path);
          }
        }
      } catch {
        // ignore non-JSON commands
      }
    }
    if (trimmed) {
      for (const m of trimmed.matchAll(/^\*\*\* (?:Update|Add|Delete) File:\s*(.+)$/gm)) {
        add(m[1]);
      }
      for (const m of trimmed.matchAll(/^\+\+\+ b\/(.+)$/gm)) {
        add(m[1]);
      }
    }
  }

  return Array.from(found);
}

function getItemSearchText(item: TimelineItem): string {
  switch (item.kind) {
    case "day":
      return "";
    case "user":
      return [item.sender, item.from, item.origin, item.text].filter(Boolean).join("\n");
    case "assistant":
      return item.reasoning ? `${item.text}\n${item.reasoning}` : item.text;
    case "exec":
      return [item.tool, item.command, item.output ?? "", item.error ?? ""].join("\n");
    case "exec_group":
      return item.items
        .map((sub) => [sub.tool, sub.command, sub.output ?? "", sub.error ?? ""].join("\n"))
        .join("\n");
    case "workspace_changed":
      return [item.files.map((f) => f.path).join("\n"), item.diff ?? ""].join("\n");
    case "ui_table":
      return `${item.title}\n${item.markdown}`;
    case "ui_panel":
      return `${item.panel.title}\n${item.panel.body}`;
    case "result_published":
      return [item.title, item.body, ...item.artifacts].join("\n");
    case "notice":
      return `${item.label}\n${item.text}`;
  }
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
      // fall through
    }
  }
  return { display: raw };
}

function firstTokenLatency(ev: SessionEvent) {
  if (ev.kind !== "model_usage") return;
  const p = ev.payload as { purpose?: string; first_token_ms?: number };
  if (p.purpose === "turn" && typeof p.first_token_ms === "number") return p.first_token_ms;
}

export function buildTimelineItems(events: SessionEvent[], cfg: TimelineDetailConfig): TimelineItem[] {
  const raw: TimelineItem[] = [];
  let lastAssistant: Extract<TimelineItem, { kind: "assistant" }> | undefined;
  const startedMap = new Map<string, number>();
  const starts = new Map<string, number>();
  const firstTokens = new Map<string, number>();
  function timing(ev: SessionEvent) {
    const start = starts.get(ev.turn_id);
    const end = Date.parse(ev.at ?? "");
    const first = firstTokens.get(ev.turn_id);
    return [start && end >= start ? `整轮 ${elapsed(end - start)}` : "",
      first != null ? `首个 Token ${first} ms` : ""].filter(Boolean).join(" · ");
  }

  interface PendingTurnChanges {
    turnKey: string;
    turnId: string;
    seq: number;
    sourceSeqs: number[];
    at?: string;
    hasAuthoritative: boolean;
    files: Map<string, ChangedFileEntry>;
    diffs: string[];
  }

  let currentTurnKey = "";
  const pendingRef: { current: PendingTurnChanges | null } = { current: null };

  const ensurePendingChanges = (ev: SessionEvent, authoritative: boolean): PendingTurnChanges => {
    const key = ev.turn_id || currentTurnKey || `seq:${ev.seq}`;
    let cur = pendingRef.current;
    if (!cur || cur.turnKey !== key) {
      cur = {
        turnKey: key,
        turnId: ev.turn_id,
        seq: ev.seq,
        sourceSeqs: [],
        at: ev.at,
        hasAuthoritative: authoritative,
        files: new Map(),
        diffs: [],
      };
      pendingRef.current = cur;
    } else if (authoritative && !cur.hasAuthoritative) {
      cur.files.clear();
      cur.diffs = [];
      cur.hasAuthoritative = true;
    }
    return cur;
  };

  const flushPendingChanges = () => {
    const cur = pendingRef.current;
    if (!cur || cur.files.size === 0) {
      pendingRef.current = null;
      return;
    }
    raw.push({
      kind: "workspace_changed",
      seq: cur.seq,
      sourceSeqs: cur.sourceSeqs,
      turnId: cur.turnId || undefined,
      at: cur.at,
      files: Array.from(cur.files.values()),
      diff: cur.diffs.length > 0 ? cur.diffs.join("\n") : undefined,
    });
    pendingRef.current = null;
  };

  for (const ev of events) {
    const p = (ev.payload ?? {}) as Record<string, unknown>;
    if (ev.kind === "user_message") {
      flushPendingChanges();
      currentTurnKey = ev.turn_id || `seq:${ev.seq}`;
    } else if (ev.turn_id && pendingRef.current && pendingRef.current.turnKey !== ev.turn_id) {
      flushPendingChanges();
      currentTurnKey = ev.turn_id;
    } else if (ev.turn_id && !currentTurnKey) {
      currentTurnKey = ev.turn_id;
    }

    switch (ev.kind) {
      case "turn_started":
        starts.set(ev.turn_id, typeof p.started_at === "number" ? p.started_at : Date.parse(ev.at ?? ""));
        break;
      case "model_usage": {
        const latency = firstTokenLatency(ev);
        if (latency != null && !firstTokens.has(ev.turn_id)) firstTokens.set(ev.turn_id, latency);
        break;
      }
      case "user_message": {
        lastAssistant = undefined;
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
        raw.push({
          kind: "user",
          seq: ev.seq,
          turnId: ev.turn_id,
          text,
          images: imgs,
          origin,
          sender: messageSender(p.from, p.from_name),
          from: typeof p.from === "string" ? p.from : undefined,
          at: ev.at,
        });
        break;
      }
      case "artifact_added": {
        if (p.generated_image === true && typeof p.id === "string" && typeof p.mime === "string" && mediaTypes.image.test(p.mime)) {
          raw.push({ kind: "assistant", seq: ev.seq, turnId: ev.turn_id, text: "", at: ev.at,
            media: [{ kind: "image", artifact: { id: p.id, mime: p.mime } }] });
        }
        break;
      }
      case "model_output": {
        const { text: body, reasoning } = extractAssistantFromModelOutput(ev.payload);
        const text = body.trim() ? body : "";
        const media = assistantMedia(Array.isArray(ev.payload) ? ev.payload : p.output);
        if (text || media.length || (reasoning && cfg.showThinking)) {
          const reply = {
            kind: "assistant" as const,
            seq: ev.seq,
            turnId: ev.turn_id,
            text,
            media,
            reasoning,
            at: ev.at,
          };
          if (text) lastAssistant = reply;
          raw.push(reply);
        }
        break;
      }
      case "turn_finished": {
        const text = typeof p.text === "string" ? p.text : "";
        // Timeline pages can contain only the summary, while subscriptions replay segments.
        const alreadyShown = lastAssistant?.turnId === ev.turn_id &&
          (p.acp === true || lastAssistant.text.trim() === text.trim());
        const duration = timing(ev);
        if (alreadyShown && lastAssistant) {
          lastAssistant.sourceSeqs = [ev.seq];
          lastAssistant.timing = duration;
        } else if (text.trim()) {
          raw.push({ kind: "assistant", seq: ev.seq, turnId: ev.turn_id, text, at: ev.at, timing: duration });
        } else if (duration) {
          raw.push({ kind: "notice", seq: ev.seq, at: ev.at, tone: "ok", label: "已完成", text: duration });
        }
        flushPendingChanges();
        break;
      }
      case "execution_started": {
        if (!cfg.showTools) break;
        const callId = String(p.execution_id ?? p.call_id ?? ev.seq);
        const subagent = parseAcpSubagent(p.subagent);
        const item: ExecPair = {
          kind: "exec",
          seq: ev.seq,
          turnId: ev.turn_id,
          at: ev.at,
          callId,
          tool: String(p.tool ?? p.language ?? "exec"),
          command: String(p.command ?? p.code ?? ""),
          running: true,
          ok: true,
          subagent,
        };
        startedMap.set(callId, raw.length);
        raw.push(item);
        break;
      }
      case "execution_progress": {
        const idx = startedMap.get(String(p.execution_id));
        const item = idx === undefined ? undefined : raw[idx];
        if (item?.kind === "exec" && item.running && typeof p.output === "string") {
          item.output = p.output;
        }
        break;
      }
      case "execution_finished": {
        const callId = String(p.execution_id ?? p.call_id ?? ev.seq);
        const exitCode = typeof p.exit_code === "number" ? p.exit_code : null;
        const parsedOut = parseExecutionOutput(p.output ?? p.result);
        const subagent = parseAcpSubagent(p.subagent);
        const ok =
          p.ok === false ||
          p.timed_out === true ||
          Boolean(p.error) ||
          Boolean(parsedOut.error) ||
          (exitCode !== null && exitCode !== 0)
            ? false
            : true;
        // Record heuristic file-edit targets as fallback when no workspace_changed arrives for this turn.
        if (ok && (!pendingRef.current || !pendingRef.current.hasAuthoritative)) {
          const editedPaths = extractFilePathsFromExecPayload(p);
          if (editedPaths.length > 0) {
            const bucket = ensurePendingChanges(ev, false);
            bucket.seq = ev.seq;
            bucket.at = ev.at ?? bucket.at;
            bucket.sourceSeqs.push(ev.seq);
            for (const filePath of editedPaths) {
              if (!bucket.files.has(filePath)) {
                bucket.files.set(filePath, { path: filePath });
              }
            }
          }
        }
        // Always surface failed executions even if tools are hidden.
        if (!cfg.showTools && ok) break;
        const finished: ExecPair = {
          kind: "exec",
          seq: ev.seq,
          turnId: ev.turn_id,
          at: ev.at,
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
          subagent,
        };
        const existingIdx = startedMap.get(callId);
        if (existingIdx !== undefined && raw[existingIdx]?.kind === "exec") {
          const prev = raw[existingIdx] as ExecPair;
          raw[existingIdx] = {
            ...finished,
            startSeq: prev.startSeq ?? prev.seq,
            command: finished.command || prev.command,
            tool: finished.tool || prev.tool,
            subagent: mergeAcpSubagent(prev.subagent, finished.subagent),
          };
        } else {
          raw.push(finished);
        }
        break;
      }
      case "workspace_changed": {
        const filesRaw = Array.isArray(p.files) ? p.files : [];
        if (filesRaw.length === 0) break;
        const bucket = ensurePendingChanges(ev, true);
        bucket.seq = ev.seq;
        bucket.at = ev.at ?? bucket.at;
        bucket.sourceSeqs.push(ev.seq);
        for (const f of filesRaw) {
          if (typeof f === "string") {
            const clean = normalizeChangedPath(f);
            if (clean && !bucket.files.has(clean)) {
              bucket.files.set(clean, { path: clean });
            }
          } else if (f && typeof f === "object") {
            const obj = f as Record<string, unknown>;
            const clean = normalizeChangedPath(obj.path);
            if (!clean) continue;
            const prev = bucket.files.get(clean);
            const added = typeof obj.added === "number" ? obj.added : undefined;
            const removed = typeof obj.removed === "number" ? obj.removed : undefined;
            const status = typeof obj.status === "string" ? obj.status : prev?.status;
            bucket.files.set(clean, {
              path: clean,
              status,
              added:
                added !== undefined || prev?.added !== undefined
                  ? (prev?.added ?? 0) + (added ?? 0)
                  : undefined,
              removed:
                removed !== undefined || prev?.removed !== undefined
                  ? (prev?.removed ?? 0) + (removed ?? 0)
                  : undefined,
            });
            if (typeof obj.diff === "string" && obj.diff.trim()) {
              bucket.diffs.push(obj.diff);
            }
          }
        }
        if (typeof p.diff === "string" && p.diff.trim()) {
          bucket.diffs.push(p.diff);
        }
        break;
      }
      case "ui_table": {
        const title = String(p.title ?? "表格");
        const cols = Array.isArray(p.columns) ? (p.columns as string[]) : [];
        const rows = Array.isArray(p.rows) ? (p.rows as unknown[][]) : [];
        const header = `| ${cols.join(" | ")} |`;
        const sep = `| ${cols.map(() => "---").join(" | ")} |`;
        const body = rows.map((r) => `| ${r.map((c) => String(c ?? "")).join(" | ")} |`).join("\n");
        raw.push({ kind: "ui_table", seq: ev.seq, at: ev.at, title, code: JSON.stringify({type:"table",title:title || "表格",columns:cols,rows}), markdown: `${header}\n${sep}\n${body}` });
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
            raw[existingIdx] = { ...prev, seq: ev.seq, panel };
          }
        } else {
          raw.push({ kind: "ui_panel", seq: ev.seq, at: ev.at, panel });
        }
        break;
      }
      case "result_published": {
        raw.push({
          kind: "result_published",
          seq: ev.seq,
          at: ev.at,
          title: String(p.title ?? "发布结果"),
          body: String(p.body ?? p.summary ?? ""),
          artifacts: Array.isArray(p.artifacts) ? p.artifacts.map(String) : [],
        });
        break;
      }
      case "todo_updated": {
        if (!cfg.showNotices || !Array.isArray(p.items)) break;
        const lines = p.items.map(({ status, text }) => {
          const mark = status === "done" ? "✓" : status === "in_progress" ? "▶" : "○";
          return mark + " " + text;
        });
        raw.push({
          kind: "notice", seq: ev.seq, at: ev.at, tone: "info",
          label: "计划更新", text: lines.join("\n") || "已清空",
        });
        break;
      }
      case "acp_compaction": {
        const status = String(p.status);
        const labels: Record<string, string> = {
          in_progress: "进行中", completed: "已完成", failed: "失败", cancelled: "已取消",
        };
        raw.push({
          kind: "notice", seq: ev.seq, at: ev.at,
          tone: status === "failed" ? "error" : "info",
          label: "ACP 上下文压缩",
          text: `${labels[status] ?? status} · ${p.id}`,
        });
        break;
      }
      case "agent_report": {
        if (!cfg.showNotices) break;
        raw.push({
          kind: "notice",
          seq: ev.seq,
          at: ev.at,
          tone: "info",
          label: "子代理报告",
          text: String(p.summary ?? p.text ?? JSON.stringify(p)),
        });
        break;
      }
      case "hook_output":
      case "session_notice": {
        const level =
          ev.kind === "session_notice"
            ? String((ev.payload as Record<string, unknown>)?.level ?? "").toLowerCase()
            : "";
        const isError = ev.kind === "session_notice" && level === "error";
        if (!cfg.showNotices && !isError) break;
        const text = String(p.text ?? p.message ?? p.output ?? "");
        if (text) {
          raw.push({
            kind: "notice",
            seq: ev.seq,
            at: ev.at,
            tone: isError ? "error" : level === "warn" || level === "warning" ? "warn" : "info",
            label: ev.kind === "hook_output" ? "Hook 输出" : isError ? "错误通知" : "通知",
            text,
          });
        }
        break;
      }
      case "turn_failed": {
        raw.push({
          kind: "notice",
          seq: ev.seq,
          at: ev.at,
          tone: "error",
          label: "回合失败",
          text: [timing(ev), p.reason ?? p.error ?? p.message ?? "未知错误"].filter(Boolean).join("\n"),
        });
        flushPendingChanges();
        break;
      }
      case "turn_cancelled": {
        const duration = timing(ev);
        if (cfg.showNotices || duration) {
          raw.push({
            kind: "notice",
            seq: ev.seq,
            at: ev.at,
            tone: "warn",
            label: "回合已取消",
            text: [duration, p.reason ?? "已停止当前回合，已完成的工作已保留"].filter(Boolean).join(" · "),
          });
        }
        flushPendingChanges();
        break;
      }
      default:
        break;
    }
  }
  flushPendingChanges();

  // Correlate spawned child subagents (e.g. Codex `spawnAgent` -> `wait` / `sendInput`)
  // so `wait` cards display which child task they belong to and `spawn` cards reflect final state.
  const spawnedByChildId = new Map<string, number>();
  for (let i = 0; i < raw.length; i += 1) {
    const entry = raw[i];
    if (entry.kind !== "exec" || !entry.subagent) continue;
    const sub = entry.subagent;
    if (sub.action === "spawn") {
      for (const child of sub.agents) {
        spawnedByChildId.set(child.id, i);
      }
      continue;
    }
    if (sub.agents.length === 0) continue;
    const inheritSharedFields = sub.agents.length === 1;
    let inheritedPrompt = sub.prompt;
    let inheritedModel = sub.model;
    let inheritedEffort = sub.reasoning_effort;
    for (const child of sub.agents) {
      const spawnIdx = spawnedByChildId.get(child.id);
      if (spawnIdx === undefined) continue;
      const spawnItem = raw[spawnIdx];
      if (!spawnItem || spawnItem.kind !== "exec" || !spawnItem.subagent) continue;
      if (inheritSharedFields) {
        if (!inheritedPrompt && spawnItem.subagent.prompt) {
          inheritedPrompt = spawnItem.subagent.prompt;
        }
        if (!inheritedModel && spawnItem.subagent.model) {
          inheritedModel = spawnItem.subagent.model;
        }
        if (!inheritedEffort && spawnItem.subagent.reasoning_effort) {
          inheritedEffort = spawnItem.subagent.reasoning_effort;
        }
      }
      if (child.status || child.message) {
        const updatedAgents = spawnItem.subagent.agents.map((a) =>
          a.id === child.id
            ? {
                ...a,
                status: child.status ?? a.status,
                message: child.message ?? a.message,
              }
            : a,
        );
        raw[spawnIdx] = {
          ...spawnItem,
          subagent: { ...spawnItem.subagent, agents: updatedAgents },
        };
      }
    }
    if (
      inheritedPrompt !== sub.prompt ||
      inheritedModel !== sub.model ||
      inheritedEffort !== sub.reasoning_effort
    ) {
      raw[i] = {
        ...entry,
        subagent: {
          ...sub,
          prompt: inheritedPrompt,
          model: inheritedModel,
          reasoning_effort: inheritedEffort,
        },
      };
    }
  }

  // Coalesce consecutive successful executions when enabled (keep subagent cards ungrouped).
  const grouped: TimelineItem[] = [];
  if (cfg.groupSuccessTools) {
    for (const item of raw) {
      if (item.kind === "exec" && item.ok && !item.running && !item.subagent) {
        const prev = grouped[grouped.length - 1];
        if (prev && prev.kind === "exec_group") {
          prev.items.push(item);
        } else if (prev && prev.kind === "exec" && prev.ok && !prev.running && !prev.subagent) {
          grouped[grouped.length - 1] = {
            kind: "exec_group",
            seq: prev.seq,
            at: prev.at,
            items: [prev, item],
          };
        } else {
          grouped.push(item);
        }
      } else {
        grouped.push(item);
      }
    }
  } else {
    grouped.push(...raw);
  }

  // Insert natural date separators when the calendar day changes.
  const withDays: TimelineItem[] = [];
  let lastDay: string | null = null;
  const now = new Date();
  for (const item of grouped) {
    const at = "at" in item ? item.at : undefined;
    const day = dateDayKey(at);
    if (day && day !== lastDay) {
      lastDay = day;
      withDays.push({ kind: "day", key: day, label: formatDaySeparator(day, now) });
    }
    withDays.push(item);
  }
  return withDays;
}

const CopyBtn: React.FC<{ text: string; title: string; label?: string }> = ({
  text,
  title,
  label,
}) => {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      onClick={async (e) => {
        e.stopPropagation();
        if (await copyText(text)) {
          setCopied(true);
          setTimeout(() => setCopied(false), 1400);
        }
      }}
      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
      style={{ color: copied ? "var(--ok)" : "var(--text-muted)" }}
      title={title}
    >
      {copied ? <Check size={12} /> : <Copy size={12} />}
      {label && <span>{copied ? "已复制" : label}</span>}
    </button>
  );
};

const SUBAGENT_PROVIDER_LABELS: Record<string, string> = {
  codex: "Codex",
  agy: "AGY",
  claude: "Claude",
  "command-code": "Command Code",
  acp: "ACP",
};

const SUBAGENT_ACTION_LABELS: Record<string, string> = {
  spawn: "派发",
  wait: "等待",
  send: "消息",
  close: "关闭",
  resume: "恢复",
  manage: "管理",
  define: "定义",
  swarm: "Swarm",
};

const SubagentCard: React.FC<{
  item: ExecPair;
  subagent: AcpSubagentInfo;
  expandByDefault: boolean;
  expandedOverride: boolean | undefined;
  onToggle: (defaultExpanded: boolean) => void;
}> = React.memo(({ item, subagent, expandByDefault, expandedOverride, onToggle }) => {
  const defaultExpanded = expandByDefault || !item.ok;
  const showDetails = expandedOverride ?? defaultExpanded;
  const providerLabel = SUBAGENT_PROVIDER_LABELS[subagent.provider] ?? subagent.provider;
  const actionLabel = SUBAGENT_ACTION_LABELS[subagent.action] ?? subagent.action;
  const modelTag = [subagent.model, subagent.reasoning_effort].filter(Boolean).join(" · ");
  const promptPreview = subagent.prompt
    ? subagent.prompt.split("\n")[0]?.trim().slice(0, 120)
    : "";
  const replies = subagent.agents.filter((a) => a.message);
  const firstReply = subagent.agents.length <= 1 ? replies[0]?.message : undefined;
  const copyReplyText =
    subagent.agents.length <= 1
      ? firstReply
      : replies.length > 0
        ? replies.map((a) => `[${a.id.slice(0, 10)}]\n${a.message}`).join("\n\n")
        : undefined;
  const dur =
    item.durationMs !== undefined
      ? item.durationMs >= 1000
        ? `${(item.durationMs / 1000).toFixed(1)}s`
        : `${item.durationMs}ms`
      : "";

  return (
    <div
      className="praxis-timeline-exec group my-1.5 rounded-lg border px-3 py-2 text-xs"
      style={{
        borderColor: item.running
          ? "var(--warn)"
          : item.ok
            ? showDetails ? "var(--border-default)" : "transparent"
            : "var(--danger)",
        background: "var(--bg-surface)",
      }}
    >
      <div className="flex items-center gap-1.5">
        <button
          type="button"
          onClick={() => onToggle(defaultExpanded)}
          aria-expanded={showDetails}
          className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5 text-left"
        >
          {showDetails ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          {item.running ? (
            <Loader2 size={13} className="shrink-0 animate-spin" style={{ color: "var(--warn)" }} />
          ) : item.ok ? (
            <Bot size={13} className="shrink-0" style={{ color: "var(--accent)" }} />
          ) : (
            <AlertTriangle size={13} className="shrink-0" style={{ color: "var(--danger)" }} />
          )}
          <span
            className="rounded px-1.5 py-0.5 text-[length:var(--meta-size)] font-medium"
            style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
          >
            {providerLabel} · {actionLabel}
          </span>
          <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
            {subagent.label}
          </span>
          {modelTag && (
            <span
              className="mono rounded px-1.5 py-0.5 text-[length:var(--meta-size)]"
              style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
            >
              {modelTag}
            </span>
          )}
          {!showDetails && firstReply && (
            <span
              className="mono truncate text-[11px]"
              style={{ color: "var(--ok)" }}
              title={firstReply}
            >
              → {firstReply.split("\n")[0]?.slice(0, 80)}
            </span>
          )}
          {!showDetails && !firstReply && replies.length > 0 && (
            <span
              className="mono truncate text-[11px]"
              style={{ color: "var(--ok)" }}
            >
              → 已返回 {replies.length} 项结果
            </span>
          )}
          {!showDetails && !firstReply && replies.length === 0 && promptPreview && (
            <span
              className="truncate text-[11px]"
              style={{ color: "var(--text-muted)" }}
              title={subagent.prompt}
            >
              {promptPreview}
            </span>
          )}
          <span
            className="tabular ml-auto shrink-0 text-[11px]"
            style={{ color: "var(--text-muted)" }}
            title={formatFullDateTime(item.at)}
          >
            {dur}
            {item.at ? `${dur ? " · " : ""}${formatShortTime(item.at)}` : ""}
          </span>
        </button>
        {(subagent.prompt || copyReplyText || item.output) && (
          <div className="flex shrink-0 items-center opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100">
            <CopyBtn
              text={copyReplyText ?? item.output ?? subagent.prompt ?? ""}
              title="复制子代理内容"
            />
          </div>
        )}
      </div>

      {subagent.agents.length > 0 && (
        <div className="mt-1.5 flex flex-wrap gap-1.5 pl-5">
          {subagent.agents.map((child) => {
            const st = (child.status || "").toLowerCase();
            const isFailed = st === "failed" || st === "error" || st === "errored";
            const isDone = st === "completed" || st === "done";
            const stColor = isFailed
              ? "var(--danger)"
              : isDone
                ? "var(--ok)"
                : "var(--text-muted)";
            return (
              <span
                key={child.id}
                className="mono inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[length:var(--meta-size)]"
                style={{
                  borderColor: "var(--border-subtle)",
                  background: "var(--bg-canvas)",
                  color: "var(--text-secondary)",
                }}
                title={child.id}
              >
                <span>{child.id.slice(0, 10)}</span>
                {child.status && <span style={{ color: stColor }}>· {child.status}</span>}
              </span>
            );
          })}
        </div>
      )}

      {showDetails && (
        <div
          className="mt-2 space-y-2 rounded-md border p-2.5 text-xs"
          style={{
            background: "var(--bg-code)",
            borderColor: "var(--border-subtle)",
          }}
        >
          {subagent.prompt && (
            <div>
              <div
                className="mb-1 text-[length:var(--meta-size)] font-medium"
                style={{ color: "var(--text-muted)" }}
              >
                任务指令
              </div>
              <pre className="m-0 max-h-48 overflow-auto whitespace-pre-wrap break-words font-sans text-xs leading-relaxed">
                {subagent.prompt}
              </pre>
            </div>
          )}
          {subagent.agents.some((a) => a.message) && (
            <div
              className={subagent.prompt ? "border-t pt-2" : undefined}
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <div
                className="mb-1 text-[length:var(--meta-size)] font-medium"
                style={{ color: "var(--text-muted)" }}
              >
                子代理返回
              </div>
              <div className="space-y-1.5">
                {subagent.agents
                  .filter((a) => a.message)
                  .map((a) => (
                    <div key={a.id}>
                      {subagent.agents.length > 1 && (
                        <div
                          className="mono mb-0.5 text-[length:var(--meta-size)]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {a.id.slice(0, 10)}
                          {a.status ? ` · ${a.status}` : ""}
                        </div>
                      )}
                      <pre
                        className="mono m-0 max-h-60 overflow-auto whitespace-pre-wrap break-words text-xs"
                        style={{
                          color:
                            a.status?.toLowerCase() === "failed"
                              ? "var(--danger)"
                              : "var(--text-primary)",
                        }}
                      >
                        {a.message}
                      </pre>
                    </div>
                  ))}
              </div>
            </div>
          )}
          {!subagent.agents.some((a) => a.message) && (item.output || item.error) && (
            <div
              className={subagent.prompt ? "border-t pt-2" : undefined}
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <pre
                className="mono m-0 max-h-60 overflow-auto whitespace-pre-wrap break-words text-xs"
                style={{ color: item.ok ? "var(--text-secondary)" : "var(--danger)" }}
              >
                {item.output ?? item.error}
              </pre>
            </div>
          )}
        </div>
      )}
    </div>
  );
});
SubagentCard.displayName = "SubagentCard";

const ExecCard: React.FC<{
  item: ExecPair;
  sessionId: string;
  expandByDefault: boolean;
  expandedOverride: boolean | undefined;
  onToggle: (defaultExpanded: boolean) => void;
}> = React.memo(({ item, sessionId, expandByDefault, expandedOverride, onToggle }) => {
  const [fullOutput, setFullOutput] = useState<string | null>(null);
  const [loadingOutput, setLoadingOutput] = useState(false);
  const [outputNextOffset, setOutputNextOffset] = useState<number>(0);
  const [hasMoreOutput, setHasMoreOutput] = useState<boolean>(false);

  const defaultExpanded = expandByDefault || !item.ok;
  const showDetails = expandedOverride ?? defaultExpanded;
  const firstLine = (item.command || "").split("\n")[0]?.slice(0, 140) || "(command)";
  const dur =
    item.durationMs !== undefined
      ? item.durationMs >= 1000
        ? `${(item.durationMs / 1000).toFixed(1)}s`
        : `${item.durationMs}ms`
      : "";

  const loadArchivedOutput = async (offset = 0, append = false) => {
    setLoadingOutput(true);
    try {
      const page = await rpc.call("session/callOutput", {
        session_id: sessionId,
        seq: item.seq,
        offset,
        limit: 200,
      });
      const chunk = page.lines.join("\n");
      setFullOutput((prev) => {
        if (!append || prev === null) return chunk;
        if (!chunk) return prev;
        return prev ? `${prev}\n${chunk}` : chunk;
      });
      setOutputNextOffset(page.nextOffset);
      setHasMoreOutput(!page.eof);
    } catch (err) {
      const errText = `加载完整输出失败: ${err instanceof Error ? err.message : String(err)}`;
      setFullOutput((prev) => (append && prev ? `${prev}\n${errText}` : errText));
      setHasMoreOutput(false);
    } finally {
      setLoadingOutput(false);
    }
  };

  return (
    <div
      className="praxis-timeline-exec group my-1 rounded-md border-l-2 pl-3"
      style={{
        borderColor: item.running ? "var(--warn)" : item.ok ? (showDetails ? "var(--accent-border)" : "transparent") : "var(--danger)",
        background: "var(--bg-surface)",
      }}
    >
      <div className="flex items-center gap-1.5">
        <button
          type="button"
          onClick={() => onToggle(defaultExpanded)}
          aria-expanded={showDetails}
          className="flex min-w-0 flex-1 items-center gap-2 rounded py-1 text-left text-xs hover:bg-[var(--bg-hover)]"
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
          <span
            className="tabular ml-auto shrink-0"
            style={{ color: "var(--text-muted)" }}
            title={formatFullDateTime(item.at)}
          >
            {!item.ok && item.exitCode !== null && item.exitCode !== undefined
              ? `exit ${item.exitCode} `
              : ""}
            {dur}
            {item.at ? ` · ${formatShortTime(item.at)}` : ""}
          </span>
        </button>
        <div className="flex shrink-0 items-center opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100">
          {item.command && <CopyBtn text={item.command} title="复制命令" />}
          {(fullOutput ?? item.output) && (
            <span className={showDetails ? "inline-flex" : "hidden sm:inline-flex"}>
              <CopyBtn text={fullOutput ?? item.output ?? ""} title="复制输出" label="输出" />
            </span>
          )}
        </div>
      </div>

      {showDetails && (
        <div
          className="mt-1 space-y-2 rounded-md border p-2.5 text-xs"
          style={{
            background: "var(--bg-code)",
            borderColor: "var(--border-subtle)",
          }}
        >
          {item.command && (
            <pre className="mono m-0 max-h-[12dvh] sm:max-h-60 overflow-auto whitespace-pre-wrap break-all text-xs">
              {item.command}
            </pre>
          )}
          {(fullOutput ?? item.output ?? item.error) && (
            <div className="border-t pt-2" style={{ borderColor: "var(--border-subtle)" }}>
              <pre
                className="mono m-0 max-h-[20dvh] sm:max-h-80 overflow-auto whitespace-pre-wrap break-all text-xs"
                style={{ color: item.ok ? "var(--text-secondary)" : "var(--danger)" }}
              >
                {fullOutput ?? item.output ?? item.error}
              </pre>
            </div>
          )}
          {((fullOutput === null && (item.truncated || (item.outputId && !item.output && !item.error))) ||
            hasMoreOutput) && (
            <button
              type="button"
              disabled={loadingOutput}
              onClick={() =>
                void loadArchivedOutput(
                  fullOutput === null ? 0 : outputNextOffset,
                  fullOutput !== null,
                )
              }
              className="rounded border px-2 py-0.5 text-xs hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
            >
              {loadingOutput
                ? "读取中..."
                : fullOutput === null
                  ? "加载完整输出 (session/callOutput)"
                  : "继续加载更多输出"}
            </button>
          )}
        </div>
      )}
    </div>
  );
});
ExecCard.displayName = "ExecCard";

const TurnFilesSummaryCard: React.FC<{
  id: string;
  files: ChangedFileEntry[];
  diff?: string;
  showInlineDiffByDefault: boolean;
  ringStyle?: React.CSSProperties;
  onOpenFile: (relPath: string) => void;
  onOpenDiff: () => void;
}> = React.memo(
  ({ id, files, diff, showInlineDiffByDefault, ringStyle, onOpenFile, onOpenDiff }) => {
    const [showAllFiles, setShowAllFiles] = useState(false);
    const [inlineDiffOpen, setInlineDiffOpen] = useState(false);

    const added = files.reduce((a, f) => a + (f.added ?? 0), 0);
    const removed = files.reduce((a, f) => a + (f.removed ?? 0), 0);

    // Detect duplicate basenames so we display parent/basename only when needed.
    const basenameCounts = useMemo(() => {
      const counts = new Map<string, number>();
      for (const f of files) {
        const base = f.path.split("/").pop() || f.path;
        counts.set(base, (counts.get(base) ?? 0) + 1);
      }
      return counts;
    }, [files]);

    const visibleFiles = showAllFiles ? files : files.slice(0, 12);
    const hiddenCount = files.length - visibleFiles.length;
    const showDiffBody = Boolean(diff) && (showInlineDiffByDefault || inlineDiffOpen);

    return (
      <div
        id={id}
        className="rounded-lg border px-3 py-2 text-xs"
        style={{
          ...ringStyle,
          borderColor: "var(--border-subtle)",
          background: "var(--bg-surface)",
        }}
      >
        <div className="flex flex-wrap items-center gap-2">
          <FileDiff size={13} style={{ color: "var(--signal)" }} />
          <span className="font-medium" style={{ color: "var(--text-primary)" }}>
            本次变更了 <span className="tabular">{files.length}</span> 个文件
          </span>
          {(added > 0 || removed > 0) && (
            <span className="mono tabular text-[11px]">
              <span style={{ color: "var(--ok)" }}>+{added}</span>{" "}
              <span style={{ color: "var(--danger)" }}>-{removed}</span>
            </span>
          )}
          <div className="ml-auto flex items-center gap-1">
            {diff && !showInlineDiffByDefault && (
              <button
                type="button"
                onClick={() => setInlineDiffOpen((v) => !v)}
                className="rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-secondary)" }}
              >
                {inlineDiffOpen ? "收起内联" : "内联预览"}
              </button>
            )}
            <button
              type="button"
              onClick={onOpenDiff}
              className="rounded px-1.5 py-0.5 font-medium hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--accent)" }}
            >
              查看 Diff
            </button>
          </div>
        </div>
        {visibleFiles.length > 0 && (
          <div className="mt-1.5 flex flex-wrap gap-1.5">
            {visibleFiles.map((f) => {
              const parts = f.path.split("/");
              const base = parts[parts.length - 1] || f.path;
              const chipLabel =
                (basenameCounts.get(base) ?? 0) > 1 && parts.length > 1
                  ? `${parts[parts.length - 2]}/${base}`
                  : base;
              const statusBadge =
                f.status === "added"
                  ? { ch: "A", color: "var(--ok)" }
                  : f.status === "deleted"
                    ? { ch: "D", color: "var(--danger)" }
                    : f.status === "modified"
                      ? { ch: "M", color: "var(--accent)" }
                      : null;
              return (
                <button
                  key={f.path}
                  type="button"
                  onClick={() => onOpenFile(f.path)}
                  title={f.path}
                  className="mono inline-flex max-w-[260px] items-center gap-1 rounded-md border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: "var(--border-subtle)",
                    background: "var(--bg-canvas)",
                    color: "var(--text-secondary)",
                  }}
                >
                  {statusBadge && (
                    <span
                      className="shrink-0 text-[length:var(--meta-size)] font-semibold"
                      style={{ color: statusBadge.color }}
                    >
                      {statusBadge.ch}
                    </span>
                  )}
                  <span className="truncate">{chipLabel}</span>
                  {((f.added ?? 0) > 0 || (f.removed ?? 0) > 0) && (
                    <span className="tabular shrink-0 text-[length:var(--meta-size)]">
                      {(f.added ?? 0) > 0 && (
                        <span style={{ color: "var(--ok)" }}>+{f.added}</span>
                      )}
                      {(f.removed ?? 0) > 0 && (
                        <span className="ml-0.5" style={{ color: "var(--danger)" }}>
                          -{f.removed}
                        </span>
                      )}
                    </span>
                  )}
                </button>
              );
            })}
            {hiddenCount > 0 && (
              <button
                type="button"
                onClick={() => setShowAllFiles(true)}
                className="tabular rounded-md border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                style={{
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-muted)",
                }}
              >
                +{hiddenCount} 更多
              </button>
            )}
          </div>
        )}
        {showDiffBody && diff && (
          <div className="mt-2">
            <DiffViewer diff={diff} maxHeight="280px" />
          </div>
        )}
      </div>
    );
  },
);
TurnFilesSummaryCard.displayName = "TurnFilesSummaryCard";

async function restoreForkDraft(source: string, result: SessionForkResult) {
  const { draft, session_id: target } = result;
  if (!draft) return;
  const { setDraftText, addDraftImage, pushToast } = useAppStore.getState();
  setDraftText(target, draft.content);
  for (const image of draft.images ?? []) {
    try {
      const blob = await rpc.call("session/blob", { session_id: source, sha256: image.sha256 });
      addDraftImage(target, { ...blob, name: image.name, previewUrl: `data:${blob.mime};base64,${blob.data}` });
    } catch (error) {
      pushToast("warn", `会话已创建，图片未恢复：${image.name ?? image.sha256.slice(0, 8)} · ${String(error)}`);
    }
  }
}

export function ExportChatButton({ sessionId, menuItem }: { sessionId: string; menuItem?: boolean }) {
  const [saving, setSaving] = useState(false);
  const title = "导出整个会话为 Markdown";
  async function save() {
    setSaving(true);
    const { pushToast } = useAppStore.getState();
    try {
      const messages = await readChatMessages(async (after, limit) =>
        (await rpc.call("session/history", { session_id: sessionId, after, limit })).events,
      );
      if (!messages.length) {
        pushToast("warn", "暂无可导出的对话正文");
        return;
      }
      downloadChat(sessionId, messages);
    } catch (error) {
      pushToast("error", error instanceof Error ? error.message : String(error));
    } finally {
      setSaving(false);
    }
  }
  return (
    <button type="button" title={title} aria-label={title} disabled={saving} onClick={save}
      className={menuItem ? "flex w-full items-center gap-2 rounded-lg px-2.5 py-2 hover:bg-[var(--bg-hover)]" : "inline-flex h-6 items-center justify-center gap-1 rounded-md px-1.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"}>
      {saving ? <Loader2 size={13} className="animate-spin" /> : <Download size={13} />}
      <span className={menuItem ? undefined : "hidden lg:inline"}>{saving ? "导出中…" : "导出 Markdown"}</span>
    </button>
  );
}

function TurnSuggestions({ sessionId, workspace, seq, answer, memory, forum }: {
  sessionId: string; workspace: string; seq: number; answer: string; memory: boolean; forum: boolean;
}) {
  const dismissed = useAppStore(s => s.dismissedSuggestions[sessionId]);
  if (dismissed === seq || (!memory && !forum)) return null;
  function dismiss() {
    useAppStore.setState(s => ({ dismissedSuggestions: { ...s.dismissedSuggestions, [sessionId]: seq } }));
  }
  return (
    <div className="mt-3 flex flex-wrap items-center gap-1 text-xs text-[var(--text-muted)] [&_button]:rounded-md [&_button]:px-2 [&_button]:py-1.5 [&_button:hover]:bg-[var(--bg-hover)]">
      <Sparkles size={13} /> <span>留给下次使用</span>
      {memory && <button type="button" className="text-[var(--accent)]" onClick={() => {
        window.dispatchEvent(new CustomEvent("praxis:trigger-memory-digest", { detail: { sessionId, workspace } }));
      }}>预览会话记忆</button>}
      {forum && <button type="button" className="text-[var(--accent)]" onClick={() => {
        useAppStore.setState({ forumDraft: { body: answer, workspace }, viewMode: "forum", panelOverlay: null, activeTerminalTabId: null });
      }}>起草论坛帖</button>}
      <button type="button" aria-label="关闭本轮建议" onClick={dismiss}><X size={13} /></button>
    </div>
  );
}

interface TimelineRowProps {
  exportSelected: boolean;
  exportSelecting: boolean;
  onSelectExport: (message: ChatMessage) => void;
  item: TimelineItem;
  sessionId: string;
  workspace: string;
  isAcp?: boolean;
  detailConfig: TimelineDetailConfig;
  expandedCalls: Record<string, boolean>;
  expandedGroups: Record<number, boolean>;
  isHighlighted: boolean;
  isSearchMatch: boolean;
  isSearchActiveMatch: boolean;
  onToggleCall: (key: string, defaultExpanded?: boolean) => void;
  onToggleGroup: (seq: number) => void;
  onOpenLightbox: (url: string) => void;
  onOpenFile: (relPath: string, line?: number | null) => void;
  onOpenDiff: () => void;
  onOpenJobs: () => void;
  onTriggerPanel: (panel: UiPanelInfo, actionName: string, label: string) => void;
  onForkAt: (turnId: string, boundary: "before" | "after") => void;
  onReuseUserText: (text: string) => void;
  onPinSeq: (seq: number) => void;
  onFoldSeq: (seq: number) => void;
  onAskBtwAbout: (snippet: string) => void;
  onVerifyMessage: (text: string) => void;
  onFavoriteMessage: (seq: number, answer: string) => void;
  onOpenFavoritePost: (postId: string, replyId: string) => void;
  onMenu: (event: React.MouseEvent, message: Message, checkpoint?: boolean) => void;
  favoritedTarget?: { postId: string; replyId: string };
  favoriteBusy?: boolean;
  execCount?: number;
  suggestions?: { memory: boolean; forum: boolean };
  showCheckpoint?: boolean;
  canRevert?: boolean;
}

const TimelineRow: React.FC<TimelineRowProps> = React.memo(
  ({
    item,
    sessionId,
    workspace,
    isAcp = false,
    detailConfig,
    expandedCalls,
    expandedGroups,
    isHighlighted,
    isSearchMatch,
    isSearchActiveMatch,
    onToggleCall,
    onToggleGroup,
    onOpenLightbox,
    onOpenFile,
    onOpenDiff,
    onOpenJobs,
    onTriggerPanel,
    onForkAt,
    onReuseUserText,
    onPinSeq,
    onFoldSeq,
    onAskBtwAbout,
    onVerifyMessage,
    exportSelected,
    exportSelecting,
    onSelectExport,
    onFavoriteMessage,
    onOpenFavoritePost,
    onMenu,
    favoritedTarget,
    favoriteBusy = false,
    execCount = 0,
    suggestions,
    showCheckpoint = false,
    canRevert = false,
  }) => {
    const ringStyle = isSearchActiveMatch
      ? { boxShadow: "0 0 0 2px var(--signal)", borderRadius: "6px" }
      : isHighlighted
        ? { boxShadow: "0 0 0 2px var(--accent)", borderRadius: "6px" }
        : isSearchMatch
          ? { boxShadow: "0 0 0 1px var(--signal-border)", borderRadius: "6px" }
          : undefined;

    if (item.kind === "day") {
      return (
        <div className="my-3 flex items-center gap-3 text-[11px]" style={{ color: "var(--text-muted)" }}>
          <div className="h-px flex-1" style={{ background: "var(--border-subtle)" }} />
          <span className="shrink-0 font-medium">{item.label}</span>
          <div className="h-px flex-1" style={{ background: "var(--border-subtle)" }} />
        </div>
      );
    }

    const contextMenu = (event: React.MouseEvent) => {
      const selection = window.getSelection();
      if (selection && !selection.isCollapsed &&
          (!event.currentTarget.contains(selection.anchorNode) || !event.currentTarget.contains(selection.focusNode))) return;
      event.preventDefault();
      if (item.kind === "user" || item.kind === "assistant") onMenu(event, item);
    };
    const exportActions = item.kind === "user" || item.kind === "assistant" ? (
      <div className={`flex items-center gap-1 ${exportSelecting ? "" : "opacity-0 group-hover:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100"}`}>
        <button type="button" aria-label="更多消息操作" onMouseDown={(event) => event.preventDefault()} className="rounded px-1 hover:bg-[var(--bg-hover)]"
          onClick={(event) => onMenu(event, item)}>•••</button>
        <button type="button" title="导出此消息为 Markdown" aria-label="导出此消息为 Markdown"
          className="message-export rounded p-1 hover:bg-[var(--bg-hover)]" onClick={() => downloadChat(sessionId, [item], true)}>
          <Download size={13} />
        </button>
        <input type="checkbox" title="多选导出 Markdown" aria-label="多选导出 Markdown"
          checked={exportSelected} onChange={() => onSelectExport(item)}
          className={`${exportSelecting ? "" : "message-export"} mr-1 cursor-pointer accent-[var(--accent)]`} />
      </div>
    ) : null;

    if (item.kind === "user") {
      const shortTime = formatShortTime(item.at);
      const fullTime = formatFullDateTime(item.at);
      return (
        <div
          id={`seq-${sessionId}-${item.seq}`}
          onContextMenu={contextMenu}
          style={ringStyle}
          className="praxis-timeline-card user-turn group"
        >
          <div className="praxis-answer-header mb-1 flex items-center justify-between gap-2 text-xs">
            <div className="flex min-w-0 flex-1 items-center gap-2">
              <span className="truncate font-semibold" title={item.from} style={item.sender ? { color: "var(--signal)" } : undefined}>
                {item.sender ?? (item.origin ? `你 · ${item.origin}` : "你")}
              </span>
              {shortTime && (
                <time
                  dateTime={item.at}
                  title={fullTime}
                  className="tabular shrink-0 text-[length:var(--meta-size)]"
                  style={{ color: "var(--text-muted)" }}
                >
                  {shortTime}
                </time>
              )}
            </div>
            <div className="praxis-answer-actions flex shrink-0 items-center gap-0.5">
              {exportActions}
              <div className="flex items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100">
                <CopyBtn text={item.text} title="复制提问" />
                <div className="message-shortcuts contents">
                  <button
                    type="button"
                    onClick={() => onReuseUserText(item.text)}
                    className="rounded p-1 hover:bg-[var(--bg-hover)]"
                    style={{ color: "var(--text-muted)" }}
                    title="载入输入框重新编辑发送"
                  >
                    <Pencil size={12} />
                  </button>
                  <button
                    type="button"
                    onClick={() => onPinSeq(item.seq)}
                    className="rounded p-1 hover:bg-[var(--bg-hover)]"
                    style={{ color: "var(--text-muted)" }}
                    title="置顶消息 (/pin)"
                  >
                    <Pin size={12} />
                  </button>
                  <button
                    type="button"
                    onClick={() => onFoldSeq(item.seq)}
                    className="rounded p-1 hover:bg-[var(--bg-hover)]"
                    style={{ color: "var(--text-muted)" }}
                    title="折叠至此消息 (/fold)"
                  >
                    <FoldVertical size={12} />
                  </button>
                  {!isAcp && item.turnId && (
                    <button
                      type="button"
                      onClick={() => onForkAt(item.turnId, "before")}
                      className="rounded p-1 hover:bg-[var(--bg-hover)]"
                      style={{ color: "var(--text-muted)" }}
                      title="从此回合之前分叉新会话"
                    >
                      <GitFork size={12} />
                    </button>
                  )}
                </div>
              </div>
              <span className="message-seq mono tabular ml-1 text-[length:var(--meta-size)] text-[var(--text-muted)]">
                #{item.seq}
              </span>
            </div>
          </div>
          {(() => {
            const { body, attachments } = parseUserAttachments(item.text);
            return (
              <>
                {body && (hasChatMath(body) ? (
                  <RichMarkdown content={body} workspace={workspace} onOpenWorkspaceLink={onOpenFile} />
                ) : (
                  <div className="praxis-chat-text whitespace-pre-wrap break-words">{body}</div>
                ))}
                {attachments.length > 0 && (
                  <div className={`${body ? "mt-2 " : ""}flex flex-wrap gap-1.5`}>
                    {attachments.map((att, idx) => (
                      <div
                        key={`${att.path}-${idx}`}
                        className="inline-flex max-w-full items-center overflow-hidden rounded-md border text-xs"
                        style={{
                          borderColor: "var(--border-default)",
                          background: "var(--bg-canvas)",
                          color: "var(--text-primary)",
                        }}
                      >
                        <button
                          type="button"
                          {...fileDrag(workspace, att.path, att.name)}
                          onClick={() => onOpenFile(att.path)}
                          className="inline-flex min-w-0 items-center gap-1.5 px-2 py-1 text-left hover:bg-[var(--bg-hover)]"
                          title={`打开 ${att.path}`}
                        >
                          <Paperclip
                            size={12}
                            className="shrink-0"
                            style={{ color: "var(--accent)" }}
                          />
                          <span className="truncate font-medium">{att.name}</span>
                          <span
                            className="tabular shrink-0 text-[length:var(--meta-size)]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {att.size}
                          </span>
                        </button>
                        <a
                          href={rawWorkspaceFileUrl(workspace, att.path, true)}
                          download={att.name}
                          {...fileDrag(workspace, att.path, att.name)}
                          className="inline-flex shrink-0 items-center justify-center border-l px-1.5 py-1 hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor: "var(--border-subtle)",
                            color: "var(--text-secondary)",
                          }}
                          title={`下载 ${att.name}`}
                          aria-label={`下载 ${att.name}`}
                        >
                          <Download size={12} />
                        </a>
                      </div>
                    ))}
                  </div>
                )}
              </>
            );
          })()}
          {item.images.length > 0 && (
            <div className="mt-2 flex flex-wrap gap-2">
              {item.images.map((img, i) => {
                const url = blobImageUrl(sessionId, img.sha256);
                return (
                  <button
                    key={`${img.sha256}-${i}`}
                    type="button"
                    onClick={() => onOpenLightbox(url)}
                    className="overflow-hidden rounded border hover:opacity-90"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    <img
                      src={url}
                      {...downloadDragProps(url, img.name || `image-${i + 1}.png`)}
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
      const showReasoning = Boolean(item.reasoning) && detailConfig.showThinking;
      const shortTime = formatShortTime(item.at);
      const fullTime = formatFullDateTime(item.at);
      return (
        <div
          id={`seq-${sessionId}-${item.seq}`}
          onContextMenu={contextMenu}
          style={ringStyle}
          className="praxis-timeline-card assistant-turn group"
        >
          <div className="praxis-answer-header mb-1 flex items-center justify-between gap-2 text-xs">
            <div className="flex min-w-0 flex-1 items-center gap-2">
              <HankoMark size={19} className="shrink-0" />
              <span className="truncate font-semibold">
                Praxis
              </span>
              {shortTime && (
                <time
                  dateTime={item.at}
                  title={fullTime}
                  className="tabular shrink-0 text-[length:var(--meta-size)]"
                  style={{ color: "var(--text-muted)" }}
                >
                  {shortTime}
                </time>
              )}
            </div>
            <div className="praxis-answer-actions flex shrink-0 items-center gap-0.5">
              {exportActions}
              <div className="flex items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100">
                {item.text && <CopyBtn text={item.text} title="复制 Markdown 回复" label="复制" />}
                <div className="message-shortcuts contents">
                  {!isAcp && item.text && (
                    <button
                      type="button"
                      onClick={() => onVerifyMessage(item.text)}
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{ color: "var(--ok)" }}
                      title="只读核验本回复引用的路径、符号、命令与 URL (BTW)"
                    >
                      <ShieldCheck size={12} />
                      <span>核验</span>
                    </button>
                  )}
                  {item.text && (
                    <button
                      type="button"
                      onClick={() =>
                        window.dispatchEvent(
                          new CustomEvent("praxis:open-send-im", {
                            detail: { title: `Praxis 回复 #${item.seq}`, text: item.text },
                          }),
                        )
                      }
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{ color: "var(--text-muted)" }}
                      title="推送到飞书 / IM / 论坛"
                    >
                      <Share2 size={12} />
                      <span>推送</span>
                    </button>
                  )}
                  {!isAcp && item.turnId && (
                    <button
                      type="button"
                      onClick={() => onForkAt(item.turnId, "after")}
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{ color: "var(--text-muted)" }}
                      title="从此处之后分叉新会话"
                    >
                      <GitFork size={12} />
                      <span>分叉</span>
                    </button>
                  )}
                  {item.text && !favoritedTarget && (
                    <button
                      type="button"
                      disabled={favoriteBusy}
                      onClick={() => onFavoriteMessage(item.seq, item.text)}
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                      style={{ color: "var(--text-muted)" }}
                      title="收藏此回答到工作区论坛帖"
                    >
                      {favoriteBusy ? (
                        <Loader2 size={12} className="animate-spin" />
                      ) : (
                        <Star size={12} />
                      )}
                      <span>收藏</span>
                    </button>
                  )}
                  {item.text && (
                    <button
                      type="button"
                      onClick={() => onAskBtwAbout(item.text.slice(0, 240))}
                      className="rounded p-1 hover:bg-[var(--bg-hover)]"
                      style={{ color: "var(--text-muted)" }}
                      title="在 BTW 旁路中针对此答复追问"
                    >
                      <MessageSquarePlus size={12} />
                    </button>
                  )}
                </div>
              </div>
              {favoritedTarget && (
                <button
                  type="button"
                  onClick={() =>
                    onOpenFavoritePost(favoritedTarget.postId, favoritedTarget.replyId)
                  }
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                  style={{ color: "var(--signal)" }}
                  title="已收藏到工作区论坛帖，点击查看"
                >
                  <Star size={12} fill="currentColor" />
                  <span>已收藏</span>
                </button>
              )}
              <span className="message-seq mono tabular ml-1 text-[length:var(--meta-size)] text-[var(--text-muted)]">
                #{item.seq}
              </span>
            </div>
          </div>
          {item.timing && <div className="mb-1 text-xs tabular text-[var(--text-secondary)]">已完成 · {item.timing}</div>}
          {showReasoning && (
            <details
              open={detailConfig.expandThinking}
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
              <div className="mt-1.5 whitespace-pre-wrap break-words leading-relaxed">{item.reasoning}</div>
            </details>
          )}
          {item.text && (
            <div data-commentable-message={item.seq} data-message-seq={item.seq}>
              <RichMarkdown
                content={item.text}
                onAppendReply={onReuseUserText}
                workspace={workspace}
                onOpenWorkspaceLink={onOpenFile}
              />
            </div>
          )}
          {item.media?.map((media, index) => (
            <TimelineMedia key={`${sessionId}-${item.seq}-${index}`} sessionId={sessionId}
              media={media} onOpenLightbox={onOpenLightbox} />
          ))}
          {suggestions && item.text && <TurnSuggestions {...suggestions} sessionId={sessionId}
            workspace={workspace} seq={item.seq} answer={item.text} />}
          {showCheckpoint && execCount > 0 && (
            <div className="mt-2 flex flex-wrap items-center gap-1 text-[length:var(--meta-size)] text-[var(--text-muted)]">
              <CheckCircle2 size={13} />
              <span className="tabular font-medium">检查点 · {execCount} 次工具调用</span>
              <span className="h-3 w-px" style={{ background: "var(--border-subtle)" }} />
              <button
                type="button"
                onClick={() =>
                  window.dispatchEvent(
                    new CustomEvent("praxis:open-turn-diff", {
                      detail: { turnId: item.turnId || undefined, sessionId },
                    }),
                  )
                }
                className="inline-flex min-h-7 items-center gap-1 rounded px-1.5 text-[var(--accent)] hover:bg-[var(--bg-hover)]"
                title="在右侧工作台查看本轮 Diff"
              >
                <FileDiff size={11} />
                <span>查看 Diff</span>
              </button>
              {(canRevert || (!isAcp && item.turnId)) && (
                <button type="button" className="grid size-7 place-items-center rounded hover:bg-[var(--bg-hover)]"
                  aria-label="检查点操作" aria-haspopup="dialog" onClick={(event) => onMenu(event, item, true)}>
                  <MoreHorizontal size={16} />
                </button>
              )}
            </div>
          )}
        </div>
      );
    }

    if (item.kind === "exec") {
      const key = `${item.startSeq ?? item.seq}:${item.callId}`;
      return (
        <div id={`seq-${sessionId}-${item.seq}`} style={ringStyle}>
          {item.subagent ? (
            <SubagentCard
              item={item}
              subagent={item.subagent}
              expandByDefault={detailConfig.expandToolDetails}
              expandedOverride={expandedCalls[key]}
              onToggle={(defaultExpanded) => onToggleCall(key, defaultExpanded)}
            />
          ) : (
            <ExecCard
              item={item}
              sessionId={sessionId}
              expandByDefault={detailConfig.expandToolDetails}
              expandedOverride={expandedCalls[key]}
              onToggle={(defaultExpanded) => onToggleCall(key, defaultExpanded)}
            />
          )}
        </div>
      );
    }

    if (item.kind === "exec_group") {
      const isOpen = Boolean(expandedGroups[item.seq]);
      const totalMs = item.items.reduce((acc, x) => acc + (x.durationMs ?? 0), 0);
      const last = item.items[item.items.length - 1];
      return (
        <div id={`seq-${sessionId}-${item.seq}`} style={ringStyle} className="my-1">
          <button
            type="button"
            onClick={() => onToggleGroup(item.seq)}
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
            <span
              className="tabular ml-auto"
              style={{ color: "var(--text-muted)" }}
              title={formatFullDateTime(item.at)}
            >
              {totalMs >= 1000 ? `${(totalMs / 1000).toFixed(1)}s` : `${totalMs}ms`}
              {item.at ? ` · ${formatShortTime(item.at)}` : ""}
            </span>
          </button>
          {isOpen && (
            <div className="mt-1 pl-2">
              {item.items.map((sub) => {
                const key = `${sub.startSeq ?? sub.seq}:${sub.callId}`;
                return (
                  <ExecCard
                    key={key}
                    item={sub}
                    sessionId={sessionId}
                    expandByDefault={detailConfig.expandToolDetails}
                    expandedOverride={expandedCalls[key]}
                    onToggle={(defaultExpanded) => onToggleCall(key, defaultExpanded)}
                  />
                );
              })}
            </div>
          )}
        </div>
      );
    }

    if (item.kind === "workspace_changed") {
      return (
        <TurnFilesSummaryCard
          id={`seq-${sessionId}-${item.seq}`}
          files={item.files}
          diff={item.diff}
          showInlineDiffByDefault={detailConfig.showInlineDiff}
          ringStyle={ringStyle}
          onOpenFile={onOpenFile}
          onOpenDiff={onOpenDiff}
        />
      );
    }

    if (item.kind === "ui_table") {
      const fallback = <RichMarkdown content={item.markdown} workspace={workspace} onOpenWorkspaceLink={onOpenFile} />;
      return (
        <div id={`seq-${sessionId}-${item.seq}`} style={ringStyle}>
          <React.Suspense fallback={fallback}>
            <InteractiveReply code={item.code} onAppend={onReuseUserText} fallback={fallback} />
          </React.Suspense>
        </div>
      );
    }

    if (item.kind === "ui_panel") {
      const p = item.panel;
      return (
        <div
          id={`seq-${sessionId}-${item.seq}`}
          className="rounded-md border p-3"
          style={{
            ...ringStyle,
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
          <RichMarkdown content={p.body} workspace={workspace} onAppendReply={onReuseUserText} onOpenWorkspaceLink={onOpenFile} />
          {p.actions && p.actions.length > 0 && (
            <div className="mt-2.5 flex flex-wrap gap-1.5">
              {p.actions.map((act) => (
                <button
                  key={act.name}
                  type="button"
                  onClick={() => onTriggerPanel(p, act.name, act.label)}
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
          id={`seq-${sessionId}-${item.seq}`}
          className="rounded-md border p-3"
          style={{
            ...ringStyle,
            borderColor: "var(--ok)",
            background: "var(--ok-soft)",
          }}
        >
          <div
            className="mb-1 flex items-center gap-1.5 text-xs font-semibold"
            style={{ color: "var(--ok)" }}
          >
            <Sparkles size={13} />
            <span>{item.title}</span>
          </div>
          <RichMarkdown content={item.body} workspace={workspace} onAppendReply={onReuseUserText} onOpenWorkspaceLink={onOpenFile} />
          {item.artifacts.length > 0 && (
            <div className="mt-2 flex flex-wrap gap-1.5 text-xs">
              {item.artifacts.map((a) => (
                <button
                  key={a}
                  type="button"
                  onClick={onOpenJobs}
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

    const toneColor =
      item.tone === "error"
        ? "var(--danger)"
        : item.tone === "warn"
          ? "var(--warn)"
          : "var(--text-secondary)";
    if (item.tone === "error") {
      const noticeKey = `notice:${item.seq}`;
      const isExpanded = expandedCalls[noticeKey] ?? true;
      const preview = item.text.split("\n")[0]?.slice(0, 140) || "";
      return (
        <div
          id={`seq-${sessionId}-${item.seq}`}
          style={{
            ...ringStyle,
            borderColor: "var(--danger)",
            background: "var(--danger-soft)",
          }}
          className="group rounded-md border px-2.5 py-1.5 text-xs"
        >
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => onToggleCall(noticeKey, true)}
              aria-expanded={isExpanded}
              className="flex min-w-0 flex-1 items-center gap-1.5 rounded py-0.5 text-left hover:bg-[var(--bg-hover)]"
            >
              {isExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
              <AlertTriangle size={13} className="shrink-0" style={{ color: "var(--danger)" }} />
              <span className="shrink-0 font-semibold" style={{ color: toneColor }}>
                {item.label}
              </span>
              {!isExpanded && preview && (
                <span className="truncate" style={{ color: "var(--text-secondary)" }}>
                  {preview}
                </span>
              )}
              {item.at && (
                <span
                  className="tabular ml-auto shrink-0 text-[11px]"
                  style={{ color: "var(--text-muted)" }}
                  title={formatFullDateTime(item.at)}
                >
                  {formatShortTime(item.at)}
                </span>
              )}
            </button>
            <div className="shrink-0 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100">
              <CopyBtn text={item.text} title="复制错误内容" />
            </div>
          </div>
          {isExpanded && (
            <div
              className="mt-1.5 whitespace-pre-wrap break-words border-t pt-1.5"
              style={{ borderColor: "var(--border-subtle)", color: "var(--text-primary)" }}
            >
              {item.text}
            </div>
          )}
        </div>
      );
    }
    return (
      <div
        id={`seq-${sessionId}-${item.seq}`}
        style={{
          ...ringStyle,
          borderColor: "var(--border-subtle)",
          background: "var(--bg-surface)",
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
  },
);
TimelineRow.displayName = "TimelineRow";

const EMPTY_EVENTS: SessionEvent[] = [];
const EMPTY_EXPANDED_CALLS: Record<string, boolean> = {};

function latestSubagent(items: TimelineItem[], turnId: string | null) {
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item.kind !== "exec" || item.turnId !== turnId || !item.subagent) continue;
    const { action, label, agents, provider } = item.subagent;
    if (!item.ok) return;
    if (item.running && action === "wait") {
      return { text: "正在等待 · " + label, at: item.at };
    }
    // AGY finishes the dispatch call before the child reports back.
    if (action === "spawn" && provider === "agy" && !item.running) {
      if (agents.some((a) => a.message || a.status)) return;
      return { text: "最近派发 · " + label, at: item.at };
    }
    return;
  }
}

const StreamingTurnTail: React.FC<{
  firstTokenMs?: number;
  subtask?: ReturnType<typeof latestSubagent>;
  sessionId: string;
  workspace: string;
  showThinking: boolean;
  expandThinking: boolean;
}> = React.memo(({ sessionId, workspace, showThinking, expandThinking, subtask, firstTokenMs }) => {
  const connection = useAppStore(s => s.connectionState);
  const { busy, progress, streamText, streamReasoning, streamToolStarted } = useAppStore(
    useShallow((s) => {
      const cur = s.sessions[sessionId];
      return {
        busy: cur?.busy ?? false,
        progress: cur?.progress ?? null,
        streamText: cur?.streamText ?? "",
        streamReasoning: cur?.streamReasoning ?? "",
        streamToolStarted: cur?.streamToolStarted ?? false,
      };
    }),
  );

  // Defer rapid streaming Markdown updates so input typing stays instant.
  const deferredStreamText = useDeferredValue(streamText);
  const deferredStreamReasoning = useDeferredValue(streamReasoning);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const turnId = progress?.turn_id;

  useEffect(() => {
    if (!busy) return;
    setNowMs(Date.now());
    const t = setInterval(() => setNowMs(Date.now()), 500);
    return () => clearInterval(t);
  }, [busy, turnId, sessionId]);

  const seconds = Math.max(0, Math.floor((nowMs - Date.parse(subtask?.at ?? "")) / 1000));

  if (!busy) {
    return null;
  }

  return (
    <div
      className="mt-2 rounded-md border border-l-2 p-3"
      style={{
        borderColor: "var(--border-default)",
        borderLeftColor: "var(--warn)",
        background: "var(--bg-surface)",
      }}
    >
      <div className="mb-2 flex flex-wrap items-center gap-2 text-xs">
        <Loader2 size={13} className="animate-spin" style={{ color: "var(--accent)" }} />
        <span className="font-medium" style={{ color: "var(--text-primary)" }}>
          {activityText(connection !== "connected" ? connection : progress?.phase || "运行中")}
        </span>
        {progress && <span className="tabular text-[var(--text-secondary)]">
          {connection === "connected" && progress.phase_started_at > 0 &&
            `本阶段 ${elapsed(nowMs - progress.phase_started_at)} · `}
          整轮 {elapsed(nowMs - progress.started_at)}
        </span>}
        {firstTokenMs != null && <span className="tabular">首个 Token {firstTokenMs} ms</span>}
        {progress?.tool && (
          <span className="mono" style={{ color: "var(--text-secondary)" }}>
            {progress.tool}
          </span>
        )}
        {progress?.command && (
          <details className="min-w-0 max-w-full flex-1">
            <summary className="mono cursor-pointer truncate" title="展开完整命令">{progress.command.trim().split("\n")[0]}</summary>
            <pre className="mono mt-2 max-h-44 overflow-auto whitespace-pre-wrap break-all">{progress.command}</pre>
          </details>
        )}
        {progress?.retry && (
          <span
            className="tabular inline-flex items-center gap-1 rounded px-1.5 py-0.5"
            style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
          >
            <Clock size={11} />
            重试 {progress.retry.attempt}/{progress.retry.max_attempts}
            {progress.retry.retry_at
              ? ` (${Math.max(0, Math.ceil((progress.retry.retry_at - nowMs) / 1000))}s)`
              : ""}
          </span>
        )}
      </div>

      {busy && subtask && (
        <div className="mb-2 flex flex-wrap items-center gap-2 text-xs" style={{ color: "var(--text-secondary)" }}>
          <span className="min-w-0 break-words">{subtask.text}</span>
          {Number.isFinite(seconds) && (
            <span className="tabular" title={subtask.at}>
              {Math.floor(seconds / 60)} 分 {seconds % 60} 秒
            </span>
          )}
        </div>
      )}
      {progress?.progress && (
        <div className="mb-2 text-xs" style={{ color: "var(--text-secondary)" }}>
          <div className="flex items-center justify-between">
            <span>{progress.progress.label}</span>
            {progress.progress.current !== null &&
            progress.progress.current !== undefined &&
            progress.progress.total ? (
              <span className="tabular">
                {progress.progress.current}/{progress.progress.total}
              </span>
            ) : null}
          </div>
          {progress.progress.current !== null &&
          progress.progress.current !== undefined &&
          progress.progress.total ? (
            <div
              className="mt-1 h-1.5 overflow-hidden rounded-full"
              style={{ background: "var(--bg-elevated)" }}
            >
              <div
                className="h-full"
                style={{
                  width: `${Math.min(100, (progress.progress.current / progress.progress.total) * 100)}%`,
                  background: "var(--accent)",
                }}
              />
            </div>
          ) : null}
        </div>
      )}

      {deferredStreamReasoning && showThinking && (
        <details
          open={!streamToolStarted && expandThinking}
          className="mb-2 rounded border px-2.5 py-1.5 text-xs"
          style={{
            borderColor: "var(--border-subtle)",
            background: "var(--bg-code)",
            color: "var(--text-secondary)",
          }}
        >
          <summary className="cursor-pointer select-none">
            实时思考 · {deferredStreamReasoning.length} 字
          </summary>
          <div className="mt-1.5 whitespace-pre-wrap break-words leading-relaxed">
            {deferredStreamReasoning}
          </div>
        </details>
      )}

      {deferredStreamText && (
        <RichMarkdown content={deferredStreamText} workspace={workspace} streaming />
      )}
    </div>
  );
});
StreamingTurnTail.displayName = "StreamingTurnTail";

export interface TimelineProps {
  emptyState?: React.ReactNode;
  sessionId: string;
  workspace: string;
  scrollView?: string;
  isPrimary?: boolean;
  isAcp?: boolean;
  onLoadOlder: () => void;
  onReloadLatest: () => void;
  onStartBtw?: (question: string) => void;
  onRevert?: () => void;
}

const sharedFavoritingKeys = new Set<string>();
const sharedFavoritedByKey = new Map<string, { postId: string; replyId: string }>();
const favoriteStateListeners = new Set<() => void>();

function notifyFavoriteStateListeners() {
  for (const listener of favoriteStateListeners) {
    try {
      listener();
    } catch {
      // Ignore subscriber errors
    }
  }
}

export function clearFavoritedByPostId(postId: string): void {
  let changed = false;
  for (const [key, entry] of sharedFavoritedByKey.entries()) {
    if (entry.postId === postId) {
      sharedFavoritedByKey.delete(key);
      changed = true;
    }
  }
  if (changed) {
    notifyFavoriteStateListeners();
  }
}

interface SavedTimelineScroll {
  pinnedToBottom: boolean;
  anchorKey: string | null;
  anchorOffset: number;
  scrollTop: number;
  layoutKey: string;
  itemSizes: Map<string, number>;
  expandedGroups: Record<number, boolean>;
}

const MAX_SAVED_TIMELINE_SCROLL = 64;
const savedTimelineScroll = new Map<string, SavedTimelineScroll>();

function getSavedTimelineScroll(key: string): SavedTimelineScroll | undefined {
  const found = savedTimelineScroll.get(key);
  if (!found) return undefined;
  savedTimelineScroll.delete(key);
  savedTimelineScroll.set(key, found);
  return found;
}

function setSavedTimelineScroll(key: string, value: SavedTimelineScroll): void {
  savedTimelineScroll.delete(key);
  savedTimelineScroll.set(key, value);
  while (savedTimelineScroll.size > MAX_SAVED_TIMELINE_SCROLL) {
    const oldest = savedTimelineScroll.keys().next().value;
    if (oldest === undefined) break;
    savedTimelineScroll.delete(oldest);
  }
}

function timelineItemKey(item: TimelineItem): string {
  if (item.kind === "day") return `day:${item.key}`;
  if (item.kind === "exec") return `exec:${item.callId}:${item.startSeq ?? item.seq}`;
  if (item.kind === "exec_group") return `exec_group:${item.seq}:${item.items.length}`;
  return `${item.kind}:${item.seq}`;
}

export const Timeline: React.FC<TimelineProps> = ({
  emptyState,
  sessionId,
  workspace,
  scrollView,
  isPrimary = true,
  isAcp = false,
  onLoadOlder,
  onReloadLatest,
  onStartBtw,
  onRevert,
}) => {
  const {
    loaded,
    loadError,
    hasMore,
    loadingMore,
    events,
    busy,
    turnId,
    expandedCalls,
    highlightSeq,
    detachedWindow,
    unreadNewWhileScrolled,
  } = useAppStore(
    useShallow((s) => {
      const cur = s.sessions[sessionId];
      return {
        loaded: cur?.loaded ?? false,
        loadError: cur?.loadError ?? null,
        hasMore: cur?.hasMore ?? false,
        loadingMore: cur?.loadingMore ?? false,
        events: cur?.events ?? EMPTY_EVENTS,
        busy: cur?.busy ?? false,
        turnId: cur?.turnId ?? null,
        expandedCalls: cur?.expandedCalls ?? EMPTY_EXPANDED_CALLS,
        highlightSeq: cur?.highlightSeq ?? null,
        detachedWindow: cur?.detachedWindow ?? false,
        unreadNewWhileScrolled: cur?.unreadNewWhileScrolled ?? 0,
      };
    }),
  );

  const queryClient = useQueryClient();
  const detailConfig = useAppStore((s) => s.detailConfig);
  const density = useAppStore((s) => s.density);
  const chatWide = useAppStore((s) => s.chatWide);
  const toggleCallExpanded = useAppStore((s) => s.toggleCallExpanded);
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile);
  const openRightTab = useAppStore((s) => s.openRightTab);
  const clearUnreadNew = useAppStore((s) => s.clearUnreadNew);
  const bumpUnreadNew = useAppStore((s) => s.bumpUnreadNew);
  const setHighlightSeq = useAppStore((s) => s.setHighlightSeq);
  const selectSession = useAppStore((s) => s.selectSession);
  const appendToDraft = useAppStore((s) => s.appendToDraft);
  const addDraftComment = useAppStore((s) => s.addDraftComment);
  const setBtwOpen = useAppStore((s) => s.setBtwOpen);
  const setBtwDraft = useAppStore((s) => s.setBtwDraft);
  const openForumPost = useAppStore((s) => s.openForumPost);
  const pushToast = useAppStore((s) => s.pushToast);

  const scrollStateKey = `${isPrimary ? "p" : "s"}:${scrollView ?? sessionId}`;
  const layoutKey = `${density}:${chatWide ? 1 : 0}`;
  const initialSavedRef = useRef<SavedTimelineScroll | undefined>(
    getSavedTimelineScroll(scrollStateKey),
  );

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const pinnedToBottomRef = useRef(
    initialSavedRef.current ? initialSavedRef.current.pinnedToBottom : true,
  );
  const scrollRafRef = useRef<number | null>(null);
  const restoreRafRef = useRef<number | null>(null);
  const userInteractingRef = useRef(false);
  const pointerDraggingRef = useRef(false);
  const userInteractTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastScrollTopRef = useRef(initialSavedRef.current?.scrollTop ?? 0);
  const prevFirstSeqRef = useRef<number | null>(null);
  const prevLastSeqRef = useRef<number | null>(null);
  const prevDetachedWindowRef = useRef(detachedWindow);
  const prevScrollHeightRef = useRef(0);
  const restoredRef = useRef(false);
  const prevLayoutKeyRef = useRef(layoutKey);
  const measuredSizesRef = useRef<Map<string, number>>(
    initialSavedRef.current && initialSavedRef.current.layoutKey === layoutKey
      ? new Map(initialSavedRef.current.itemSizes)
      : new Map(),
  );
  const measuredKeysRef = useRef<Set<string>>(new Set(measuredSizesRef.current.keys()));
  const [lightboxUrl, setLightboxUrl] = useState<string | null>(null);
  const [expandedGroups, setExpandedGroups] = useState<Record<number, boolean>>(
    () => initialSavedRef.current?.expandedGroups ?? {},
  );
  const expandedGroupsRef = useRef(expandedGroups);
  expandedGroupsRef.current = expandedGroups;
  const [showNavTools, setShowNavTools] = useState(false);
  const [navOpen, setNavOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchFocusTrigger, setSearchFocusTrigger] = useState(0);
  const [searchQuery, setSearchQuery] = useState("");
  const deferredSearchQuery = useDeferredValue(searchQuery);
  const [activeMatchCursor, setActiveMatchCursor] = useState(0);
  const lastSearchJumpKeyRef = useRef("");
  const [tocHighlightSeq, setTocHighlightSeq] = useState<number | null>(null);
  const tocHighlightTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [favoritedByKey, setFavoritedByKey] = useState<
    Record<string, { postId: string; replyId: string }>
  >(() => Object.fromEntries(sharedFavoritedByKey.entries()));
  const [favoritingKeys, setFavoritingKeys] = useState<Set<string>>(
    () => new Set(sharedFavoritingKeys),
  );

  useEffect(() => {
    const syncFavorites = () => {
      setFavoritedByKey(Object.fromEntries(sharedFavoritedByKey.entries()));
      setFavoritingKeys(new Set(sharedFavoritingKeys));
    };
    favoriteStateListeners.add(syncFavorites);
    syncFavorites();
    return () => {
      favoriteStateListeners.delete(syncFavorites);
    };
  }, []);

  const items = useMemo(
    () => buildTimelineItems(events, detailConfig),
    [events, detailConfig],
  );

  const firstTokenMs = useMemo(() => {
    if (!busy || !turnId) return;
    for (const event of events) {
      if (event.turn_id !== turnId) continue;
      const latency = firstTokenLatency(event);
      if (latency != null) return latency;
    }
  }, [events, busy, turnId]);

  const subtask = useMemo(
    () => (isAcp && busy && !detachedWindow ? latestSubagent(items, turnId) : undefined),
    [isAcp, busy, detachedWindow, items, turnId],
  );

  const [exportSelection, setExportSelection] = useState(() => new Map<number, ChatMessage>());
  const selectExport = useCallback((message: ChatMessage) => {
    setExportSelection(prev => {
      const next = new Map(prev);
      if (!next.delete(message.seq)) next.set(message.seq, message);
      return next;
    });
  }, []);

  const [continuing, setContinuing] = useState(false);
  const latestSuggestions = useMemo(() => {
    if (busy || detachedWindow) return;
    for (let i = events.length - 1; i >= 0; i--) {
      const event = events[i];
      if (event.kind === "turn_finished") {
        const suggestions = (event.payload as { suggestions?: { memory: boolean; forum: boolean } })?.suggestions;
        if (suggestions) return { turnId: event.turn_id, suggestions };
        return;
      }
      if (["turn_started", "user_message", "turn_failed", "turn_cancelled"].includes(event.kind)) return;
    }
  }, [busy, detachedWindow, events]);
  const interrupted = useMemo(() => {
    if (busy || detachedWindow) return;
    for (let i = events.length - 1; i >= 0; i--) {
      const event = events[i];
      if (event.kind === "turn_failed") {
        return (event.payload as { can_continue?: boolean })?.can_continue ? event : undefined;
      }
      if (["turn_started", "user_message", "turn_finished", "turn_cancelled"].includes(event.kind)) return;
    }
  }, [events, busy, detachedWindow]);

  const prevUserQuestionBySeq = useMemo(() => {
    const map = new Map<number, string>();
    let lastUserText: string | null = null;
    for (const it of items) {
      if (it.kind === "user") {
        const { body } = parseUserAttachments(it.text);
        const clean = (body || it.text).trim();
        if (clean) lastUserText = clean;
      } else if (it.kind === "assistant" && lastUserText) {
        map.set(it.seq, lastUserText);
      }
    }
    return map;
  }, [items]);
  const prevUserQuestionRef = useRef(prevUserQuestionBySeq);
  prevUserQuestionRef.current = prevUserQuestionBySeq;

  const turnExecCounts = useMemo(() => {
    const seenByTurn = new Map<string, Set<string>>();
    for (const ev of events) {
      if (!ev.turn_id) continue;
      if (ev.kind !== "execution_started" && ev.kind !== "execution_finished") continue;
      const p = (ev.payload ?? {}) as Record<string, unknown>;
      const callId = String(p.execution_id ?? p.call_id ?? ev.seq);
      let set = seenByTurn.get(ev.turn_id);
      if (!set) {
        set = new Set<string>();
        seenByTurn.set(ev.turn_id, set);
      }
      set.add(callId);
    }
    const counts = new Map<string, number>();
    for (const [tid, set] of seenByTurn) {
      counts.set(tid, set.size);
    }
    return counts;
  }, [events]);

  const lastAssistantSeqByTurn = useMemo(() => {
    const map = new Map<string, number>();
    for (const it of items) {
      if (it.kind === "assistant" && it.turnId) {
        map.set(it.turnId, it.seq);
      }
    }
    return map;
  }, [items]);

  // session/revert only reverts the latest turn with recorded workspace changes.
  const latestRevertableTurnId = useMemo(() => {
    for (let i = events.length - 1; i >= 0; i--) {
      const ev = events[i];
      if (ev.kind === "workspace_changed" && ev.turn_id) {
        return ev.turn_id;
      }
    }
    return null;
  }, [events]);

  // User turn entries for floating ConversationToc rail.
  const { tocTurns, tools, files } = useMemo(() => {
    const out: TocTurnEntry[] = [];
    const tools: TocTurnEntry[] = [];
    const files: TocTurnEntry[] = [];
    for (let i = 0; i < items.length; i++) {
      const it = items[i];
      if (it.kind === "exec" || it.kind === "exec_group") {
        for (const call of it.kind === "exec" ? [it] : it.items) {
          tools.push({
            turnNumber: out.length,
            itemIndex: i,
            seq: it.seq,
            snippet: [call.tool, call.command].filter(Boolean).join(" "),
            at: call.at,
          });
        }
      }
      if (it.kind === "workspace_changed") {
        for (const file of it.files) {
          files.push({
            turnNumber: out.length,
            itemIndex: i,
            seq: it.seq,
            snippet: file.path,
            at: it.at,
          });
        }
      }
      if (it.kind !== "user") continue;
      const firstLine =
        it.text
          .split("\n")
          .map((l) => l.trim())
          .find((l) => l.length > 0) ?? "";
      const snippet = firstLine
        ? firstLine.slice(0, 80)
        : it.images.length > 0
          ? `[图片 ×${it.images.length}]`
          : "(空消息)";
      out.push({
        turnNumber: out.length + 1,
        itemIndex: i,
        seq: it.seq,
        snippet: it.sender ? `${it.sender} · ${snippet}` : snippet,
        searchText: getItemSearchText(it),
        at: it.at,
      });
    }
    return { tocTurns: out, tools, files };
  }, [items]);

  // In-conversation case-insensitive search matches.
  const searchMatchIndices = useMemo<number[]>(() => {
    if (!searchOpen) return [];
    const needle = deferredSearchQuery.trim().toLowerCase();
    if (!needle) return [];
    const matches: number[] = [];
    for (let i = 0; i < items.length; i++) {
      const text = getItemSearchText(items[i]);
      if (text && text.toLowerCase().includes(needle)) {
        matches.push(i);
      }
    }
    return matches;
  }, [items, searchOpen, deferredSearchQuery]);

  const searchMatchSet = useMemo(() => new Set(searchMatchIndices), [searchMatchIndices]);
  const safeMatchCursor =
    searchMatchIndices.length === 0
      ? -1
      : Math.min(activeMatchCursor, searchMatchIndices.length - 1);
  const activeMatchItemIndex =
    safeMatchCursor >= 0 ? searchMatchIndices[safeMatchCursor] : -1;

  const itemsRef = useRef(items);
  itemsRef.current = items;
  const loadedRef = useRef(loaded);
  loadedRef.current = loaded;
  const layoutKeyRef = useRef(layoutKey);
  layoutKeyRef.current = layoutKey;

  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => scrollRef.current,
    getItemKey: (index) => {
      const it = items[index];
      return it ? timelineItemKey(it) : index;
    },
    estimateSize: (index) => {
      const it = items[index];
      if (!it) return 80;
      const cached = measuredSizesRef.current.get(timelineItemKey(it));
      if (cached && cached > 0) return cached;
      if (it.kind === "day") return 34;
      if (it.kind === "exec" || it.kind === "exec_group") return 44;
      if (it.kind === "assistant") return 140;
      return 92;
    },
    overscan: 8,
  });

  // While pinned to the bottom, stick-to-bottom owns scrollTop; letting TanStack Virtual
  // nudge scrollTop backward when an overscan row measures shorter than its estimate
  // would fight sticking and falsely unpin the view above the bottom.
  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = (item, _delta, instance) => {
    if (pinnedToBottomRef.current) return false;
    return item.start < (instance.scrollOffset ?? 0);
  };

  const measureRow = useCallback(
    (node: HTMLDivElement | null) => {
      virtualizer.measureElement(node);
      if (!node) return;
      const idx = Number(node.dataset.index);
      const it = itemsRef.current[idx];
      if (!it) return;
      const key = timelineItemKey(it);
      measuredKeysRef.current.add(key);
      const h = node.getBoundingClientRect().height;
      if (h > 0) {
        measuredSizesRef.current.set(key, h);
      }
    },
    [virtualizer],
  );

  // Re-measure virtualized rows only when density or chat width actually changes after mount.
  useEffect(() => {
    if (prevLayoutKeyRef.current === layoutKey) return;
    prevLayoutKeyRef.current = layoutKey;
    measuredSizesRef.current.clear();
    measuredKeysRef.current.clear();
    virtualizer.measure();
  }, [layoutKey, virtualizer]);

  const computeScrollAnchor = useCallback(
    (el: HTMLDivElement, currentItems: TimelineItem[]) => {
      let anchorKey: string | null = null;
      let anchorOffset = 0;
      if (!pinnedToBottomRef.current) {
        const vItems = virtualizer.getVirtualItems();
        const topRow = vItems.find((r) => r.end > el.scrollTop + 1) ?? vItems[0];
        if (topRow && currentItems[topRow.index]) {
          anchorKey = timelineItemKey(currentItems[topRow.index]);
          anchorOffset = Math.max(0, el.scrollTop - topRow.start);
        }
      }
      return { anchorKey, anchorOffset };
    },
    [virtualizer],
  );

  const updateSavedScrollPosition = useCallback(() => {
    const el = scrollRef.current;
    const currentItems = itemsRef.current;
    if (!el || !loadedRef.current || currentItems.length === 0 || !restoredRef.current) {
      return;
    }
    const { anchorKey, anchorOffset } = computeScrollAnchor(el, currentItems);
    setSavedTimelineScroll(scrollStateKey, {
      pinnedToBottom: pinnedToBottomRef.current,
      anchorKey,
      anchorOffset,
      scrollTop: el.scrollTop,
      layoutKey: layoutKeyRef.current,
      itemSizes: measuredSizesRef.current,
      expandedGroups: { ...expandedGroupsRef.current },
    });
  }, [computeScrollAnchor, scrollStateKey]);

  const flushSavedScrollSnapshot = useCallback(() => {
    const el = scrollRef.current;
    const currentItems = itemsRef.current;
    if (!el || !loadedRef.current || currentItems.length === 0 || !restoredRef.current) {
      return;
    }
    const cache = virtualizer.measurementsCache;
    for (let i = 0; i < cache.length; i++) {
      const m = cache[i];
      const it = currentItems[m.index];
      if (!it) continue;
      const key = timelineItemKey(it);
      if (measuredKeysRef.current.has(key) && m.size > 0) {
        measuredSizesRef.current.set(key, m.size);
      }
    }

    const { anchorKey, anchorOffset } = computeScrollAnchor(el, currentItems);
    setSavedTimelineScroll(scrollStateKey, {
      pinnedToBottom: pinnedToBottomRef.current,
      anchorKey,
      anchorOffset,
      scrollTop: el.scrollTop,
      layoutKey: layoutKeyRef.current,
      itemSizes: new Map(measuredSizesRef.current),
      expandedGroups: { ...expandedGroupsRef.current },
    });
  }, [computeScrollAnchor, scrollStateKey, virtualizer]);

  const markUserInteraction = useCallback(() => {
    userInteractingRef.current = true;
    if (restoreRafRef.current !== null) {
      cancelAnimationFrame(restoreRafRef.current);
      restoreRafRef.current = null;
    }
    if (userInteractTimerRef.current) clearTimeout(userInteractTimerRef.current);
    userInteractTimerRef.current = setTimeout(() => {
      userInteractTimerRef.current = null;
      userInteractingRef.current = false;
    }, 300);
  }, []);

  const unpinBottom = useCallback(() => {
    pinnedToBottomRef.current = false;
    if (scrollRafRef.current !== null) {
      cancelAnimationFrame(scrollRafRef.current);
      scrollRafRef.current = null;
    }
    if (restoreRafRef.current !== null) {
      cancelAnimationFrame(restoreRafRef.current);
      restoreRafRef.current = null;
    }
  }, []);

  const scrollToItemIndex = useCallback(
    (index: number, align: "start" | "center") => {
      unpinBottom();
      virtualizer.scrollToIndex(index, { align });
      restoreRafRef.current = requestAnimationFrame(() => {
        restoreRafRef.current = null;
        if (
          !userInteractingRef.current &&
          !pointerDraggingRef.current &&
          !pinnedToBottomRef.current
        ) {
          virtualizer.scrollToIndex(index, { align });
        }
      });
    },
    [unpinBottom, virtualizer],
  );

  const scheduleStickToBottom = useCallback(() => {
    if (!pinnedToBottomRef.current || scrollRafRef.current !== null) return;
    scrollRafRef.current = requestAnimationFrame(() => {
      scrollRafRef.current = null;
      const el = scrollRef.current;
      if (!el || !pinnedToBottomRef.current) return;
      const sh = el.scrollHeight;
      el.scrollTop = sh;
      lastScrollTopRef.current = el.scrollTop;
      prevScrollHeightRef.current = sh;
    });
  }, []);

  useLayoutEffect(() => () => flushSavedScrollSnapshot(), [flushSavedScrollSnapshot]);

  useEffect(() => {
    const onPointerEnd = () => {
      if (!pointerDraggingRef.current) return;
      pointerDraggingRef.current = false;
      markUserInteraction();
    };
    window.addEventListener("pointerup", onPointerEnd);
    window.addEventListener("pointercancel", onPointerEnd);
    return () => {
      window.removeEventListener("pointerup", onPointerEnd);
      window.removeEventListener("pointercancel", onPointerEnd);
      if (userInteractTimerRef.current) clearTimeout(userInteractTimerRef.current);
      if (scrollRafRef.current !== null) cancelAnimationFrame(scrollRafRef.current);
      if (restoreRafRef.current !== null) cancelAnimationFrame(restoreRafRef.current);
    };
  }, [markUserInteraction]);

  const updateShowNavTools = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const next = el.scrollHeight > el.clientHeight + 240;
    setShowNavTools((prev) => (prev === next ? prev : next));
  }, []);

  // Coalesce content resize auto-scroll into a single rAF per frame to avoid layout thrashing.
  useEffect(() => {
    const contentEl = contentRef.current;
    const scrollEl = scrollRef.current;
    if (!contentEl || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      if (pinnedToBottomRef.current) {
        scheduleStickToBottom();
      } else if (scrollRef.current) {
        prevScrollHeightRef.current = scrollRef.current.scrollHeight;
      }
      updateShowNavTools();
    });
    ro.observe(contentEl);
    if (scrollEl) ro.observe(scrollEl);
    return () => ro.disconnect();
  }, [scheduleStickToBottom, updateShowNavTools]);

  const firstEventSeq = events.length > 0 ? events[0].seq : null;
  const lastEventSeq = events.length > 0 ? events[events.length - 1].seq : null;

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;

    if (!restoredRef.current) {
      if (!loaded) return;
      restoredRef.current = true;
      prevFirstSeqRef.current = firstEventSeq;
      prevLastSeqRef.current = lastEventSeq;
      prevDetachedWindowRef.current = detachedWindow;

      if (highlightSeq !== null || items.length === 0) {
        prevScrollHeightRef.current = el.scrollHeight;
        updateShowNavTools();
        return;
      }

      const saved = initialSavedRef.current;
      if (saved && !saved.pinnedToBottom) {
        pinnedToBottomRef.current = false;
        const anchorIdx = saved.anchorKey
          ? items.findIndex((it) => timelineItemKey(it) === saved.anchorKey)
          : -1;
        const applySavedScroll = () => {
          const curEl = scrollRef.current;
          if (!curEl || pinnedToBottomRef.current) return;
          let targetTop = saved.scrollTop;
          if (anchorIdx >= 0) {
            const offset = virtualizer.getOffsetForIndex(anchorIdx, "start");
            if (offset) {
              targetTop = offset[0] + saved.anchorOffset;
            }
          }
          curEl.scrollTop = Math.max(0, targetTop);
          lastScrollTopRef.current = curEl.scrollTop;
          prevScrollHeightRef.current = curEl.scrollHeight;
        };
        applySavedScroll();
        if (restoreRafRef.current !== null) cancelAnimationFrame(restoreRafRef.current);
        restoreRafRef.current = requestAnimationFrame(() => {
          restoreRafRef.current = null;
          if (!userInteractingRef.current && !pointerDraggingRef.current) {
            applySavedScroll();
            updateSavedScrollPosition();
          }
        });
      } else {
        pinnedToBottomRef.current = true;
        const sh = el.scrollHeight;
        el.scrollTop = sh;
        lastScrollTopRef.current = el.scrollTop;
        prevScrollHeightRef.current = sh;
        scheduleStickToBottom();
      }
      updateShowNavTools();
      return;
    }

    const prevFirst = prevFirstSeqRef.current;
    const prevLast = prevLastSeqRef.current;
    const wasDetached = prevDetachedWindowRef.current;
    const prepended =
      !detachedWindow &&
      !wasDetached &&
      prevFirst !== null &&
      firstEventSeq !== null &&
      firstEventSeq < prevFirst &&
      prevLast !== null &&
      lastEventSeq === prevLast;

    if (wasDetached && !detachedWindow) {
      pinnedToBottomRef.current = true;
      clearUnreadNew(sessionId);
      const sh = el.scrollHeight;
      el.scrollTop = sh;
      lastScrollTopRef.current = el.scrollTop;
      prevScrollHeightRef.current = sh;
      scheduleStickToBottom();
    } else if (prepended) {
      const sh = el.scrollHeight;
      const delta = sh - prevScrollHeightRef.current;
      if (delta > 0) {
        el.scrollTop += delta;
        lastScrollTopRef.current = el.scrollTop;
      }
      prevScrollHeightRef.current = sh;
    } else if (pinnedToBottomRef.current) {
      scheduleStickToBottom();
    } else if (!detachedWindow && prevLast !== null && lastEventSeq !== null && lastEventSeq > prevLast) {
      bumpUnreadNew(sessionId);
    }

    prevFirstSeqRef.current = firstEventSeq;
    prevLastSeqRef.current = lastEventSeq;
    prevDetachedWindowRef.current = detachedWindow;
    updateShowNavTools();
  }, [
    loaded,
    highlightSeq,
    detachedWindow,
    items,
    firstEventSeq,
    lastEventSeq,
    sessionId,
    bumpUnreadNew,
    clearUnreadNew,
    scheduleStickToBottom,
    updateShowNavTools,
    updateSavedScrollPosition,
    virtualizer,
  ]);

  // Listen to header search trigger event from App.tsx
  useEffect(() => {
    if (!isPrimary) return;
    const onOpenSearch = () => {
      if (document.querySelector('dialog[open], [role="dialog"][aria-modal="true"]')) return;
      setSearchOpen(true);
      setSearchFocusTrigger((n) => n + 1);
    };
    window.addEventListener("praxis:open-timeline-search", onOpenSearch);
    return () => window.removeEventListener("praxis:open-timeline-search", onOpenSearch);
  }, [isPrimary]);

  // Cmd/Ctrl+F opens in-conversation search when in chat view and not inside CodeMirror or another search input.
  useEffect(() => {
    if (!isPrimary) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== "f") {
        return;
      }
      const st = useAppStore.getState();
      if (st.viewMode !== "chat" || st.activeModal !== null) return;
      if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      const activeEl = document.activeElement as HTMLElement | null;
      if (activeEl) {
        if (activeEl.closest(".monaco-editor")) return;
        const isOwnSearch = activeEl.dataset.timelineSearch === "true";
        if (
          !isOwnSearch &&
          activeEl instanceof HTMLInputElement &&
          (activeEl.type === "search" ||
            activeEl.getAttribute("role") === "searchbox" ||
            (activeEl.placeholder && /搜索|过滤|filter|search|查找/i.test(activeEl.placeholder)))
        ) {
          return;
        }
      }
      e.preventDefault();
      setSearchOpen(true);
      setSearchFocusTrigger((n) => n + 1);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isPrimary]);

  // Jump straight to the first match only when search opens or the query actually changes.
  useEffect(() => {
    const normalized = deferredSearchQuery.trim().toLowerCase();
    if (!searchOpen || !normalized) {
      lastSearchJumpKeyRef.current = "";
      return;
    }
    const jumpKey = `${sessionId}:${normalized}`;
    if (lastSearchJumpKeyRef.current === jumpKey) return;
    lastSearchJumpKeyRef.current = jumpKey;
    setActiveMatchCursor(0);
    if (searchMatchIndices.length > 0) {
      scrollToItemIndex(searchMatchIndices[0], "center");
    }
  }, [searchOpen, deferredSearchQuery, searchMatchIndices, sessionId, scrollToItemIndex]);

  useEffect(
    () => () => {
      if (tocHighlightTimerRef.current) clearTimeout(tocHighlightTimerRef.current);
    },
    [],
  );

  const jumpToSearchMatch = useCallback(
    (delta: -1 | 1) => {
      if (searchMatchIndices.length === 0) return;
      const len = searchMatchIndices.length;
      const next = ((safeMatchCursor < 0 ? 0 : safeMatchCursor) + delta + len) % len;
      setActiveMatchCursor(next);
      scrollToItemIndex(searchMatchIndices[next], "center");
    },
    [searchMatchIndices, safeMatchCursor, scrollToItemIndex],
  );

  const handleCloseSearch = useCallback(() => {
    setSearchOpen(false);
  }, []);

  const handleJumpToTurn = useCallback(
    (itemIndex: number, seq: number) => {
      scrollToItemIndex(itemIndex, "start");
      setTocHighlightSeq(seq);
      if (tocHighlightTimerRef.current) clearTimeout(tocHighlightTimerRef.current);
      tocHighlightTimerRef.current = setTimeout(() => {
        tocHighlightTimerRef.current = null;
        setTocHighlightSeq(null);
      }, 1800);
    },
    [scrollToItemIndex],
  );

  useEffect(() => {
    if (!highlightSeq) return;
    const idx = items.findIndex(
      (it) =>
        ("seq" in it && it.seq === highlightSeq) ||
        ("sourceSeqs" in it && Boolean(it.sourceSeqs?.includes(highlightSeq))),
    );
    if (idx >= 0) {
      scrollToItemIndex(idx, "center");
      const timer = setTimeout(() => setHighlightSeq(sessionId, null), 3000);
      return () => clearTimeout(timer);
    }
  }, [highlightSeq, items, sessionId, setHighlightSeq, scrollToItemIndex]);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el || !restoredRef.current) return;
    const userScrolled = userInteractingRef.current || pointerDraggingRef.current;
    const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const scrolledUp = el.scrollTop < lastScrollTopRef.current - 2;
    lastScrollTopRef.current = el.scrollTop;
    prevScrollHeightRef.current = el.scrollHeight;

    if (userScrolled && scrolledUp) {
      unpinBottom();
    } else if (userScrolled && distFromBottom < 16 && !scrolledUp) {
      pinnedToBottomRef.current = true;
      if (unreadNewWhileScrolled > 0) {
        clearUnreadNew(sessionId);
      }
    } else if (userScrolled && distFromBottom >= 16) {
      unpinBottom();
    }
    updateShowNavTools();
    updateSavedScrollPosition();
  };

  const scrollToBottom = () => {
    const el = scrollRef.current;
    if (!el) return;
    if (scrollRafRef.current !== null) {
      cancelAnimationFrame(scrollRafRef.current);
      scrollRafRef.current = null;
    }
    if (restoreRafRef.current !== null) {
      cancelAnimationFrame(restoreRafRef.current);
      restoreRafRef.current = null;
    }
    pinnedToBottomRef.current = true;
    const sh = el.scrollHeight;
    el.scrollTop = sh;
    lastScrollTopRef.current = el.scrollTop;
    prevScrollHeightRef.current = sh;
    clearUnreadNew(sessionId);
    updateSavedScrollPosition();
  };

  const scrollToTop = () => {
    unpinBottom();
    if (items.length > 0) {
      virtualizer.scrollToIndex(0, { align: "start" });
    }
  };

  const jumpAssistant = (dir: -1 | 1) => {
    const assistantIndices = items
      .map((it, idx) => (it.kind === "assistant" ? idx : -1))
      .filter((i) => i >= 0);
    if (assistantIndices.length === 0) return;
    const vItems = virtualizer.getVirtualItems();
    const midIdx = vItems.length > 0 ? vItems[Math.floor(vItems.length / 2)].index : 0;
    let target = assistantIndices[0];
    if (dir < 0) {
      const prev = assistantIndices.filter((i) => i < midIdx);
      target = prev.length > 0 ? prev[prev.length - 1] : assistantIndices[0];
    } else {
      const next = assistantIndices.filter((i) => i > midIdx);
      target = next.length > 0 ? next[0] : assistantIndices[assistantIndices.length - 1];
    }
    unpinBottom();
    virtualizer.scrollToIndex(target, { align: "start" });
  };

  const handleToggleCall = useCallback(
    (key: string, defaultExpanded = false) =>
      toggleCallExpanded(sessionId, key, defaultExpanded),
    [sessionId, toggleCallExpanded],
  );
  const handleToggleGroup = useCallback(
    (seq: number) => {
      const next = {
        ...expandedGroupsRef.current,
        [seq]: !expandedGroupsRef.current[seq],
      };
      expandedGroupsRef.current = next;
      setExpandedGroups(next);
      updateSavedScrollPosition();
    },
    [updateSavedScrollPosition],
  );
  const handleOpenFile = useCallback(
    (rel: string, line?: number | null) =>
      openWorkspaceFile({
        workspace,
        sessionId,
        path: rel,
        mode: line ? "source" : "preview",
        line,
      }),
    [workspace, sessionId, openWorkspaceFile],
  );
  const handleOpenDiff = useCallback(() => openRightTab("diff"), [openRightTab]);
  const handleOpenJobs = useCallback(() => openRightTab("jobs"), [openRightTab]);

  const handleTriggerPanel = useCallback(
    async (panel: UiPanelInfo, actionName: string, label: string) => {
      try {
        const msg = `[panel:${panel.id} action:${actionName}] ${label}`;
        if (busy) {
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
    },
    [busy, sessionId, workspace, pushToast],
  );

  const openBranch = useCallback(async (id: string, targetWorkspace = workspace) => {
    if (isPrimary) {
      selectSession(id, { workspace: targetWorkspace });
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
    } else {
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      const state = useAppStore.getState();
      if (state.splitSecondary?.kind === "session") {
        state.setSplitSecondary({ kind: "session", targetId: id });
      }
    }
  }, [isPrimary, queryClient, selectSession, workspace]);

  const handleForkAt = useCallback(
    async (turnId: string, boundary: "before" | "after") => {
      try {
        const res = await rpc.call("session/fork", {
          session_id: sessionId,
          workspace,
          turn_id: turnId,
          boundary,
        });
        if (boundary === "before") await restoreForkDraft(sessionId, res);
        await openBranch(res.session_id, res.workspace || workspace);
        pushToast(
          "ok",
          boundary === "before"
            ? "已从该提问之前分叉新会话"
            : "已从该回复之后分叉新会话",
        );
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [sessionId, workspace, openBranch, pushToast],
  );

  const handleReuseUserText = useCallback(
    (text: string) => {
      const draft = useAppStore.getState().drafts[sessionId];
      appendToDraft(sessionId, text);
      pushToast("info", draft?.queueEdit ? "已追加到原草稿，队列编辑保留" : draft?.text ? "已追加到当前草稿" : "已将提问内容载入输入框");
    },
    [sessionId, appendToDraft, pushToast],
  );

  const handlePinSeq = useCallback(
    async (seq: number) => {
      try {
        const res = await rpc.call("control/apply", {
          session_id: sessionId,
          workspace,
          control: { pin: seq },
        });
        pushToast("ok", res.report || `已置顶 #${seq}`);
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [sessionId, workspace, pushToast],
  );

  const handleFoldSeq = useCallback(
    async (seq: number) => {
      try {
        const res = await rpc.call("control/apply", {
          session_id: sessionId,
          workspace,
          control: { fold: { through: seq } },
        });
        pushToast("ok", res.report || `已折叠至 #${seq}`);
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      }
    },
    [sessionId, workspace, pushToast],
  );

  const handleAskBtwAbout = useCallback(
    (snippet: string) => {
      setBtwOpen(sessionId, true,"btw");
      const text = `关于刚才这段内容，能否进一步解释：\n> ${snippet}\n\n`;
      const prev = topicOf(useAppStore.getState().sessions[sessionId]?.btw)?.draft ?? "";
      setBtwDraft(sessionId, prev.trim() ? `${prev.trimEnd()}\n\n${text}` : text);
    },
    [sessionId, setBtwOpen, setBtwDraft],
  );

  const handleVerifyMessage = useCallback(
    (text: string) => {
      const verifyPrompt = [
        "请以只读核验模式逐项检查下面这条回复中引用的所有事实依据（不要修改任何文件）：",
        "1. 所有 `file:line` 文件路径与行号是否真实存在且内容吻合；",
        "2. 所有函数/类型/符号名称拼写与定义位置是否准确；",
        "3. 所有命令、参数、端口或 URL 是否真实有效且与输出描述一致；",
        "4. 给出核验结论表（通过 / 存疑 / 不符），并指出任何未验证或推断成分。",
        "",
        "待核验回复：",
        "```markdown",
        text.slice(0, 6000),
        "```",
      ].join("\n");
      if (onStartBtw) {
        onStartBtw(verifyPrompt);
      } else {
        pushToast("warn", "当前视图暂不支持旁白核验");
      }
    },
    [onStartBtw, pushToast],
  );

  const handleFavoriteMessage = useCallback(
    async (seq: number, answer: string) => {
      const key = `${sessionId}:${seq}`;
      if (sharedFavoritingKeys.has(key)) return;
      const cachedWithArchived = queryClient.getQueryData<SessionsListResult>([
        "sessions",
        "with-archived",
      ]);
      const cachedBasic = queryClient.getQueryData<SessionsListResult>(["sessions"]);
      const summary =
        cachedWithArchived?.sessions?.find((s) => s.session_id === sessionId) ??
        cachedBasic?.sessions?.find((s) => s.session_id === sessionId);
      const st = useAppStore.getState();
      const targetWorkspace =
        summary?.project ||
        summary?.workspace ||
        st.sessionWorkspaces[sessionId] ||
        workspace ||
        st.selectedWorkspace ||
        st.defaultWorkspace ||
        "";
      if (!targetWorkspace) {
        pushToast("warn", "无法确定所属工作区，暂不能收藏");
        return;
      }
      const question = prevUserQuestionRef.current.get(seq) ?? undefined;
      sharedFavoritingKeys.add(key);
      notifyFavoriteStateListeners();
      try {
        const res = await rpc.call("forum/favorite", {
          workspace: targetWorkspace,
          session_id: sessionId,
          seq,
          question,
          answer,
        });
        sharedFavoritedByKey.set(key, { postId: res.post_id, replyId: res.reply_id });
        notifyFavoriteStateListeners();
        await queryClient.invalidateQueries({ queryKey: ["forum"] });
        pushToast("ok", "已收藏到工作区论坛帖");
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        sharedFavoritingKeys.delete(key);
        notifyFavoriteStateListeners();
      }
    },
    [sessionId, workspace, queryClient, pushToast],
  );

  const handleOpenFavoritePost = useCallback(
    (postId: string, replyId: string) => {
      openForumPost(postId, replyId);
    },
    [openForumPost],
  );

  const handleRevertTurn = useCallback(() => {
    if (onRevert) {
      onRevert();
      return;
    }
    openRightTab("decisions");
    pushToast("info", "已发起撤销预览，请在审批中心确认");
    void rpc
      .call("session/revert", { session_id: sessionId, workspace })
      .then((res) => {
        pushToast("ok", res.text || "撤销完成");
        onReloadLatest();
      })
      .catch((err) => {
        pushToast("error", err instanceof Error ? err.message : String(err));
      });
  }, [onRevert, openRightTab, pushToast, sessionId, workspace, onReloadLatest]);

  const { data: canRedo } = useQuery({
    queryKey: ["sessions", "with-archived"],
    queryFn: () => rpc.call("sessions/list", { all: true, include_archived: true }),
    select: (data) => data.sessions.find((entry) => entry.session_id === sessionId)?.can_redo,
  });
  const [menu, setMenu] = useState<{ message: Message; selection: string; x: number; y: number; checkpoint?: boolean }>();
  const [handoff, setHandoff] = useState<{ message: Message; selection: string }>();
  const quoteText = menu?.selection || (menu?.message.kind === "user"
    ? parseUserAttachments(menu.message.text).body : menu?.message.text);
  const inBot = useAppStore((s) => s.botRoute === sessionId);
  const [preview, setPreview] = useState<Preview>();
  useSuspendNativeBrowser(Boolean(menu || preview || handoff));
  const [pending, setPending] = useState(false);
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    setMenu(undefined);
    setHandoff(undefined);
    setPreview(undefined);
  }, [sessionId]);
  useEffect(() => {
    if (menu || preview) dialog.current?.showModal();
  }, [menu, preview]);

  const runChange = async (turnId?: string, confirmed?: Preview) => {
    if (pending) return;
    dialog.current?.close();
    setMenu(undefined);
    setPreview(undefined);
    setPending(true);
    const params = { session_id: sessionId, workspace };
    const forkParams = { ...params, turn_id: turnId };
    try {
      if (!confirmed) {
        const result = turnId
          ? await rpc.call("session/revertPreview", forkParams)
          : await rpc.call("session/redoPreview", params);
        setPreview({ ...result as Preview, turn_id: turnId });
        return;
      }
      if (confirmed.files.length) {
        openRightTab("decisions");
        pushToast("info", "请在审批中心确认文件改动");
      }
      // Waiting for a human decision may outlast the normal RPC timeout.
      if (turnId) {
        const result = await rpc.call("session/revertFork", {
          ...forkParams, expected_seq: confirmed.expected_seq,
        }, { timeoutMs: 0 });
        await restoreForkDraft(sessionId, result);
        await openBranch(result.session_id, result.workspace || workspace);
      } else {
        const result = await rpc.call("session/redo", params, { timeoutMs: 0 }) as { session_id: string };
        await openBranch(result.session_id);
      }
    } catch (error) {
      pushToast("error", error instanceof Error ? error.message : String(error));
    } finally {
      setPending(false);
    }
  };

  const virtualRows = virtualizer.getVirtualItems();
  const visibleStartIndex = virtualizer.range?.startIndex ?? virtualRows[0]?.index ?? 0;

  // Derive active TOC turn from the virtualizer's active viewport range.
  const activeTocTurnIdx = useMemo(() => {
    if (tocTurns.length === 0) return -1;
    let active = 0;
    for (let i = 0; i < tocTurns.length; i++) {
      if (tocTurns[i].itemIndex <= visibleStartIndex) {
        active = i;
      } else {
        break;
      }
    }
    return active;
  }, [tocTurns, visibleStartIndex]);

  return (
    <div className="conversation relative flex min-h-0 flex-1 flex-col" data-wide={chatWide || undefined}>
      <BotDraftSource sessionId={sessionId} />
      {handoff && <BotDraftDialog sessionId={sessionId} message={handoff.message} selection={handoff.selection} onClose={() => setHandoff(undefined)} />}
      {!isAcp && canRedo && (
        <button type="button" disabled={busy || pending} className="self-center p-2 text-xs text-[var(--accent)] disabled:opacity-50"
          onClick={() => void runChange()}>重做</button>
      )}
      {(menu || preview) && (
        <dialog ref={dialog} className="fixed m-auto rounded-lg bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-xl backdrop:bg-black/30"
          aria-label={menu?.checkpoint ? "检查点操作" : menu ? "消息操作" : "检查文件变更"}
          style={menu ? {
            margin: 0, left: Math.max(8, Math.min(menu.x, innerWidth - 200)),
            top: Math.max(8, Math.min(menu.y, innerHeight - (menu.checkpoint ? 112 : 464))),
            maxHeight: "min(448px, calc(100dvh - 16px))", overflowY: "auto",
          } : undefined}
          onCancel={() => { setMenu(undefined); setPreview(undefined); }}
          onClick={(event) => {
            if (event.target === event.currentTarget) {
              setMenu(undefined);
              setPreview(undefined);
            }
          }}>
          {menu && (
            <div className="grid w-[192px] p-1 text-sm [&_button]:min-h-10 [&_button]:rounded [&_button]:p-2 [&_button]:text-left [&_button:hover]:bg-[var(--bg-hover)] [&_button:disabled]:opacity-40"
              onClick={() => setMenu(undefined)}>
              {menu.checkpoint ? <>
                {!isAcp && menu.message.turnId && (
                  <button className="flex items-center gap-2" onClick={() => handleForkAt(menu.message.turnId, "after")}>
                    <GitFork size={14} /> 从此分叉
                  </button>
                )}
                {(onRevert || menu.message.turnId === latestRevertableTurnId) && (
                  <button className="flex items-center gap-2 text-[var(--warn)]" title="需在审批中心确认" onClick={handleRevertTurn}>
                    <RotateCcw size={14} /> 撤销最近文件改动
                  </button>
                )}
              </> : <>
                <button onClick={() => setHighlightSeq(sessionId, menu.message.seq)}>跳转到此消息 #{menu.message.seq}</button>
                <button onClick={async () => {
                  if (!await copyText(menu.selection || menu.message.text)) pushToast("error", "复制失败");
                }}>{menu.selection ? "复制选区" : "复制"}</button>
                <CopyMessageId sessionId={sessionId} seq={menu.message.seq} />
                {quoteText?.trim() && <CopyMessageId sessionId={sessionId} seq={menu.message.seq}
                  text={quoteText} selection={Boolean(menu.selection)} />}
                {!inBot && <button onClick={() => setHandoff(menu)}>交给 Bot</button>}
                <button onClick={() => downloadChat(sessionId, [menu.message], true)}>导出 Markdown</button>
                <button onClick={() => selectExport(menu.message)}>{exportSelection.has(menu.message.seq) ? "取消选择" : "多选导出"}</button>
                {menu.message.kind === "user" ? <>
                  <button onClick={() => handleReuseUserText(menu.message.text)}>重新编辑</button>
                  <button onClick={() => handlePinSeq(menu.message.seq)}>置顶消息</button>
                  <button onClick={() => handleFoldSeq(menu.message.seq)}>折叠至此消息</button>
                </> : <>
                  {menu.message.text && <>
                    <button onClick={() => handleAskBtwAbout(menu.message.text.slice(0, 240))}>旁白追问</button>
                    <button onClick={() => handleVerifyMessage(menu.message.text)}>核验回复</button>
                  </>}
                <button onClick={() => window.dispatchEvent(new CustomEvent("praxis:open-send-im", {
                  detail: { title: `Praxis 回复 #${menu.message.seq}`, text: menu.message.text },
                }))}>推送到飞书 / IM / 论坛</button>
                {!favoritedByKey[`${sessionId}:${menu.message.seq}`] && (
                  <button disabled={favoritingKeys.has(`${sessionId}:${menu.message.seq}`)}
                    onClick={() => void handleFavoriteMessage(menu.message.seq, menu.message.text)}>收藏到论坛</button>
                )}
              </>}
              <button disabled={isAcp || !menu.message.turnId} onClick={() =>
                handleForkAt(menu.message.turnId, menu.message.kind === "user" ? "before" : "after")}>分叉</button>
              <button disabled={isAcp || busy || pending || !menu.message.turnId}
                onClick={() => void runChange(menu.message.turnId)}>回退到提问前</button>
              </>}
            </div>
          )}
          {preview && (
            <div className="w-[min(42rem,90vw)] space-y-3 p-4 text-sm">
              <h2 className="font-semibold">{preview.turn_id ? "回退到本轮提问前，保留原会话" : "重做并返回原会话"}</h2>
              <p>{preview.turn_id ? "将撤销所选回合及之后的文件改动" : "将恢复上次回退的文件改动"}，涉及 {preview.files.length} 个文件</p>
              {preview.conflicts.map((conflict) => <p key={conflict} className="text-red-500">{conflict}</p>)}
              {preview.files.map((file) => (
                <details key={file.path}>
                  <summary className="cursor-pointer break-all">{{ added: "新增", deleted: "删除", modified: "修改", mode: "权限" }[file.status] ?? file.status} {file.path}</summary>
                  <pre className="overflow-auto text-xs">{file.diff ?? (file.binary ? "二进制文件" : file.truncated ? "差异过大，仅显示路径" : "文件权限变化")}</pre>
                </details>
              ))}
              <div className="flex justify-end gap-4">
                <button onClick={() => setPreview(undefined)}>取消</button>
                <button disabled={!preview.can_apply || pending || busy} className="text-[var(--accent)] disabled:opacity-40"
                  onClick={() => void runChange(preview.turn_id, preview)}>确认{preview.turn_id ? "回退" : "重做"}</button>
              </div>
            </div>
          )}
        </dialog>
      )}
      {interrupted && (
        <div className="flex flex-wrap items-center justify-center gap-3 p-2 text-xs">
          <span>服务重启打断了上一条请求</span>
          <button type="button" disabled={continuing} className="rounded border px-2 py-1 text-[var(--accent)]"
            onClick={async () => {
              setContinuing(true);
              try {
                await rpc.call("turn/start", { workspace, session_id: sessionId, client_msg_id: newClientMsgId(),
                  turn: { continue: { failed_seq: interrupted.seq } } });
              } catch (error) {
                pushToast("error", error instanceof Error ? error.message : String(error));
              } finally { setContinuing(false); }
            }}>{continuing ? "正在继续…" : "核对进度并继续"}</button>
        </div>
      )}
      {exportSelection.size > 0 && (
        <div className="flex shrink-0 items-center justify-center gap-3 border-b py-1.5 text-xs"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}>
          <button type="button" className="inline-flex items-center gap-1 font-medium text-[var(--accent)]"
            onClick={() => {
              downloadChat(sessionId, [...exportSelection.values()].sort((a, b) => a.seq - b.seq));
              setExportSelection(new Map());
            }}>
            <Download size={13} />导出选中消息（{exportSelection.size}）
          </button>
          <ExportChatButton sessionId={sessionId} />
          <button type="button" onClick={() => setExportSelection(new Map())}>取消多选</button>
        </div>
      )}
      <TimelineSearchBar
        open={searchOpen}
        focusTrigger={searchFocusTrigger}
        query={searchQuery}
        onQueryChange={setSearchQuery}
        matchCount={searchMatchIndices.length}
        activeMatchIndex={safeMatchCursor}
        onNext={() => jumpToSearchMatch(1)}
        onPrev={() => jumpToSearchMatch(-1)}
        onClose={handleCloseSearch}
      />

      <ConversationToc
        turns={tocTurns}
        tools={tools}
        files={files}
        activeTurnIdx={activeTocTurnIdx}
        onJumpToTurn={handleJumpToTurn}
      />

      <SelectionCommentBar
        containerRef={scrollRef}
        onQuote={(q) => appendToDraft(sessionId, `> ${q.replace(/\n/g, "\n> ")}\n\n`)}
        onAddComment={(quote, comment, seq) => {
          addDraftComment(sessionId, {
            id: newClientMsgId(),
            quote,
            comment,
            messageSeq: seq,
            createdAt: Date.now(),
          });
          pushToast("ok", "已添加划词批注到当前草稿");
        }}
      />

      <div
        ref={scrollRef}
        onScroll={handleScroll}
        onWheel={(e) => {
          markUserInteraction();
          const el = scrollRef.current;
          if (e.deltaY < 0 && el && el.scrollHeight > el.clientHeight) {
            unpinBottom();
          }
        }}
        onTouchStart={() => markUserInteraction()}
        onPointerDown={(e) => {
          const el = scrollRef.current;
          if (!el) return;
          const rect = el.getBoundingClientRect();
          if (e.clientX >= rect.right - 20) {
            pointerDraggingRef.current = true;
            markUserInteraction();
          }
        }}
        onKeyDown={(e) => {
          if (
            (e.target as HTMLElement | null)?.closest(
              "input,textarea,select,.monaco-editor,[contenteditable]",
            )
          ) {
            return;
          }
          if (e.key === "PageUp" || e.key === "ArrowUp" || e.key === "Home") {
            markUserInteraction();
            unpinBottom();
          } else if (e.key === "PageDown" || e.key === "ArrowDown" || e.key === "End") {
            markUserInteraction();
          }
        }}
        className="praxis-timeline-scroll flex-1 overflow-y-auto px-3 py-2 sm:px-6 sm:py-4"
      >
        <div
          ref={contentRef}
          onClickCapture={(e) => {
            const target = e.target as HTMLElement | null;
            const anchor = target?.closest("a[href]") as HTMLAnchorElement | null;
            if (!anchor) return;
            const href = anchor.getAttribute("href") ?? "";
            if (href.startsWith("/api/ports/")) {
              e.preventDefault();
              e.stopPropagation();
              window.dispatchEvent(
                new CustomEvent("praxis:open-port-preview", { detail: { url: href } }),
              );
            }
          }}
          className={chatWide ? "mx-auto max-w-7xl" : "conversation-column mx-auto"}
        >
          {hasMore && (
            <div className="flex justify-center pb-3">
              <button
                type="button"
                disabled={loadingMore}
                onClick={onLoadOlder}
                className="inline-flex items-center gap-1.5 rounded-md border px-3 py-1 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-50"
                style={{
                  borderColor: "var(--border-default)",
                  color: "var(--text-secondary)",
                }}
              >
                {loadingMore && <Loader2 size={12} className="animate-spin" />}
                <span>{loadingMore ? "加载中..." : "加载更早记录"}</span>
              </button>
            </div>
          )}

          {!loaded ? (
            <div className="space-y-3 py-8">
              {[1, 2, 3].map((n) => (
                <div
                  key={n}
                  className="h-16 animate-pulse rounded-md"
                  style={{ background: "var(--bg-elevated)" }}
                />
              ))}
            </div>
          ) : loadError ? (
            <div
              className="my-6 flex flex-col gap-3 rounded-xl border p-4 text-xs sm:flex-row sm:items-center sm:justify-between"
              style={{
                borderColor: "var(--danger)",
                background: "var(--danger-soft)",
                color: "var(--danger)",
              }}
            >
              <div className="flex items-center gap-2">
                <AlertTriangle size={15} className="shrink-0" />
                <span>会话加载失败：{loadError}</span>
              </div>
              <button
                type="button"
                onClick={() => useAppStore.getState().removeSessionUiState(sessionId, { purge: true })}
                className="self-start rounded-md border px-2.5 py-1 text-xs font-medium hover:bg-[var(--bg-hover)] sm:self-auto"
                style={{
                  borderColor: "var(--danger)",
                  background: "var(--bg-surface)",
                  color: "var(--danger)",
                }}
              >
                关闭会话标签
              </button>
            </div>
          ) : items.length === 0 && !busy ? emptyState ?? (
            <div className="conversation-start">
              <HankoMark size={36} />
              <h1>想在这个项目里做什么？</h1>
              {workspace && <p className="mono" title={workspace}>{workspace}</p>}
              <div className="starter-actions">
                {[
                  { icon: FileDiff, title: "审查改动", prompt: "请审查当前工作区最近改动，列出潜在问题与最小修复建议。" },
                  { icon: Bug, title: "排查问题", prompt: "请先复现并定位以下问题，暂时不要改代码。\n" },
                  { icon: ChartNoAxesCombined, title: "分析数据", prompt: "请检查工作区中的数据文件，用 Python 分析关键指标并生成摘要。" },
                  { icon: GitCommitHorizontal, title: "整理提交", prompt: "请查看当前 git status 和 git diff，总结改动并拟定提交信息。" },
                ].map(({ icon: Icon, title, prompt }) => (
                  <button key={title} type="button" title={prompt} onClick={() => appendToDraft(sessionId, prompt)}>
                    <Icon size={16} />{title}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div
              style={{
                height: `${virtualizer.getTotalSize()}px`,
                width: "100%",
                position: "relative",
              }}
            >
              {virtualRows.map((vRow) => {
                const item = items[vRow.index];
                const isHighlighted = Boolean(
                  (highlightSeq &&
                    (("seq" in item && item.seq === highlightSeq) ||
                      ("sourceSeqs" in item && item.sourceSeqs?.includes(highlightSeq)))) ||
                    (tocHighlightSeq !== null && "seq" in item && item.seq === tocHighlightSeq),
                );
                const isSearchActiveMatch = searchOpen && vRow.index === activeMatchItemIndex;
                const isSearchMatch = searchOpen && searchMatchSet.has(vRow.index);
                const execCount =
                  item.kind === "assistant" && item.turnId
                    ? (turnExecCounts.get(item.turnId) ?? 0)
                    : 0;
                const showCheckpoint =
                  item.kind === "assistant" &&
                  Boolean(item.turnId) &&
                  execCount > 0 &&
                  lastAssistantSeqByTurn.get(item.turnId) === item.seq;
                const canRevert =
                  showCheckpoint &&
                  (Boolean(onRevert) ||
                    (Boolean(item.turnId) && item.turnId === latestRevertableTurnId));
                return (
                  <div
                    key={vRow.key}
                    data-index={vRow.index}
                    ref={measureRow}
                    className="praxis-timeline-row"
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      width: "100%",
                      transform: `translateY(${vRow.start}px)`,
                    }}
                  >
                    <TimelineRow
                      item={item}
                      sessionId={sessionId}
                      workspace={workspace}
                      isAcp={isAcp}
                      detailConfig={detailConfig}
                      expandedCalls={expandedCalls}
                      expandedGroups={expandedGroups}
                      isHighlighted={isHighlighted}
                      isSearchMatch={isSearchMatch}
                      isSearchActiveMatch={isSearchActiveMatch}
                      onToggleCall={handleToggleCall}
                      onToggleGroup={handleToggleGroup}
                      onOpenLightbox={setLightboxUrl}
                      onOpenFile={handleOpenFile}
                      onOpenDiff={handleOpenDiff}
                      onOpenJobs={handleOpenJobs}
                      onTriggerPanel={handleTriggerPanel}
                      onForkAt={handleForkAt}
                      onReuseUserText={handleReuseUserText}
                      onPinSeq={handlePinSeq}
                      onFoldSeq={handleFoldSeq}
                      onAskBtwAbout={handleAskBtwAbout}
                      onVerifyMessage={handleVerifyMessage}
                      exportSelected={"seq" in item && exportSelection.has(item.seq)}
                      exportSelecting={exportSelection.size > 0}
                      onSelectExport={selectExport}
                      onFavoriteMessage={handleFavoriteMessage}
                      onOpenFavoritePost={handleOpenFavoritePost}
                      onMenu={(event, message, checkpoint) => {
                        const range = window.getSelection();
                        const card = event.currentTarget.closest(".praxis-timeline-card");
                        const selection = range && card?.contains(range.anchorNode) && card.contains(range.focusNode)
                          ? range.toString() : "";
                        const rect = event.currentTarget.getBoundingClientRect();
                        setMenu({ message, selection, checkpoint,
                          x: event.detail ? event.clientX : rect.left,
                          y: event.detail ? event.clientY : rect.bottom });
                      }}
                      favoritedTarget={
                        item.kind === "assistant"
                          ? favoritedByKey[`${sessionId}:${item.seq}`]
                          : undefined
                      }
                      favoriteBusy={
                        item.kind === "assistant" &&
                        favoritingKeys.has(`${sessionId}:${item.seq}`)
                      }
                      execCount={execCount}
                      suggestions={item.kind === "assistant" && latestSuggestions?.turnId === item.turnId &&
                        lastAssistantSeqByTurn.get(item.turnId) === item.seq ? latestSuggestions.suggestions : undefined}
                      showCheckpoint={showCheckpoint}
                      canRevert={canRevert}
                    />
                  </div>
                );
              })}
            </div>
          )}

          {/* Live streaming area (isolated in React.memo child so token deltas skip Timeline virtual list) */}
          <StreamingTurnTail
            firstTokenMs={firstTokenMs}
            subtask={subtask}
            sessionId={sessionId}
            workspace={workspace}
            showThinking={detailConfig.showThinking}
            expandThinking={detailConfig.expandThinking}
          />
        </div>
      </div>

      {/* Detached jump window banner */}
      {detachedWindow && (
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
            onClick={() => {
              pinnedToBottomRef.current = true;
              clearUnreadNew(sessionId);
              onReloadLatest();
            }}
            className="rounded border px-2 py-0.5 font-medium hover:bg-[var(--bg-surface)]"
            style={{ borderColor: "var(--accent)" }}
          >
            回到最新记录
          </button>
        </div>
      )}

      {/* Compact navigation cluster (search / top / prev reply / next reply / bottom) */}
      {items.length > 0 && (showNavTools || unreadNewWhileScrolled > 0) && (
        <div className="conversation-nav absolute bottom-2 right-3 flex items-center rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[var(--text-secondary)] shadow-sm"
          onBlur={(e) => { if (!e.currentTarget.contains(e.relatedTarget)) setNavOpen(false); }}
          onKeyDown={(e) => {
            if (e.key === "Escape" && navOpen) {
              e.stopPropagation();
              e.currentTarget.querySelector("button")?.focus();
              setNavOpen(false);
            }
          }}>
          <button type="button" aria-label="对话导航" aria-expanded={navOpen} title="对话导航"
            className="rounded-full hover:bg-[var(--bg-hover)]" onClick={() => setNavOpen(!navOpen)}>
            <Navigation size={15} />
          </button>
          {navOpen && <>
            <button
              type="button"
              onClick={() => {
                setSearchOpen((v) => !v);
                setSearchFocusTrigger((n) => n + 1);
              }}
              className="rounded-full p-1 hover:bg-[var(--bg-hover)]"
              style={{ color: searchOpen ? "var(--signal)" : "var(--text-primary)" }}
              title="搜索当前对话 (Cmd/Ctrl+F)"
              aria-label="搜索当前对话"
            >
              <Search size={13} />
            </button>
            <button
              type="button"
              onClick={scrollToTop}
              className="rounded-full p-1 hover:bg-[var(--bg-hover)]"
              title="回到对话顶部"
            >
              <ArrowUp size={13} />
            </button>
            <button
              type="button"
              onClick={() => jumpAssistant(-1)}
              className="rounded-full p-1 hover:bg-[var(--bg-hover)]"
              title="上一条助手回复"
            >
              <ChevronUp size={13} />
            </button>
            <button
              type="button"
              onClick={() => jumpAssistant(1)}
              className="rounded-full p-1 hover:bg-[var(--bg-hover)]"
              title="下一条助手回复"
            >
              <ChevronDown size={13} />
            </button>
          </>}
          {(navOpen || unreadNewWhileScrolled > 0) && <button
            type="button"
            onClick={scrollToBottom}
            className="inline-flex items-center gap-1 rounded-full px-1.5 py-1 text-xs hover:bg-[var(--bg-hover)]"
            style={{
              color: unreadNewWhileScrolled > 0 ? "var(--accent)" : "var(--text-primary)",
            }}
            title="回到底部并跟随"
          >
            <ArrowDown size={13} />
            {unreadNewWhileScrolled > 0 && (
              <span className="tabular font-medium">{unreadNewWhileScrolled}</span>
            )}
          </button>}
        </div>
      )}

      {/* Image lightbox */}
      <ZoomLightbox
        open={Boolean(lightboxUrl)}
        onClose={() => setLightboxUrl(null)}
        title="图片预览"
        downloadUrl={lightboxUrl ?? undefined}
        downloadName="image"
      >
        {lightboxUrl && (
          <img
            src={lightboxUrl}
            alt="预览"
            className="block max-w-none select-none"
            draggable={false}
          />
        )}
      </ZoomLightbox>
    </div>
  );
};
