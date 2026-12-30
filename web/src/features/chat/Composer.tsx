import { FastSelect } from "./FastSelect";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { fileDrag } from "../../utils/fileDrag";
import { DraftReferences } from "./MessageReferenceActions";
import { messageSender } from "./chatMarkdown";
import { createPortal } from "react-dom";
import { useQuery } from "@tanstack/react-query";
import {
  BookOpenText,
  WandSparkles,
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  ChevronDown,
  Clock,
  CornerDownLeft,
  Cpu,
  FastForward,
  FileText,
  Gauge,
  GripVertical,
  Loader2,
  Maximize2,
  MessageSquarePlus,
  Minimize2,
  MoreHorizontal,
  Paperclip,
  Plus,
  Pause,
  Pencil,
  Play,
  RotateCcw,
  Search,
  Send,
  Shield,
  Square,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { sendWithReceipt } from "../../rpc/send";
import { applySessionPermissions, rpc, useConnection } from "../../rpc/connection";
import { newClientMsgId } from "../../rpc/client";
import {
  generateUploadId,
  isSupportedVisionImage,
  prepareImageAttachment,
  uploadSessionFileResumable,
} from "../../rpc/auth";
import type { InboxEntry, RpcMethodMap } from "../../rpc/types.generated";
import type { DraftFile, LiveSessionState, SessionDraft } from "../../stores/app";
import { useAppStore, useSuspendNativeBrowser } from "../../stores/app";
import { formatDraftComments, type DraftComment } from "../../components/SelectionCommentBar";
import { PermissionControls } from "../overview/Permissions";
import { permissionPreset, type ShowPermissions } from "../../utils/permissions";
import { usePopoverAnchor } from "../../components/HeaderTools";
import { ScheduleSendPopover } from "../../components/ScheduleSendPopover";
import { ZoomLightbox } from "../../components/ZoomLightbox";
import { SLASH_COMMANDS, acpCommandPrompt, acpSlashCommands, executeSlashOrBang, slashMatchesForToken } from "./slashCommands";
import { ContextRing } from "./ContextRing";
import { InlineDecisionDock } from "./InlineDecisionDock";
import {
  applyAcpConfigOption,
  findAcpChoiceName,
  parseAcpConfigOptions,
  type AcpConfigChoice,
  type AcpConfigOption,
} from "./acpConfig";

interface CatalogModel {
  key?: string;
  id?: string;
  provider?: string;
  context_window?: number;
  usable?: boolean;
}

type SendMode = "auto" | "queue" | "steer" | "redirect";

export function compactSendWarning(message: string, mode: SendMode, busy: boolean, hasExtras: boolean) {
  if (!/^\/compact(?:\s|$)/i.test(message)) return;
  if (busy) return "请等待当前回合结束再压缩";
  if (mode !== "auto" || hasExtras) return "请单独发送压缩命令，不要附带图片、文件、评论或排队发送";
}

export function parseAcpSteer(input: string, pending: Pick<InboxEntry, "seq" | "text">[]) {
  const match = /^\/steer(?:\s+([\s\S]*))?$/i.exec(input);
  if (!match) return null;
  const arg = match[1] ?? "";
  const target = /^#(\d+)(?:\s+([\s\S]+))?$/.exec(arg);
  if (!target) return { text: arg, replaces: undefined };
  const replaces = Number(target[1]);
  const text = target[2] ?? pending.find((item) => item.seq === replaces)?.text;
  return { text, replaces };
}

export function resolveSendMode(mode: SendMode, live: { busy: boolean; paused: boolean }) {
  if (mode !== "auto") return mode;
  return live.busy || live.paused ? "queue" : "start";
}

/** Primary action label follows the turn state; editing a queued item saves instead. */
export function composerPrimaryLabel(busy: boolean, editingQueue: boolean) {
  if (editingQueue) return "保存修改";
  return busy ? "排队" : "发送";
}

/** Why a queued-item edit can no longer replace the original entry. */
export function queueEditStatus(
  queued: Pick<InboxEntry, "seq" | "text">[],
  seq: number,
  originalText: string,
): "ok" | "started" | "changed" {
  const item = queued.find((entry) => entry.seq === seq);
  if (!item) return "started";
  if (item.text !== originalText) return "changed";
  return "ok";
}

/** Keep an existing draft when quoted text is appended; never overwrite it. */
export function mergeDraftText(current: string, incoming: string): string {
  const next = incoming.trim();
  if (!next) return current;
  if (!current.trim()) return next;
  return `${current.replace(/\n+$/, "")}\n\n${next}`;
}

/** Signature of the composer draft shown in a redirect confirmation. */
export function draftContentSignature(draft: SessionDraft): string {
  return JSON.stringify([
    draft.text,
    draft.images.map((image) => [image.mime, image.data.length, image.name ?? ""]),
    (draft.files ?? [])
      .filter((file) => !file.uploading && !file.paused && !file.error && Boolean(file.path))
      .map((file) => [file.id, file.path]),
    (draft.comments ?? []).map((comment) => comment.id),
  ]);
}

/** What redirecting does to pending queue items on the host. */
export function redirectImpact(queuedCount: number): string {
  if (queuedCount <= 0) return "当前没有待交付的排队消息。";
  return `已有 ${queuedCount} 项待交付消息会被暂停并保留，不会自动发送；之后可在待交付列表恢复或移除。`;
}

// The subscription captures these settings on attach. session/show refreshes after controls.
export function sessionModelSettings(
  show: Record<string, unknown> | null | undefined,
  live: Pick<LiveSessionState, "model" | "effort">,
) {
  const source = show?.model === undefined ? live : show;
  return {
    model: typeof source.model === "string" ? source.model : "",
    effort: typeof source.effort === "string" ? source.effort : "",
  };
}

type ComposerMethod = "turn/start" | "inbox/queue" | "inbox/steer" | "inbox/redirect";

export function sendComposerMessage<M extends ComposerMethod>(
  method: M,
  params: RpcMethodMap[M]["params"] & { session_id: string },
) {
  return sendWithReceipt(rpc, method, params);
}

const EMPTY_FILES: DraftFile[] = [];
const EMPTY_COMMENTS: DraftComment[] = [];
const EMPTY_DRAFT: SessionDraft = {
  text: "",
  images: [],
  files: EMPTY_FILES,
  comments: EMPTY_COMMENTS,
};

function shortModelName(model: string): string {
  if (!model) return "选择模型";
  const slashIdx = model.lastIndexOf("/");
  return slashIdx >= 0 ? model.slice(slashIdx + 1) : model;
}

function isCursorOnFirstLine(el: HTMLTextAreaElement): boolean {
  if (el.selectionStart !== el.selectionEnd) return false;
  return !el.value.slice(0, el.selectionStart).includes("\n");
}

function isCursorOnLastLine(el: HTMLTextAreaElement): boolean {
  if (el.selectionStart !== el.selectionEnd) return false;
  return !el.value.slice(el.selectionEnd).includes("\n");
}

function dataUrlToFile(dataUrl: string, fallbackName = "clipboard.png"): File | null {
  const commaIdx = dataUrl.indexOf(",");
  if (commaIdx < 0) return null;
  const header = dataUrl.slice(0, commaIdx);
  const base64 = dataUrl.slice(commaIdx + 1);
  const mimeMatch = /^data:([^;]+);base64$/i.exec(header);
  const mime = mimeMatch ? mimeMatch[1].toLowerCase() : "image/png";
  try {
    const bin = atob(base64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) {
      bytes[i] = bin.charCodeAt(i);
    }
    const ext = mime.split("/")[1]?.replace("jpeg", "jpg") || "png";
    const name = fallbackName.includes(".") ? fallbackName : `${fallbackName}.${ext}`;
    return new File([bytes], name, { type: mime });
  } catch {
    return null;
  }
}

const EFFORT_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "low", label: "低" },
  { value: "medium", label: "中" },
  { value: "high", label: "高" },
  { value: "xhigh", label: "极高" },
  { value: "max", label: "最大" },
];

export interface ComposerProps {
  sessionId: string;
  workspace: string;
  isAcp: boolean;
  isPrimary?: boolean;
  currentMode?: string;
  activeShow?: Record<string, unknown> | null;
  activeUsage?: Record<string, unknown> | null;
  live: LiveSessionState;
  onStartBtw: (question: string, onDone?: () => void) => void;
  onRefreshSession: () => void;
  onOpenPermissions?: () => void;
  onJumpToSeq?: (sessionId: string, seq: number) => void;
}

export const Composer: React.FC<ComposerProps> = ({
  sessionId,
  workspace,
  isAcp,
  isPrimary = true,
  currentMode,
  activeShow,
  activeUsage,
  live,
  onStartBtw,
  onRefreshSession,
  onJumpToSeq,
  onOpenPermissions,
}) => {
  const draft = useAppStore((s) => s.drafts[sessionId]) ?? EMPTY_DRAFT;
  const draftFiles = draft.files ?? EMPTY_FILES;
  const draftComments = draft.comments ?? EMPTY_COMMENTS;
  const hasUploadingFiles = draftFiles.some((f) => f.uploading);
  const pendingImageAdds = useAppStore((s) => s.pendingImageAddsBySession[sessionId] ?? 0);
  const beginPendingImageAdd = useAppStore((s) => s.beginPendingImageAdd);
  const endPendingImageAdd = useAppStore((s) => s.endPendingImageAdd);
  const hasPendingImages = pendingImageAdds > 0;
  const hasPendingAttachments = hasUploadingFiles || hasPendingImages;
  const readyDraftFiles = draftFiles.filter(
    (f) => !f.uploading && !f.paused && !f.error && Boolean(f.path),
  );
  const composerHistory = useAppStore((s) => s.composerHistory);
  const pushComposerHistory = useAppStore((s) => s.pushComposerHistory);
  const setDraftText = useAppStore((s) => s.setDraftText);
  const addDraftImage = useAppStore((s) => s.addDraftImage);
  const removeDraftImage = useAppStore((s) => s.removeDraftImage);
  const addDraftFile = useAppStore((s) => s.addDraftFile);
  // Uploads and attaches that start here keep writing to this host if the user switches.
  const conn = useConnection();
  const updateDraftFile = useAppStore((s) => s.updateDraftFile);
  const removeDraftFile = useAppStore((s) => s.removeDraftFile);
  const removeDraftComment = useAppStore((s) => s.removeDraftComment);
  const consumeSubmittedDraft = useAppStore((s) => s.consumeSubmittedDraft);
  const queued = live.pending.filter((item) => !item.retained);
  const ordered = queued.filter(item => item.kind === "queue");
  const queuePositions = new Map(ordered.map((item, index) => [item.seq, index]));
  const retained = live.pending.filter((item) => item.retained);
  const setBtwOpen = useAppStore((s) => s.setBtwOpen);
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile);
  const pushToast = useAppStore((s) => s.pushToast);
  const chatWide = useAppStore((s) => s.chatWide);

  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const expandedTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const sendBtnRef = useRef<HTMLButtonElement | null>(null);
  const longPressTimerRef = useRef<number | null>(null);
  const longPressTriggeredRef = useRef(false);
  const pointerDownPosRef = useRef<{ x: number; y: number } | null>(null);
  const sessionIdRef = useRef(sessionId);
  sessionIdRef.current = sessionId;
  const modelMenuRef = useRef<HTMLDivElement | null>(null);
  const modelSearchRef = useRef<HTMLInputElement | null>(null);
  const effortMenuRef = useRef<HTMLDivElement | null>(null);
  const modeMenuRef = useRef<HTMLDivElement | null>(null);
  const extraMenuRef = useRef<HTMLDivElement | null>(null);
  const dragDepthRef = useRef(0);
  const [lightboxImage, setLightboxImage] = useState<{ url: string; name?: string } | null>(null);
  const submitting = useAppStore((s) => s.submittingSessions.has(sessionId));
  const setComposerSubmitting = useAppStore((s) => s.setComposerSubmitting);
  const [slashIndex, setSlashIndex] = useState(0);
  const [phoneOptions, setPhoneOptions] = useState(false);
  useEffect(() => setPhoneOptions(false), [sessionId]);
  const [slashNavigated, setSlashNavigated] = useState(false);
  const [slashDismissed, setSlashDismissed] = useState(false);
  const [atFiles, setAtFiles] = useState<string[]>([]);
  const [atIndex, setAtIndex] = useState(0);
  const [skillIndex, setSkillIndex] = useState(0);
  const [skillDismissed, setSkillDismissed] = useState(false);
  const [queueExpanded, setQueueExpanded] = useState(
    () => typeof window !== "undefined" && window.matchMedia("(min-width: 768px) and (min-height: 600px)").matches,
  );
  const showQueueItems = queueExpanded && queued.length > 0;
  const setQueueEdit = useAppStore((s) => s.setQueueEdit);
  const queueEdit = draft.queueEdit;
  const editingQueueSeq = queueEdit?.seq ?? null;
  const editingQueueText = queueEdit?.text ?? "";
  const currentEdit = () => conn.store.getState().drafts[sessionId]?.queueEdit;
  const [permissionsOpen, setPermissionsOpen] = useState(false);
  const [permissionsBusy, setPermissionsBusy] = useState(false);
  const permissionsButton = useRef<HTMLButtonElement>(null);
  const permissionsPanel = useRef<HTMLDivElement>(null);
  const queueOnly = isAcp && activeShow?.acp_steer !== true;
  const permissions = activeShow?.permissions as ShowPermissions | undefined;
  const preset = permissionPreset(permissions);
  const permissionLabel = preset?.label ?? (permissions?.mode ? "自定义" : "权限");
  const permissionsStyle = usePopoverAnchor(
    permissionsOpen, permissionsButton, permissionsPanel, 320, () => setPermissionsOpen(false), "above",
  );
  const [moreMenuOpen, setMoreMenuOpen] = useState(false);
  const moreButtonRef = useRef<HTMLButtonElement | null>(null);
  const moreMenuRef = useRef<HTMLDivElement | null>(null);
  const moreMenuStyle = usePopoverAnchor(
    moreMenuOpen, moreButtonRef, moreMenuRef, 224, () => setMoreMenuOpen(false), "above",
  );
  const [redirectConfirm, setRedirectConfirm] = useState<{
    text: string;
    signature: string;
    replaces?: number;
    turnId?: string | null;
  } | null>(null);
  const [queueEditConflict, setQueueEditConflict] = useState<{
    seq: number;
    text: string;
    reason: "started" | "changed";
    priorDraft: string;
  } | null>(null);
  const isEditingQueue = editingQueueSeq !== null;
  const activeInputText = isEditingQueue ? editingQueueText : draft.text;
  const setActiveInputText = useCallback(
    (next: string) => {
      if (queueEdit) {
        setQueueEdit(sessionId, { ...queueEdit, text: next });
      } else {
        setDraftText(sessionId, next);
      }
    },
    [queueEdit, sessionId, setDraftText, setQueueEdit],
  );
  const startEditQueueItem = useCallback((item: InboxEntry) => {
    if (useAppStore.getState().submittingSessions.has(sessionId)) return;
    if (queueEdit?.seq === item.seq) {
      textareaRef.current?.focus();
      return;
    }
    if (queueEdit && queueEdit.text !== queueEdit.original) {
      pushToast("info", "请先保存或取消当前编辑，再编辑另一条消息");
      return;
    }
    setQueueEdit(sessionId, { seq: item.seq, original: item.text, text: item.text });
    setQueueEditConflict(null);
    setMoreMenuOpen(false);
    setHistoryIdx(null);
    setSlashDismissed(true);
    requestAnimationFrame(() => {
      textareaRef.current?.focus();
    });
  }, [sessionId, queueEdit, setQueueEdit, pushToast]);
  const cancelEditQueueItem = useCallback(() => {
    if (!submitting) setQueueEdit(sessionId, undefined);
  }, [sessionId, submitting, setQueueEdit]);
  const [historyIdx, setHistoryIdx] = useState<number | null>(null);
  const [dragSeq, setDragSeq] = useState<number | null>(null);
  const [dropTarget, setDropTarget] = useState<{ seq: number; pos: "before" | "after" } | null>(null);
  const [isDraggingFiles, setIsDraggingFiles] = useState(false);
  const [modelMenuOpen, setModelMenuOpen] = useState(false);
  const [modelSearch, setModelSearch] = useState("");
  const [modelBusy, setModelBusy] = useState(false);
  const [effortMenuOpen, setEffortMenuOpen] = useState(false);
  const [effortBusy, setEffortBusy] = useState(false);
  const [modeMenuOpen, setModeMenuOpen] = useState(false);
  const [modeBusy, setModeBusy] = useState(false);
  const [openExtraOptId, setOpenExtraOptId] = useState<string | null>(null);
  const [extraOptBusyId, setExtraOptBusyId] = useState<string | null>(null);
  const [expandedEditorOpen, setExpandedEditorOpen] = useState(false);
  const [schedulePopoverOpen, setSchedulePopoverOpen] = useState(false);
  useSuspendNativeBrowser(expandedEditorOpen || moreMenuOpen || permissionsOpen || Boolean(lightboxImage));

  const clearLongPressTimer = useCallback(() => {
    if (longPressTimerRef.current !== null) {
      window.clearTimeout(longPressTimerRef.current);
      longPressTimerRef.current = null;
    }
  }, []);

  useEffect(() => clearLongPressTimer, [clearLongPressTimer]);

  useEffect(() => {
    if (!live.busy) setMoreMenuOpen(false);
  }, [live.busy]);

  useEffect(() => {
    const onBlur = () => {
      clearLongPressTimer();
      longPressTriggeredRef.current = false;
      pointerDownPosRef.current = null;
    };
    window.addEventListener("blur", onBlur);
    return () => window.removeEventListener("blur", onBlur);
  }, [clearLongPressTimer]);

  useEffect(() => {
    if (isEditingQueue || submitting || hasPendingAttachments) {
      clearLongPressTimer();
      longPressTriggeredRef.current = false;
      pointerDownPosRef.current = null;
    }
  }, [isEditingQueue, submitting, hasPendingAttachments, clearLongPressTimer]);

  const { data: modelsData } = useQuery({
    queryKey: ["models", workspace],
    queryFn: () => rpc.call("models/list", { workspace }),
    enabled: !isAcp,
    staleTime: 60_000,
  });

  const acpConfig = useMemo(
    () => (isAcp ? parseAcpConfigOptions(activeShow) : null),
    [isAcp, activeShow],
  );
  const acpModelOpt = acpConfig?.modelOpt ?? null;
  const acpEffortOpt = acpConfig?.effortOpt ?? null;
  const settings = sessionModelSettings(activeShow, live);
  const currentModel = acpModelOpt?.current_value || settings.model;
  const currentEffort = acpEffortOpt?.current_value || settings.effort;
  const acpModeOpt = acpConfig?.modeOpt ?? null;
  const acpExtraOpts = acpConfig?.extraOpts ?? [];

  const selectAcpExtraOpt = async (opt: AcpConfigOption, choice: AcpConfigChoice) => {
    setExtraOptBusyId(opt.id);
    setOpenExtraOptId(null);
    try {
      await applyAcpConfigOption(sessionId, opt.id, choice.value);
      onRefreshSession();
      pushToast("ok", `${opt.name || opt.id} 已切换为 ${choice.name}`);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setExtraOptBusyId(null);
    }
  };

  const acpModelMatches = useMemo(() => {
    if (!acpModelOpt) return { items: [] as AcpConfigChoice[], total: 0 };
    const q = modelSearch.trim().toLowerCase();
    const filtered = q
      ? acpModelOpt.options.filter(
          (opt) =>
            opt.name.toLowerCase().includes(q) ||
            opt.value.toLowerCase().includes(q) ||
            (opt.description || "").toLowerCase().includes(q),
        )
      : acpModelOpt.options;
    return {
      items: filtered.slice(0, 80),
      total: filtered.length,
    };
  }, [acpModelOpt, modelSearch]);

  const catalogModels = useMemo(() => {
    const raw = (modelsData as { models?: CatalogModel[] } | undefined)?.models ?? [];
    const q = modelSearch.trim().toLowerCase();
    const list: Array<{ key: string; provider?: string; context_window?: number }> = [];
    const seen = new Set<string>();
    for (const m of raw) {
      const key = m.key || m.id || "";
      if (!key || seen.has(key)) continue;
      if (m.usable === false && key !== currentModel) continue;
      if (q && !key.toLowerCase().includes(q) && !(m.provider || "").toLowerCase().includes(q)) {
        continue;
      }
      seen.add(key);
      list.push({ key, provider: m.provider, context_window: m.context_window });
    }
    return list.slice(0, 80);
  }, [modelsData, modelSearch, currentModel]);

  // The parent keys each composer by session. Stop pending clipboard and
  // auto-send callbacks when this instance is no longer on screen.
  useEffect(() => {
    sessionIdRef.current = sessionId;
    return () => { sessionIdRef.current = ""; };
  }, [sessionId]);

  // Focus fullscreen editor textarea when opened and close on Escape.
  useEffect(() => {
    if (!expandedEditorOpen) return;
    requestAnimationFrame(() => {
      const el = expandedTextareaRef.current;
      if (el) {
        el.focus();
        const len = el.value.length;
        el.setSelectionRange(len, len);
      }
    });
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229 || document.querySelector("dialog[open]")) return;
      if (e.key === "Escape") {
        if (lightboxImage || useAppStore.getState().activeModal !== null) return;
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        setExpandedEditorOpen(false);
        requestAnimationFrame(() => textareaRef.current?.focus());
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [expandedEditorOpen, lightboxImage]);

  const isCoarse =
    typeof window !== "undefined" && window.matchMedia("(pointer: coarse)").matches;

  // Close inline Model / Effort / Mode / Extra ACP popovers on outside click or Escape.
  useEffect(() => {
    if (!modelMenuOpen && !effortMenuOpen && !modeMenuOpen && !openExtraOptId) return;
    if (modelMenuOpen && !isCoarse) {
      requestAnimationFrame(() => modelSearchRef.current?.focus());
    }
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (modelMenuOpen && modelMenuRef.current && !modelMenuRef.current.contains(target)) {
        setModelMenuOpen(false);
      }
      if (effortMenuOpen && effortMenuRef.current && !effortMenuRef.current.contains(target)) {
        setEffortMenuOpen(false);
      }
      if (modeMenuOpen && modeMenuRef.current && !modeMenuRef.current.contains(target)) {
        setModeMenuOpen(false);
      }
      if (openExtraOptId && extraMenuRef.current && !extraMenuRef.current.contains(target)) {
        setOpenExtraOptId(null);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229 || document.querySelector("dialog[open]")) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setModelMenuOpen(false);
        setEffortMenuOpen(false);
        setModeMenuOpen(false);
        setOpenExtraOptId(null);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [modelMenuOpen, effortMenuOpen, modeMenuOpen, openExtraOptId, isCoarse]);

  // Auto-resize textarea height (1..10 lines)
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(220, Math.max(40, el.scrollHeight))}px`;
  }, [activeInputText, phoneOptions, live.busy]);

  const acpCommands = useMemo(() => isAcp
    ? acpSlashCommands(Array.isArray(activeShow?.acp_commands) ? activeShow.acp_commands : [])
    : null, [isAcp, activeShow]);

  // Slash command completion
  const slashInfo = useMemo(() => {
    if (isEditingQueue) return null;
    const t = draft.text;
    if (slashDismissed || !t.startsWith("/") || t.includes("\n")) return null;
    const explicit = acpCommands !== null && t.startsWith("/acp ");
    const commands = explicit ? acpCommands.explicit : acpCommands?.menu ?? SLASH_COMMANDS;
    const firstSpace = t.indexOf(" ", explicit ? 5 : 0);
    const hasSpace = firstSpace >= 0;
    const rawToken = hasSpace ? t.slice(0, firstSpace) : t;
    if (!explicit && rawToken.slice(1).includes("/")) return null;
    const token = rawToken.toLowerCase();
    const exact = commands.find((c) => c.name === rawToken || (c.name === token && SLASH_COMMANDS.includes(c))) ?? null;
    if (hasSpace) {
      return { token, hasSpace, exact, matches: [] as typeof SLASH_COMMANDS };
    }
    const matches = slashMatchesForToken(commands, token);
    return { token, hasSpace, exact, matches };
  }, [isEditingQueue, draft.text, slashDismissed, acpCommands]);
  const slashMatches = slashInfo?.matches ?? [];

  // `@file` workspace completion
  const atToken = useMemo(() => {
    const match = /(?:^|\s)@([^\s]*)$/.exec(activeInputText);
    return match && !match[1].startsWith("message:") ? match[1] : null;
  }, [activeInputText]);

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

  // `$skill` completion
  const skillToken = useMemo(() => {
    if (skillDismissed) return null;
    const match = /(?:^|\s)\$([A-Za-z0-9_.-]*)$/.exec(activeInputText);
    return match ? match[1] : null;
  }, [activeInputText, skillDismissed]);

  const { data: skillsListData } = useQuery({
    queryKey: ["skills-list", workspace],
    queryFn: () => rpc.call("skills/list", { workspace: workspace || undefined }),
    enabled: skillToken !== null,
    staleTime: 60_000,
  });

  const skillMatches = useMemo(() => {
    if (skillToken === null) return [];
    const raw = (
      skillsListData as
        | {
            skills?: Array<{
              name?: string;
              description?: string;
              scope?: string;
              model_invocation?: boolean;
            }>;
          }
        | undefined
    )?.skills;
    if (!Array.isArray(raw)) return [];
    const q = skillToken.toLowerCase();
    const items = raw
      .filter((s): s is { name: string; description?: string; scope?: string } =>
        Boolean(s && typeof s.name === "string" && s.name.length > 0),
      )
      .filter((s) => {
        if (!q) return true;
        return (
          s.name.toLowerCase().includes(q) ||
          (s.description ?? "").toLowerCase().includes(q)
        );
      });
    items.sort((a, b) => {
      const aPre = q ? (a.name.toLowerCase().startsWith(q) ? 0 : 1) : 0;
      const bPre = q ? (b.name.toLowerCase().startsWith(q) ? 0 : 1) : 0;
      if (aPre !== bPre) return aPre - bPre;
      return a.name.localeCompare(b.name);
    });
    return items.slice(0, 10);
  }, [skillToken, skillsListData]);

  useEffect(() => {
    setSkillIndex(0);
  }, [skillToken]);

  const applySkillCompletion = useCallback(
    (skillName: string) => {
      const next = activeInputText.replace(/\$([A-Za-z0-9_.-]*)$/, () => `$${skillName} `);
      setActiveInputText(next);
      setSkillIndex(0);
      setSkillDismissed(false);
    },
    [activeInputText, setActiveInputText],
  );

  const formatFileSize = (bytes: number) => {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  };

  const composeTextWithFiles = (rawText: string, files: DraftFile[]) => {
    const ready = files.filter((f) => !f.uploading && !f.paused && !f.error && Boolean(f.path));
    if (ready.length === 0) return rawText;
    const lines = ready.map((f) => `- ${f.name} (${formatFileSize(f.size)}): ${f.path}`);
    const block = `[已上传附件]\n${lines.join("\n")}`;
    return rawText ? `${rawText}\n\n${block}` : block;
  };

  const startFileUpload = useCallback(
    (targetSessionId: string, fileId: string, file: File, resumeUploadId?: string) => {
      const ctrl = new AbortController();
      const { store, uploads } = conn;
      uploads.register(targetSessionId, fileId, ctrl);
      const getLiveFile = () =>
        store.getState().drafts[targetSessionId]?.files?.find((f) => f.id === fileId);
      const prevFile = getLiveFile();
      const modifiedChanged =
        prevFile?.lastModified !== undefined && file.lastModified !== prevFile.lastModified;
      const effectiveUploadId =
        !modifiedChanged && resumeUploadId ? resumeUploadId : generateUploadId();

      updateDraftFile(targetSessionId, fileId, {
        uploadId: effectiveUploadId,
        size: file.size,
        lastModified: file.lastModified,
        ...(modifiedChanged ? { path: undefined, progress: 0 } : {}),
        uploading: true,
        paused: false,
        error: undefined,
      });
      void (async () => {
        try {
          const uploaded = await uploadSessionFileResumable(targetSessionId, file, {
            uploadId: modifiedChanged ? undefined : effectiveUploadId,
            expectedLastModified: prevFile?.lastModified,
            signal: ctrl.signal,
            onProgress: ({ pct, uploadId }) => {
              if (ctrl.signal.aborted || !uploads.isCurrent(fileId, ctrl)) return;
              const current = getLiveFile();
              if (!current || current.paused) return;
              updateDraftFile(targetSessionId, fileId, { progress: pct, uploadId });
            },
          });
          if (!uploads.isCurrent(fileId, ctrl)) return;
          uploads.clear(fileId, ctrl);
          if (ctrl.signal.aborted) return;
          const current = getLiveFile();
          if (!current || current.paused) return;
          updateDraftFile(targetSessionId, fileId, {
            name: uploaded.name,
            size: uploaded.size,
            mime: uploaded.mime,
            path: uploaded.path,
            uploadId: uploaded.uploadId,
            progress: 100,
            uploading: false,
            paused: false,
            error: undefined,
          });
        } catch (err) {
          if (!uploads.isCurrent(fileId, ctrl)) return;
          uploads.clear(fileId, ctrl);
          const current = getLiveFile();
          if (!current) return;
          if (ctrl.signal.aborted || (err instanceof Error && err.name === "AbortError")) {
            updateDraftFile(targetSessionId, fileId, { uploading: false, paused: true });
            return;
          }
          const msg = err instanceof Error ? err.message : String(err);
          updateDraftFile(targetSessionId, fileId, {
            uploading: false,
            paused: false,
            error: msg,
          });
          pushToast("error", `上传 ${file.name || "文件"} 失败: ${msg}`);
        }
      })();
    },
    [conn, pushToast, updateDraftFile],
  );

  const pauseFileUpload = useCallback(
    (fileId: string) => {
      conn.uploads.abort(fileId);
      updateDraftFile(sessionId, fileId, { uploading: false, paused: true });
    },
    [conn, sessionId, updateDraftFile],
  );

  const cancelAndRemoveFile = useCallback(
    (fileId: string) => {
      conn.uploads.abort(fileId);
      removeDraftFile(sessionId, fileId);
    },
    [conn, removeDraftFile, sessionId],
  );

  const handleFiles = async (files: FileList | File[]) => {
    const targetSid = sessionId;
    const all = Array.from(files);
    for (const f of all) {
      if (isSupportedVisionImage(f)) {
        beginPendingImageAdd(targetSid);
        try {
          const prepared = await prepareImageAttachment(f);
          const previewUrl = URL.createObjectURL(f);
          addDraftImage(targetSid, { ...prepared, previewUrl });
        } catch (err) {
          pushToast("error", `处理图片失败: ${err instanceof Error ? err.message : String(err)}`);
        } finally {
          endPendingImageAdd(targetSid);
        }
        continue;
      }

      const id = newClientMsgId();
      const uploadId = generateUploadId();
      addDraftFile(sessionId, {
        id,
        uploadId,
        name: f.name || "upload.bin",
        size: f.size,
        mime: f.type || "application/octet-stream",
        lastModified: f.lastModified,
        uploading: true,
        progress: 0,
        paused: false,
        fileRef: f,
      });
      startFileUpload(sessionId, id, f, uploadId);
    }
  };

  const insertTextIntoDraft = (
    snippet: string,
    opts?: {
      targetEl?: HTMLTextAreaElement | null;
      selStart?: number | null;
      selEnd?: number | null;
    },
  ) => {
    const activeQueue = currentEdit();
    const latestText = activeQueue
      ? activeQueue.text
      : (useAppStore.getState().drafts[sessionId]?.text ?? "");
    const ta =
      opts?.targetEl ?? (expandedEditorOpen ? expandedTextareaRef.current : textareaRef.current);
    const start =
      typeof opts?.selStart === "number"
        ? opts.selStart
        : ta && typeof ta.selectionStart === "number"
          ? ta.selectionStart
          : latestText.length;
    const end =
      typeof opts?.selEnd === "number"
        ? opts.selEnd
        : ta && typeof ta.selectionEnd === "number"
          ? ta.selectionEnd
          : start;
    const before = latestText.slice(0, start);
    const after = latestText.slice(end);
    const nextText = `${before}${snippet}${after}`;
    const nextCaret = before.length + snippet.length;
    if (activeQueue) {
      setQueueEdit(sessionId, { ...activeQueue, text: nextText });
    } else {
      setDraftText(sessionId, nextText);
    }
    if (ta) {
      requestAnimationFrame(() => {
        ta.focus();
        ta.setSelectionRange(nextCaret, nextCaret);
      });
    }
  };

  const handleDroppedFiles = async (fileList: FileList | File[]) => {
    if (fileList.length === 0) return;
    if (currentEdit()) {
      pushToast("info", "编辑队列消息期间暂不支持拖入图片/文件");
      return;
    }
    // Electron may also provide a local path. Only the uploaded file is visible to a remote host.
    await handleFiles(fileList);
    textareaRef.current?.focus();
  };

  const handleComposerPaste = (
    e: React.ClipboardEvent<HTMLTextAreaElement>,
    targetEl: HTMLTextAreaElement | null,
  ) => {
    const clipData = e.clipboardData;
    const items = clipData?.items ? Array.from(clipData.items) : [];
    const pasted: File[] = [];
    for (const it of items) {
      if (it.kind === "file") {
        const f = it.getAsFile();
        if (f) pasted.push(f);
      }
    }
    if (pasted.length > 0) {
      e.preventDefault();
      if (currentEdit()) {
        pushToast("info", "编辑队列消息期间暂不支持粘贴图片/文件");
        return;
      }
      void handleFiles(pasted);
      return;
    }

    const desktopBridge = typeof window !== "undefined" ? window.praxisDesktop : undefined;
    if (!desktopBridge) return;

    const plainText = clipData?.getData("text/plain") ?? "";
    const hasStringItem = Boolean(plainText) || items.some((it) => it.kind === "string");
    if (hasStringItem) return;

    e.preventDefault();
    const capturedSessionId = sessionId;
    const capturedQueueSeq = currentEdit()?.seq;
    const selStart = targetEl?.selectionStart ?? null;
    const selEnd = targetEl?.selectionEnd ?? null;
    beginPendingImageAdd(capturedSessionId);
    void desktopBridge
      .readClipboard()
      .then((clip) => {
        if (sessionIdRef.current !== capturedSessionId) return;
        if (clip.hasImage && clip.imageDataUrl) {
          if (currentEdit()) {
            pushToast("info", "编辑队列消息期间暂不支持粘贴图片/文件");
            return;
          }
          const imgFile = dataUrlToFile(clip.imageDataUrl, "clipboard-image.png");
          if (imgFile) {
            return handleFiles([imgFile]);
          }
        }
        if (clip.text) {
          if (currentEdit()?.seq !== capturedQueueSeq) return;
          insertTextIntoDraft(clip.text, { targetEl, selStart, selEnd });
        }
      })
      .catch(() => {
        // Ignore clipboard IPC failures
      })
      .finally(() => {
        endPendingImageAdd(capturedSessionId);
      });
  };

  const handleDroppedFilesRef = useRef(handleDroppedFiles);
  handleDroppedFilesRef.current = handleDroppedFiles;
  const handleFilesRef = useRef(handleFiles);
  handleFilesRef.current = handleFiles;

  useEffect(() => {
    const onGlobalDropFiles = (e: Event) => {
      const ce = e as CustomEvent<{ files?: File[]; sessionId?: string; isPrimary?: boolean }>;
      const targetIsPrimary = ce.detail?.isPrimary;
      if (targetIsPrimary !== undefined && targetIsPrimary !== isPrimary) return;
      const targetSid = ce.detail?.sessionId;
      if (targetSid ? targetSid !== sessionId : !isPrimary) return;
      const dropped = ce.detail?.files;
      if (dropped && dropped.length > 0) {
        void handleDroppedFilesRef.current(dropped);
      }
    };
    window.addEventListener("praxis:drop-files", onGlobalDropFiles);
    return () => window.removeEventListener("praxis:drop-files", onGlobalDropFiles);
  }, [isPrimary, sessionId]);

  const pendingAttachId = useAppStore((s) => {
    if (!isPrimary) return null;
    const match = s.pendingComposerAttaches.find(
      (item) => item.sessionId === sessionId || !item.sessionId,
    );
    return match?.id ?? null;
  });

  const applyAttachItem = useCallback(
    async (
      capturedSessionId: string,
      detail: {
        text?: string;
        imageDataUrl?: string;
        imageName?: string;
        autoSend?: boolean;
      },
    ) => {
      if (sessionIdRef.current !== capturedSessionId) return;

      if (detail.imageDataUrl) {
        const imgFile = dataUrlToFile(
          detail.imageDataUrl,
          detail.imageName || "attached-image.png",
        );
        if (imgFile) {
          if (sessionIdRef.current !== capturedSessionId) return;
          await handleFilesRef.current([imgFile]);
          if (sessionIdRef.current !== capturedSessionId) return;
        }
      }

      if (typeof detail.text === "string" && detail.text.length > 0) {
        // Quoted or attached content appends to the draft; it never replaces the
        // existing draft or an in-progress queue edit.
        const curText = conn.store.getState().drafts[capturedSessionId]?.text ?? "";
        setDraftText(capturedSessionId, mergeDraftText(curText, detail.text));
      }

      requestAnimationFrame(() => {
        if (sessionIdRef.current !== capturedSessionId) return;
        const ta = textareaRef.current;
        if (ta) {
          ta.focus();
          const len = ta.value.length;
          ta.setSelectionRange(len, len);
        }
      });

      if (detail.autoSend) {
        const latestDraft = conn.store.getState().drafts[capturedSessionId] ?? EMPTY_DRAFT;
        const hasPendingUploads = (latestDraft.files ?? EMPTY_FILES).some((f) => f.uploading);
        if (
          !hasPendingUploads &&
          (conn.store.getState().pendingImageAddsBySession[capturedSessionId] ?? 0) === 0 &&
          sessionIdRef.current === capturedSessionId
        ) {
          void sendActionRef.current("auto");
        }
      }
    },
    [setDraftText],
  );
  const applyAttachItemRef = useRef(applyAttachItem);
  applyAttachItemRef.current = applyAttachItem;

  useEffect(() => {
    if (!isPrimary || !pendingAttachId) return;
    const capturedSessionId = sessionId;
    const items = useAppStore.getState().consumeComposerAttachesFor(capturedSessionId);
    if (items.length === 0) return;

    void (async () => {
      for (const item of items) {
        if (sessionIdRef.current !== capturedSessionId) return;
        await applyAttachItemRef.current(capturedSessionId, item);
      }
    })();
  }, [isPrimary, pendingAttachId, sessionId]);

  useEffect(() => {
    if (!isPrimary) return;
    const onAttachPrompt = (e: Event) => {
      if (!isPrimary) return;
      const ce = e as CustomEvent<{
        sessionId?: string;
        text?: string;
        imageDataUrl?: string;
        imageName?: string;
        autoSend?: boolean;
      }>;
      const detail = ce.detail;
      if (!detail) return;
      const targetSid = detail.sessionId;
      if (targetSid && targetSid !== sessionId) return;
      const capturedSessionId = sessionId;
      void applyAttachItemRef.current(capturedSessionId, detail);
    };
    window.addEventListener("praxis:composer-attach-prompt", onAttachPrompt);
    return () => window.removeEventListener("praxis:composer-attach-prompt", onAttachPrompt);
  }, [isPrimary, sessionId]);

  const selectModel = async (modelKey: string) => {
    if (!modelKey || modelBusy) return;
    setModelBusy(true);
    try {
      const res = await rpc.call("control/apply", {
        session_id: sessionId,
        workspace,
        control: { set_model: modelKey },
      });
      pushToast("ok", res.report || `已切换模型至 ${modelKey}`);
      onRefreshSession();
      setModelMenuOpen(false);
      setModelSearch("");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setModelBusy(false);
    }
  };

  const selectSetting = async (control: { set_effort: string } | { set_fast: boolean | null }) => {
    if (effortBusy) return;
    setEffortBusy(true);
    try {
      const res = await rpc.call("control/apply", {
        session_id: sessionId,
        workspace,
        control,
      });
      pushToast("ok", res.report || "已更新会话设置");
      onRefreshSession();
      setEffortMenuOpen(false);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setEffortBusy(false);
    }
  };

  const selectAcpConfig = async (
    opt: AcpConfigOption,
    choice: AcpConfigChoice,
    kind: "model" | "effort" | "mode",
  ) => {
    const busy =
      kind === "model" ? modelBusy : kind === "effort" ? effortBusy : modeBusy;
    if (busy) return;
    const setBusy =
      kind === "model"
        ? setModelBusy
        : kind === "effort"
          ? setEffortBusy
          : setModeBusy;
    setBusy(true);
    try {
      const res = await applyAcpConfigOption(sessionId, opt.id, choice.value);
      const kindLabel =
        opt.name || (kind === "model" ? "模型" : kind === "effort" ? "推理强度" : "工作模式");
      pushToast("ok", res.report || `已切换${kindLabel}至 ${choice.name}`);
      onRefreshSession();
      if (kind === "model") {
        setModelMenuOpen(false);
        setModelSearch("");
      } else if (kind === "effort") {
        setEffortMenuOpen(false);
      } else {
        setModeMenuOpen(false);
      }
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const sendAction = async (mode: SendMode) => {
    if (useAppStore.getState().submittingSessions.has(sessionId)) return;

    // Editing an existing queued item in place (isolated from draft text/files/images/comments).
    // The host is re-read before replacing: if the item already started or another device
    // changed it, the edit is kept as a new draft without overwriting the original draft.
    if (queueEdit) {
      const editingQueueSeq = queueEdit.seq;
      const editedText = editingQueueText.trim();
      if (!editedText) return;
      const warning = compactSendWarning(editedText, "queue", false, false);
      if (warning) {
        pushToast("warn", warning);
        return;
      }
      setComposerSubmitting(sessionId, true);
      try {
        const p = await conn.sync.refreshPending(sessionId);
        const status = queueEditStatus(
          p.pending,
          editingQueueSeq,
          queueEdit.original,
        );
        if (status !== "ok") {
          const priorDraft = conn.store.getState().drafts[sessionId]?.text ?? "";
          setDraftText(sessionId, mergeDraftText(priorDraft, editedText));
          setQueueEdit(sessionId, undefined);
          setExpandedEditorOpen(false);
          setQueueEditConflict({
            seq: editingQueueSeq,
            text: editedText,
            reason: status,
            priorDraft,
          });
          pushToast(
            "warn",
            status === "started"
              ? `待交付消息 #${editingQueueSeq} 已开始执行，改动已保留为新草稿`
              : `待交付消息 #${editingQueueSeq} 已在其他端修改，改动已保留为新草稿`,
          );
          return;
        }
        await sendComposerMessage("inbox/queue", {
          session_id: sessionId,
          workspace,
          text: editedText,
          replaces: editingQueueSeq,
          preserve_paused: true,
        });
        setQueueEdit(sessionId, undefined);
        void conn.sync.refreshPending(sessionId).catch(() => pushToast("warn", "收件箱刷新失败"));
        pushToast("ok", "已更新待交付消息");
        setExpandedEditorOpen(false);
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        setComposerSubmitting(sessionId, false);
      }
      return;
    }

    const latestDraft = conn.store.getState().drafts[sessionId] ?? EMPTY_DRAFT;
    const latestDraftFiles = latestDraft.files ?? EMPTY_FILES;
    const latestDraftComments = latestDraft.comments ?? EMPTY_COMMENTS;
    const latestHasUploadingFiles = latestDraftFiles.some((f) => f.uploading);
    const latestReadyDraftFiles = latestDraftFiles.filter(
      (f) => !f.uploading && !f.paused && !f.error && Boolean(f.path),
    );

    if ((useAppStore.getState().pendingImageAddsBySession[sessionId] ?? 0) > 0) {
      pushToast("info", "图片仍在处理中，请稍候");
      return;
    }
    if (latestHasUploadingFiles) {
      pushToast("info", "文件仍在上传中，请稍候");
      return;
    }
    const submittedText = latestDraft.text;
    const submittedImages = latestDraft.images.slice();
    const rawText = submittedText.trim();
    const remotePrompt = acpCommands ? acpCommandPrompt(submittedText, acpCommands) : null;
    const acpSteer = isAcp && live.busy && mode === "auto" && remotePrompt === null
      ? parseAcpSteer(rawText, live.pending)
      : null;
    if (acpSteer && !acpSteer.text) {
      pushToast("warn", acpSteer.replaces === undefined
        ? "请在 /steer 后输入补充内容"
        : `找不到待交付消息 #${acpSteer.replaces}`);
      return;
    }
    const message = acpSteer?.text ?? remotePrompt ?? rawText;
    const commentsBlock = formatDraftComments(latestDraftComments);
    const textWithComments = commentsBlock
      ? message
        ? `${message}\n\n${commentsBlock}`
        : commentsBlock
      : message;
    const text = composeTextWithFiles(textWithComments, latestDraftFiles);
    const images = submittedImages.map(({ mime, data, name }) => ({ mime, data, name }));
    if (!text && images.length === 0) return;

    const sentFileIds = new Set(latestReadyDraftFiles.map((f) => f.id));
    const sentCommentIds = new Set(latestDraftComments.map((c) => c.id));

    const finishSentDraft = () => {
      consumeSubmittedDraft(sessionId, {
        text: submittedText,
        images: submittedImages,
        fileIds: sentFileIds,
        commentIds: sentCommentIds,
      });
      const remainingUnfinished = (
        useAppStore.getState().drafts[sessionId]?.files ?? EMPTY_FILES
      ).filter((f) => f.paused || Boolean(f.error));
      if (remainingUnfinished.length > 0) {
        pushToast(
          "info",
          `已保留 ${remainingUnfinished.length} 个未完成上传的附件，可继续上传或移除`,
        );
      }
    };

    setComposerSubmitting(sessionId, true);
    try {
      const warning = compactSendWarning(
        message, remotePrompt && live.paused && mode === "auto" ? "queue" : mode, live.busy,
        images.length > 0 || latestReadyDraftFiles.length > 0 || latestDraftComments.length > 0,
      );
      if (warning) {
        pushToast("warn", warning);
        return;
      }
      // Slash commands or !sh / !py
      if (
        acpSteer === null &&
        remotePrompt === null &&
        mode === "auto" &&
        latestReadyDraftFiles.length === 0 &&
        latestDraftComments.length === 0 &&
        (rawText.startsWith("/") || rawText.startsWith("!sh ") || rawText.startsWith("!py "))
      ) {
        let consumedImages = false;
        let keepDraft = false;
        const handled = await executeSlashOrBang(rawText, {
          sessionId,
          workspace,
          busy: live.busy,
          turnId: live.turnId,
          isAcp,
          currentMode,
          images,
          onConsumeImages: () => {
            consumedImages = true;
          },
          onKeepDraft: () => {
            keepDraft = true;
          },
          onStartBtw,
          onRefreshSession,
          onJumpToSeq,
          onOpenPermissions,
        });
        if (handled) {
          if (!keepDraft) {
            pushComposerHistory(rawText);
            setHistoryIdx(null);
            consumeSubmittedDraft(sessionId, {
              text: submittedText,
              images: consumedImages ? submittedImages : undefined,
            });
            setQueueEditConflict(null);
          }
          return;
        }
      }

      const effectiveMode = acpSteer && !queueOnly ? "steer" : resolveSendMode(mode, live);
      const common = { session_id: sessionId, images: images.length > 0 ? images : undefined };
      if (effectiveMode === "start") {
        await sendComposerMessage("turn/start", { ...common, workspace, turn: { message: text } });
      } else if (effectiveMode === "queue") {
        await sendComposerMessage("inbox/queue", { ...common, workspace, text, replaces: acpSteer?.replaces });
        if (acpSteer) pushToast("ok", "已提交排队，ACP 不插入当前回合");
      } else {
        await sendComposerMessage(effectiveMode === "steer" ? "inbox/steer" : "inbox/redirect", {
          ...common,
          text,
          replaces: acpSteer?.replaces,
          turn_id: live.turnId,
        });
      }
      if (rawText) pushComposerHistory(rawText);
      setHistoryIdx(null);
      finishSentDraft();
      setQueueEditConflict(null);
      if ((useAppStore.getState().drafts[sessionId]?.text ?? "") === "") {
        setExpandedEditorOpen(false);
      }
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setComposerSubmitting(sessionId, false);
    }
  };

  const sendActionRef = useRef(sendAction);
  sendActionRef.current = sendAction;

  const sendBtwFromDraft = () => {
    const submittedText = draft.text;
    const text = submittedText.trim();
    if (!text || live.btw.requestId) return;
    pushComposerHistory(text);
    setHistoryIdx(null);
    consumeSubmittedDraft(sessionId, { text: submittedText });
    onStartBtw(text);
  };

  const cancelTurn = useCallback(async () => {
    try {
      await rpc.call("turn/cancel", { session_id: sessionId, turn_id: live.turnId });
      pushToast("info", "已请求取消回合");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  }, [sessionId, live.turnId, pushToast]);

  const closeComposerOverlays = useCallback(() => {
    let closed = false;
    if (redirectConfirm) {
      setRedirectConfirm(null);
      closed = true;
    }
    if (moreMenuOpen) {
      setMoreMenuOpen(false);
      closed = true;
    }
    if (modelMenuOpen) {
      setModelMenuOpen(false);
      closed = true;
    }
    if (effortMenuOpen) {
      setEffortMenuOpen(false);
      closed = true;
    }
    if (modeMenuOpen) {
      setModeMenuOpen(false);
      closed = true;
    }
    if (openExtraOptId !== null) {
      setOpenExtraOptId(null);
      closed = true;
    }
    if (schedulePopoverOpen) {
      setSchedulePopoverOpen(false);
      closed = true;
    }
    if (expandedEditorOpen) {
      setExpandedEditorOpen(false);
      closed = true;
    }
    if (closed) {
      requestAnimationFrame(() => textareaRef.current?.focus());
    }
    return closed;
  }, [
    redirectConfirm,
    moreMenuOpen,
    modelMenuOpen,
    effortMenuOpen,
    modeMenuOpen,
    openExtraOptId,
    schedulePopoverOpen,
    expandedEditorOpen,
  ]);

  // Web Esc closes overlays, exits queue edit, and restores focus. It never cancels a turn.
  useEffect(() => {
    if (!isPrimary) return;
    if (
      editingQueueSeq === null &&
      !redirectConfirm &&
      !moreMenuOpen &&
      !expandedEditorOpen &&
      !schedulePopoverOpen &&
      !modelMenuOpen &&
      !effortMenuOpen &&
      !modeMenuOpen &&
      openExtraOptId === null
    ) {
      return;
    }
    const onWindowKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      if (document.querySelector("dialog[open], [data-drawer-overlay]")) return;
      if (e.target === textareaRef.current || e.target === expandedTextareaRef.current) return;
      if (useAppStore.getState().activeModal) return;
      if (lightboxImage) return;
      if (expandedEditorOpen) {
        e.preventDefault();
        setExpandedEditorOpen(false);
        requestAnimationFrame(() => textareaRef.current?.focus());
        return;
      }
      if (document.body.querySelector('[role="dialog"][aria-modal="true"]')) return;
      if (slashMatches.length > 0 || atFiles.length > 0 || skillMatches.length > 0) return;
      const activeEl = document.activeElement as HTMLElement | null;
      if (
        activeEl &&
        activeEl !== document.body &&
        (activeEl.tagName === "INPUT" ||
          activeEl.tagName === "TEXTAREA" ||
          activeEl.tagName === "SELECT" ||
          activeEl.isContentEditable ||
          Boolean(activeEl.closest(".monaco-editor")))
      ) {
        return;
      }
      if (closeComposerOverlays()) {
        e.preventDefault();
        return;
      }
      if (editingQueueSeq !== null) {
        e.preventDefault();
        cancelEditQueueItem();
        requestAnimationFrame(() => textareaRef.current?.focus());
      }
    };
    window.addEventListener("keydown", onWindowKey);
    return () => window.removeEventListener("keydown", onWindowKey);
  }, [
    isPrimary,
    editingQueueSeq,
    redirectConfirm,
    moreMenuOpen,
    expandedEditorOpen,
    schedulePopoverOpen,
    modelMenuOpen,
    effortMenuOpen,
    modeMenuOpen,
    openExtraOptId,
    lightboxImage,
    slashMatches.length,
    atFiles.length,
    skillMatches.length,
    cancelEditQueueItem,
    closeComposerOverlays,
  ]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;

    if (e.key === "Escape") {
      if (slashMatches.length > 0) {
        e.preventDefault();
        setSlashDismissed(true);
        return;
      }
      if (atFiles.length > 0) {
        e.preventDefault();
        setAtFiles([]);
        return;
      }
      if (skillMatches.length > 0) {
        e.preventDefault();
        setSkillDismissed(true);
        return;
      }
      if (closeComposerOverlays()) {
        e.preventDefault();
        return;
      }
      if (editingQueueSeq !== null) {
        e.preventDefault();
        cancelEditQueueItem();
        return;
      }
      // No overlay: Esc leaves the draft and turn alone; use the Stop button to cancel.
    }

    if (slashMatches.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSlashIndex((i) => (i + 1) % slashMatches.length);
        setSlashNavigated(true);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setSlashIndex((i) => (i - 1 + slashMatches.length) % slashMatches.length);
        setSlashNavigated(true);
        return;
      }
      const completeHighlighted = () => {
        const picked = slashMatches[slashIndex] ?? slashMatches[0];
        if (picked) {
          setDraftText(sessionId, picked.needsArg ? `${picked.name} ` : picked.name);
          setSlashIndex(0);
          setSlashNavigated(false);
        }
      };
      if (e.key === "Tab") {
        e.preventDefault();
        completeHighlighted();
        return;
      }
      if (e.key === "Enter" && !e.shiftKey) {
        const shouldComplete =
          !slashInfo?.exact ||
          slashNavigated ||
          (Boolean(slashInfo.exact.needsArg) && !slashInfo.hasSpace);
        if (shouldComplete) {
          e.preventDefault();
          completeHighlighted();
          return;
        }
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
          const next = activeInputText.replace(/@([^\s]*)$/, `@${picked} `);
          setActiveInputText(next);
          setAtFiles([]);
        }
        return;
      }
    }

    if (skillMatches.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSkillIndex((i) => (i + 1) % skillMatches.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setSkillIndex((i) => (i - 1 + skillMatches.length) % skillMatches.length);
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        e.preventDefault();
        const picked = skillMatches[skillIndex] ?? skillMatches[0];
        if (picked) {
          applySkillCompletion(picked.name);
        }
        return;
      }
    }

    // Input history recall: ArrowUp on line 1 (or empty), ArrowDown only when browsing history on last line
    const el = textareaRef.current;
    if (
      !isEditingQueue &&
      e.key === "ArrowUp" &&
      !e.shiftKey &&
      composerHistory.length > 0 &&
      (draft.text === "" || historyIdx !== null) &&
      (!el || draft.text === "" || isCursorOnFirstLine(el))
    ) {
      e.preventDefault();
      const nextIdx =
        historyIdx === null ? composerHistory.length - 1 : Math.max(0, historyIdx - 1);
      setHistoryIdx(nextIdx);
      setDraftText(sessionId, composerHistory[nextIdx]);
      return;
    }
    if (
      !isEditingQueue &&
      e.key === "ArrowDown" &&
      !e.shiftKey &&
      historyIdx !== null &&
      (!el || isCursorOnLastLine(el))
    ) {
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

    if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "e") {
      e.preventDefault();
      setExpandedEditorOpen(true);
      return;
    }

    if (e.key === "Enter" && !e.shiftKey && !isCoarse) {
      e.preventDefault();
      void sendAction("auto");
    }
  };

  const togglePauseQueue = async () => {
    try {
      await conn.sync.refreshPending(sessionId, conn.client.call(live.paused ? "inbox/resume" : "inbox/pause", {
        session_id: sessionId,
        workspace,
      }));
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const moveQueueItem = async (seq: number, before: number | null) => {
    try {
      await conn.sync.refreshPending(sessionId, conn.client.call("inbox/move", {
        session_id: sessionId, workspace, seq, before,
      }));
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const dismissQueueItem = async (seq: number) => {
    try {
      await conn.client.call("inbox/dismiss", { session_id: sessionId, seq });
      void conn.sync.refreshPending(sessionId).catch(() => pushToast("warn", "收件箱刷新失败"));
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const routeItem = async (item: InboxEntry, mode: "steer" | "queue") => {
    try {
      const params = { session_id: sessionId, text: item.text, replaces: item.seq };
      if (mode === "queue") {
        const result = await sendComposerMessage("inbox/queue", { ...params, workspace });
        pushToast("ok", result.turn_id ? `已开始处理 #${item.seq}` : `已将 #${item.seq} 排队`);
      } else {
        const result = await sendComposerMessage("inbox/steer", { ...params, turn_id: live.turnId });
        if (result.retained) pushToast("info", "回合已停止接收补充，消息已保留");
        else pushToast("ok", `已将 #${item.seq} 转为下一步补充`);
      }
      void conn.sync.refreshPending(sessionId).catch(() => pushToast("warn", "收件箱刷新失败"));
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const deliveryActions = (item: InboxEntry) => {
    if (item.from && !item.can_route) return null;
    const style = "inline-flex min-h-7 items-center rounded px-2 text-[11px] font-medium hover:bg-[var(--bg-hover)] sm:min-h-6 sm:px-1";
    return <>
      {live.busy && !queueOnly && (item.retained || item.kind !== "steer" || item.target_turn !== live.turnId) && (
        <button type="button" className={style} style={{ color: "var(--warn)" }} title="Steer · 补充到当前回合，不中断工具" onClick={() => void routeItem(item, "steer")}>
          下一步补充
        </button>
      )}
      {(item.retained || item.kind === "steer" || item.kind === "inject") && (
        <button type="button" className={style} style={{ color: "var(--accent)" }} onClick={() => void routeItem(item, "queue")}>
          {live.busy || live.paused ? "转为排队" : "开始处理"}
        </button>
      )}
      {live.busy && !queueOnly && (item.retained || item.kind !== "redirect") && (
        <button type="button" className={style} style={{ color: "var(--accent)" }} title="确认后停止当前回合并执行此消息"
          onClick={() => setRedirectConfirm({ text: item.text, signature: "", replaces: item.seq, turnId: live.turnId })}>
          打断并改做
        </button>
      )}
    </>;
  };

  const inboxText = (item: InboxEntry, retained: boolean) => (
    <>
      <span className="max-w-[38%] shrink-0 truncate font-medium" title={item.from ?? undefined} style={{ color: item.from ? "var(--signal)" : "var(--text-muted)" }}>
        {messageSender(item.from, item.from_name) ?? "你"}
      </span>
      <button type="button" disabled={!!item.from}
        className={`min-w-0 flex-1 text-left enabled:hover:underline ${retained ? "whitespace-pre-wrap break-words" : "truncate"}`}
        title={item.from ? item.text : "点击载入输入框编辑"} onClick={() => startEditQueueItem(item)}>
        {item.text}
      </button>
    </>
  );

  const promoteQueueItemToBtw = (item: InboxEntry) => {
    const copy = !!item.from || !!item.images?.length;
    onStartBtw(item.text, copy ? undefined : () => void dismissQueueItem(item.seq));
  };

  const confirmQueueRedirect = async (text: string, replaces: number, turnId?: string | null) => {
    setComposerSubmitting(sessionId, true);
    try {
      await sendComposerMessage("inbox/redirect", {
        session_id: sessionId,
        text,
        turn_id: turnId,
        replaces,
      });
      void conn.sync.refreshPending(sessionId).catch(() => pushToast("warn", "收件箱刷新失败"));
      pushToast("ok", `已打断当前回合并改为 #${replaces} 的内容`);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setComposerSubmitting(sessionId, false);
    }
  };

  // Only undo the merge we added when the draft is still exactly that merge.
  // Anything typed after the conflict is kept.
  const dropConflictTextFromDraft = (conflict: {
    priorDraft: string;
    text: string;
  }) => {
    const merged = mergeDraftText(conflict.priorDraft, conflict.text);
    const current = useAppStore.getState().drafts[sessionId]?.text ?? "";
    if (current === merged) setDraftText(sessionId, conflict.priorDraft);
  };

  const resolveQueueEditConflict = async (action: "steer" | "fork") => {
    const conflict = queueEditConflict;
    if (!conflict) return;
    const text = conflict.text.trim();
    if (!text) {
      setQueueEditConflict(null);
      return;
    }
    setComposerSubmitting(sessionId, true);
    try {
      if (action === "steer") {
        if (queueOnly) {
          pushToast("warn", "ACP 会话仅支持排队，不能作为下一步补充");
          return;
        }
        if (live.busy) {
          await sendComposerMessage("inbox/steer", {
            session_id: sessionId,
            text,
            turn_id: live.turnId,
          });
          dropConflictTextFromDraft(conflict);
          setQueueEditConflict(null);
          pushToast("ok", "已作为下一步补充发送");
        } else {
          setQueueEditConflict(null);
          pushToast("info", "当前没有运行中的回合，内容保留在草稿中");
          requestAnimationFrame(() => textareaRef.current?.focus());
        }
        return;
      }
      const forked = await rpc.call("session/fork", {
        session_id: sessionId,
        workspace,
        prompt: text,
      });
      dropConflictTextFromDraft(conflict);
      setQueueEditConflict(null);
      useAppStore.getState().selectSession(forked.session_id, {
        workspace: forked.workspace || workspace,
      });
      onRefreshSession();
      pushToast("ok", "已分叉新会话并带入该改动");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setComposerSubmitting(sessionId, false);
    }
  };

  const handleQueueDrop = (targetSeq: number, pos: "before" | "after") => {
    const dragged = dragSeq;
    setDragSeq(null);
    setDropTarget(null);
    if (dragged === null || dragged === targetSeq) return;
    const list = ordered;
    const fromIdx = list.findIndex((x) => x.seq === dragged);
    const targetIdx = list.findIndex((x) => x.seq === targetSeq);
    if (fromIdx < 0 || targetIdx < 0) return;
    const insertIdx = pos === "before" ? targetIdx : targetIdx + 1;
    if (insertIdx === fromIdx || insertIdx === fromIdx + 1) return;
    const beforeSeq = insertIdx < list.length ? list[insertIdx].seq : null;
    if (beforeSeq === dragged) return;
    void moveQueueItem(dragged, beforeSeq);
  };

  const isExternalFileDrag = (e: React.DragEvent) =>
    dragSeq === null && Array.from(e.dataTransfer.types).includes("Files");

  const renderAttachmentsRow = (keyPrefix: string) => {
    if (draft.images.length === 0 && draftFiles.length === 0 && pendingImageAdds === 0) return null;
    return (
      <div className="mb-2 flex flex-wrap items-center gap-2">
        {pendingImageAdds > 0 && (
          <div
            className="inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs"
            style={{
              borderColor: "var(--border-default)",
              background: "var(--bg-elevated)",
              color: "var(--text-secondary)",
            }}
          >
            <Loader2 size={13} className="shrink-0 animate-spin" style={{ color: "var(--accent)" }} />
            <span>正在处理图片…</span>
          </div>
        )}
        {draft.images.map((img, i) => (
          <div
            key={`${keyPrefix}-img-${img.previewUrl}-${i}`}
            className="relative overflow-hidden rounded border"
            style={{ borderColor: "var(--border-default)" }}
          >
            <button
              type="button"
              onClick={() => setLightboxImage({ url: img.previewUrl, name: img.name ?? undefined })}
              className="block cursor-zoom-in transition-opacity hover:opacity-90"
              title="点击放大预览"
            >
              <img
                src={img.previewUrl}
                alt={img.name || "attachment"}
                className="h-14 w-auto object-cover"
              />
            </button>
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
        {draftFiles.map((file) => {
          const pct = Math.max(0, Math.min(100, file.progress ?? 0));
          const showProgress = Boolean(file.uploading || file.paused);
          const hasError = Boolean(file.error);
          return (
            <div
              key={`${keyPrefix}-file-${file.id}`}
              className="relative inline-flex max-w-[300px] items-center gap-1.5 overflow-hidden rounded-lg border px-2.5 py-1.5 text-xs"
              style={{
                borderColor: hasError
                  ? "var(--danger)"
                  : file.paused
                    ? "var(--warn)"
                    : "var(--border-default)",
                background: hasError ? "var(--danger-soft)" : "var(--bg-elevated)",
                color: "var(--text-primary)",
              }}
              title={
                file.error
                  ? `${file.name}\n错误: ${file.error}`
                  : file.path
                    ? `${file.name}\n${file.path}`
                    : file.name
              }
            >
              {file.uploading ? (
                <Loader2 size={13} className="shrink-0 animate-spin" style={{ color: "var(--accent)" }} />
              ) : hasError ? (
                <AlertTriangle size={13} className="shrink-0" style={{ color: "var(--danger)" }} />
              ) : (
                <FileText
                  size={13}
                  className="shrink-0"
                  style={{ color: file.paused ? "var(--warn)" : "var(--accent)" }}
                />
              )}
              <button
                type="button"
                disabled={!file.path}
                {...(file.path && fileDrag(workspace, file.path, file.name))}
                onClick={() => {
                  if (file.path) openWorkspaceFile({ workspace, path: file.path });
                }}
                className="min-w-0 truncate text-left hover:underline disabled:no-underline"
              >
                {file.name}
              </button>
              <span
                className="mono tabular shrink-0 text-[10px]"
                style={{
                  color: hasError
                    ? "var(--danger)"
                    : file.paused
                      ? "var(--warn)"
                      : "var(--text-muted)",
                }}
              >
                {file.uploading
                  ? `${pct}%`
                  : file.paused
                    ? `已暂停 ${pct}%`
                    : hasError
                      ? "失败"
                      : formatFileSize(file.size)}
              </span>
              {file.uploading && (
                <button
                  type="button"
                  onClick={() => pauseFileUpload(file.id)}
                  className="shrink-0 rounded p-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ color: "var(--text-secondary)" }}
                  title="暂停上传"
                  aria-label="暂停上传"
                >
                  <Pause size={11} />
                </button>
              )}
              {(file.paused || hasError) && file.fileRef && (
                <button
                  type="button"
                  onClick={() => startFileUpload(sessionId, file.id, file.fileRef!, file.uploadId)}
                  className="shrink-0 rounded p-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ color: "var(--accent)" }}
                  title={hasError ? "重试上传（断点续传）" : "继续上传"}
                  aria-label={hasError ? "重试上传" : "继续上传"}
                >
                  {hasError ? <RotateCcw size={11} /> : <Play size={11} />}
                </button>
              )}
              <button
                type="button"
                onClick={() => cancelAndRemoveFile(file.id)}
                className="ml-0.5 shrink-0 rounded p-0.5 hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-muted)" }}
                aria-label="移除文件"
              >
                <X size={11} />
              </button>
              {showProgress && (
                <div
                  className="pointer-events-none absolute inset-x-0 bottom-0 h-0.5"
                  style={{ background: "var(--border-subtle)" }}
                >
                  <div
                    className="h-full transition-all"
                    style={{
                      width: `${pct}%`,
                      background: file.paused ? "var(--warn)" : "var(--accent)",
                    }}
                  />
                </div>
              )}
            </div>
          );
        })}
      </div>
    );
  };

  const renderCommentChips = (keyPrefix: string) => {
    if (draftComments.length === 0) return null;
    return (
      <div className="mb-2 flex flex-wrap gap-1.5">
        {draftComments.map((c) => {
          const quoteSnippet = c.quote.trim().replace(/\s*\n+\s*/g, " ");
          return (
            <div
              key={`${keyPrefix}-comment-${c.id}`}
              className="inline-flex max-w-full items-center gap-1.5 rounded-lg border px-2 py-1 text-xs"
              style={{
                borderColor: "var(--accent-border)",
                background: "var(--accent-soft)",
                color: "var(--text-primary)",
              }}
              title={`${c.context ? `[${c.context}] ` : ""}引用：${c.quote}\n评论：${c.comment}`}
            >
              {c.messageSeq !== undefined && (
                <span
                  className="mono tabular shrink-0 rounded px-1 py-0.2 text-[10px] font-semibold"
                  style={{ background: "var(--bg-surface)", color: "var(--accent)" }}
                >
                  #{c.messageSeq}
                </span>
              )}
              {c.context && (
                <span
                  className="mono max-w-[120px] shrink-0 truncate rounded px-1 py-0.2 text-[10px] font-semibold"
                  style={{ background: "var(--bg-surface)", color: "var(--signal)" }}
                >
                  {c.context}
                </span>
              )}
              <span
                className="max-w-[140px] truncate text-[11px] italic"
                style={{ color: "var(--text-secondary)" }}
              >
                “{quoteSnippet}”
              </span>
              <span className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                →
              </span>
              <span className="max-w-[200px] truncate text-[11px] font-medium">
                {c.comment}
              </span>
              <button
                type="button"
                onClick={() => removeDraftComment(sessionId, c.id)}
                className="ml-0.5 shrink-0 rounded p-0.5 hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-muted)" }}
                title="移除评论"
                aria-label="移除评论"
              >
                <X size={11} />
              </button>
            </div>
          );
        })}
      </div>
    );
  };

  const hasSendableContent = isEditingQueue
    ? Boolean(editingQueueText.trim())
    : Boolean(draft.text.trim()) ||
      draft.images.length > 0 ||
      readyDraftFiles.length > 0 ||
      draftComments.length > 0;

  return (
    <div
      className="phone-composer px-2.5 pb-2 pt-1 sm:px-6 sm:pb-3 sm:pt-1.5"
      style={{
        background: "var(--bg-canvas)",
      }}
      onDragEnter={(e) => {
        if (!isExternalFileDrag(e)) return;
        e.preventDefault();
        dragDepthRef.current += 1;
        setIsDraggingFiles(true);
      }}
      onDragOver={(e) => {
        if (!isExternalFileDrag(e)) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "copy";
      }}
      onDragLeave={(e) => {
        if (!isExternalFileDrag(e)) return;
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
        if (dragDepthRef.current === 0) setIsDraggingFiles(false);
      }}
      onDrop={(e) => {
        dragDepthRef.current = 0;
        setIsDraggingFiles(false);
        if (dragSeq !== null) return;
        if (e.dataTransfer.files?.length) {
          e.preventDefault();
          e.stopPropagation();
          void handleDroppedFiles(Array.from(e.dataTransfer.files));
        }
      }}
    >
      <div className={`relative mx-auto ${chatWide ? "max-w-7xl" : "conversation-column"}`}>
        {/* Inline Pending Approval & Question Dock */}
        <InlineDecisionDock sessionId={sessionId} onRefreshSession={onRefreshSession} />

        {retained.length > 0 && (
          <details className="retained-inbox mb-2 text-xs" style={{ color: "var(--text-secondary)" }}>
            <summary className="cursor-pointer py-1">
              已保留 ({retained.length}) · 不会自动发送
            </summary>
            <div className="max-h-[min(9rem,18dvh)] space-y-1 overflow-y-auto overscroll-contain">
              {retained.map((item) => (
                <div key={item.seq} className="flex flex-col gap-1 rounded px-2 py-1 sm:flex-row sm:items-center" style={{ background: "var(--bg-elevated)" }}>
                  <div className="flex min-w-0 flex-1 items-start gap-2">
                    <span className="mono shrink-0" style={{ color: "var(--text-muted)" }}>#{item.seq}</span>
                    {inboxText(item, true)}
                  </div>
                  <div className="flex flex-wrap items-center justify-end gap-1">
                    {deliveryActions(item)}
                    <button type="button" style={{ color: "var(--text-muted)" }} onClick={() => void dismissQueueItem(item.seq)}>移除</button>
                  </div>
                </div>
              ))}
            </div>
          </details>
        )}

        {/* Pending Inbox Queue Bar */}
        {(queued.length > 0 || live.paused) && (
          <div
            className="pending-inbox mb-2 rounded-md border px-2 text-xs md:py-1"
            style={{
              borderColor: "var(--border-default)",
              background: "var(--bg-surface)",
            }}
          >
            <div className="flex items-center gap-1">
              <button
                type="button"
                disabled={!queued.length}
                aria-expanded={showQueueItems}
                onClick={() => setQueueExpanded((open) => !open)}
                className="flex min-h-11 flex-1 items-center gap-1 rounded text-left font-medium enabled:hover:bg-[var(--bg-hover)] md:min-h-7"
                style={{ color: "var(--text-secondary)" }}
              >
                {queued.length > 0 && (
                  <ChevronDown size={14} className={queueExpanded ? "" : "-rotate-90"} />
                )}
                收件箱待交付 ({queued.length}){live.paused ? " · 已暂停" : ""}
              </button>
              <button
                type="button"
                onClick={() => void togglePauseQueue()}
                className="inline-flex min-h-11 shrink-0 items-center gap-1 rounded px-1.5 hover:bg-[var(--bg-hover)] md:min-h-7"
                style={{ color: "var(--accent)" }}
              >
                {live.paused ? <Play size={12} /> : <Pause size={12} />}
                <span>{live.paused ? "恢复队列" : "暂停队列"}</span>
              </button>
            </div>
            <div className="max-h-[min(9rem,18dvh)] space-y-1 overflow-y-auto overscroll-contain empty:hidden mb-2 md:mb-1">
              {showQueueItems && queued.map((item) => {
                const idx = queuePositions.get(item.seq) ?? -1;
                const movable = idx >= 0 && (!item.from || item.can_route);
                const isDragging = dragSeq === item.seq;
                const dropBefore = dropTarget?.seq === item.seq && dropTarget.pos === "before";
                const dropAfter = dropTarget?.seq === item.seq && dropTarget.pos === "after";
                return (
                  <div
                    key={item.seq}
                    draggable={movable && !isCoarse}
                    onDragStart={(e) => {
                      setDragSeq(item.seq);
                      e.dataTransfer.effectAllowed = "move";
                      e.dataTransfer.setData("application/x-praxis-queue-seq", String(item.seq));
                    }}
                    onDragOver={(e) => {
                      if (dragSeq === null || idx < 0) return;
                      e.preventDefault();
                      e.stopPropagation();
                      const rect = e.currentTarget.getBoundingClientRect();
                      const pos = e.clientY - rect.top < rect.height / 2 ? "before" : "after";
                      setDropTarget((cur) =>
                        cur?.seq === item.seq && cur.pos === pos ? cur : { seq: item.seq, pos },
                      );
                    }}
                    onDragLeave={() => {
                      setDropTarget((cur) => (cur?.seq === item.seq ? null : cur));
                    }}
                    onDrop={(e) => {
                      if (dragSeq === null || idx < 0) return;
                      e.preventDefault();
                      e.stopPropagation();
                      const rect = e.currentTarget.getBoundingClientRect();
                      const pos = e.clientY - rect.top < rect.height / 2 ? "before" : "after";
                      handleQueueDrop(item.seq, pos);
                    }}
                    onDragEnd={() => {
                      setDragSeq(null);
                      setDropTarget(null);
                    }}
                    className="relative flex flex-col gap-1.5 rounded px-2 py-1.5 sm:flex-row sm:items-center sm:py-1"
                    style={{
                      background: "var(--bg-elevated)",
                      opacity: isDragging ? 0.5 : 1,
                      boxShadow: dropBefore
                        ? "inset 0 2px 0 0 var(--accent)"
                        : dropAfter
                          ? "inset 0 -2px 0 0 var(--accent)"
                          : undefined,
                    }}
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-1.5">
                      {movable && <span
                        className="shrink-0 cursor-grab opacity-50 hover:opacity-100 [@media(pointer:coarse)]:hidden"
                        style={{ color: "var(--text-muted)" }}
                        title="拖拽排序"
                      >
                        <GripVertical size={12} />
                      </span>}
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
                      {inboxText(item, false)}
                    </div>
                    <div className="flex shrink-0 flex-wrap items-center justify-end gap-1 sm:justify-start sm:gap-0.5">
                      {deliveryActions(item)}
                      {!queueOnly && (
                        <button
                          type="button"
                          onClick={() => void promoteQueueItemToBtw(item)}
                          className="inline-flex min-h-7 items-center rounded px-2 py-0.5 text-[10px] font-medium hover:bg-[var(--bg-hover)] sm:min-h-0 sm:px-1"
                          style={{ color: "var(--signal)" }}
                          title={item.from || item.images?.length ? "复制文字到旁白，保留原消息" : "旁白回答成功后从队列移除"}
                        >
                          {item.from || item.images?.length ? "复制文字到旁白" : "旁白"}
                        </button>
                      )}
                      {!item.from && <button
                        type="button"
                        onClick={() => startEditQueueItem(item)}
                        className="inline-flex min-h-7 items-center justify-center rounded px-2 py-0.5 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:p-0.5"
                        style={{ color: "var(--text-muted)" }}
                        title="编辑"
                      >
                        <Pencil size={11} />
                      </button>}
                      {movable && idx > 0 && (
                        <button
                          type="button"
                          onClick={() => void moveQueueItem(item.seq, ordered[idx - 1].seq)}
                          className="inline-flex min-h-7 items-center justify-center rounded px-2 py-0.5 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:p-0.5"
                          title="上移"
                        >
                          <ArrowUp size={12} />
                        </button>
                      )}
                      {movable && idx < ordered.length - 1 && (
                        <button
                          type="button"
                          onClick={() =>
                            void moveQueueItem(
                              item.seq,
                              ordered[idx + 2]?.seq ?? null,
                            )
                          }
                          className="inline-flex min-h-7 items-center justify-center rounded px-2 py-0.5 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:p-0.5"
                          title="下移"
                        >
                          <ArrowDown size={12} />
                        </button>
                      )}
                      {!item.from && (
                        <button
                          type="button"
                          onClick={() => void dismissQueueItem(item.seq)}
                          className="inline-flex min-h-7 items-center justify-center rounded px-2 py-0.5 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:p-0.5"
                          style={{ color: "var(--danger)" }}
                          title="删除"
                        >
                          <Trash2 size={12} />
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        )}


        <div
          className="praxis-composer-dock relative rounded-2xl border p-2 sm:p-2.5"
          style={{
            borderColor: isDraggingFiles
              ? "var(--accent)"
              : editingQueueSeq !== null
                ? "var(--warn)"
                : "var(--border-default)",
          }}
        >
          {/* Slash completion popover */}
          {slashMatches.length > 0 && (
            <div
              className="absolute bottom-full left-0 z-30 mb-1.5 max-h-[35dvh] w-full max-w-lg overflow-y-auto overscroll-contain rounded-md border"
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
                    {queueOnly && c.name === "/steer" ? "运行中转为排队，不插入当前回合" : c.desc}
                  </span>
                </button>
              ))}
            </div>
          )}

          {/* @file completion popover */}
          {atFiles.length > 0 && slashMatches.length === 0 && (
            <div
              className="absolute bottom-full left-0 z-30 mb-1.5 max-h-[35dvh] w-full max-w-lg overflow-y-auto overscroll-contain rounded-md border"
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
                    const next = activeInputText.replace(/@([^\s]*)$/, `@${entry} `);
                    setActiveInputText(next);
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

          {/* $skill completion popover */}
          {skillMatches.length > 0 && slashMatches.length === 0 && atFiles.length === 0 && (
            <div
              className="absolute bottom-full left-0 z-30 mb-1.5 max-h-[35dvh] w-full max-w-lg overflow-y-auto overscroll-contain rounded-md border"
              style={{
                background: "var(--bg-surface)",
                borderColor: "var(--border-default)",
                boxShadow: "var(--shadow-popover)",
              }}
            >
              {skillMatches.map((skill, idx) => (
                <button
                  key={skill.name}
                  type="button"
                  onMouseDown={(e) => {
                    e.preventDefault();
                    applySkillCompletion(skill.name);
                    textareaRef.current?.focus();
                  }}
                  className="flex w-full items-center justify-between gap-2 px-3 py-1.5 text-left text-xs"
                  style={{
                    background: idx === skillIndex ? "var(--bg-active)" : "transparent",
                  }}
                >
                  <div className="flex min-w-0 shrink-0 items-center gap-1.5">
                    <span className="mono font-medium" style={{ color: "var(--accent)" }}>
                      ${skill.name}
                    </span>
                    {skill.scope && (
                      <span
                        className="rounded px-1 text-[10px]"
                        style={{
                          background: "var(--bg-elevated)",
                          color: "var(--text-muted)",
                        }}
                      >
                        {skill.scope}
                      </span>
                    )}
                  </div>
                  {skill.description && (
                    <span className="truncate" style={{ color: "var(--text-secondary)" }}>
                      {skill.description}
                    </span>
                  )}
                </button>
              ))}
            </div>
          )}
          {isDraggingFiles && (
            <div
              className="pointer-events-none absolute inset-0 z-30 flex flex-col items-center justify-center gap-1.5 rounded-2xl border-2 border-dashed"
              style={{
                borderColor: "var(--accent)",
                background: "var(--bg-surface-glass)",
                backdropFilter: "blur(6px)",
              }}
            >
              <Upload size={18} style={{ color: "var(--accent)" }} />
              <span className="text-xs font-medium" style={{ color: "var(--text-primary)" }}>
                释放以上传文件或添加图片附件
              </span>
            </div>
          )}
          {editingQueueSeq !== null && (
            <div
              className="mb-1.5 flex items-center justify-between gap-2 rounded px-2 py-1 text-xs"
              style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
            >
              <span className="min-w-0 truncate">
                正在编辑待交付消息 #{editingQueueSeq} · 原草稿已单独保留
                {draft.text.trim() ? `（${draft.text.length} 字）` : ""}
              </span>
              <button
                type="button"
                onClick={cancelEditQueueItem}
                disabled={submitting}
                className="shrink-0 hover:underline disabled:opacity-50"
              >
                取消编辑
              </button>
            </div>
          )}

          {queueEditConflict && (
            <div
              role="status"
              className="mb-1.5 rounded-md border p-2 text-xs"
              style={{
                borderColor: "var(--warn)",
                background: "var(--warn-soft)",
                color: "var(--warn)",
              }}
            >
              <div className="mb-1.5">
                {queueEditConflict.reason === "started"
                  ? `待交付消息 #${queueEditConflict.seq} 已开始执行`
                  : `待交付消息 #${queueEditConflict.seq} 已在其他端修改`}
                ，改动已保留为新草稿，未覆盖原草稿，也未重复发送。
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                <button
                  type="button"
                  disabled={submitting}
                  onClick={() => void resolveQueueEditConflict("steer")}
                  className="inline-flex h-7 items-center gap-1 rounded border px-2 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  style={{ borderColor: "var(--border-default)", color: "var(--warn)" }}
                  title={live.busy ? "作为下一步补充发送" : "当前没有运行中的回合，内容保留在草稿"}
                >
                  <CornerDownLeft size={11} />
                  <span>下一步补充</span>
                </button>
                <button
                  type="button"
                  disabled={submitting}
                  onClick={() => void resolveQueueEditConflict("fork")}
                  className="inline-flex h-7 items-center gap-1 rounded border px-2 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                  title="带上该改动分叉新会话"
                >
                  <FastForward size={11} />
                  <span>分叉重问</span>
                </button>
                <button
                  type="button"
                  onClick={() => setQueueEditConflict(null)}
                  className="h-7 rounded px-2 hover:bg-[var(--bg-hover)]"
                >
                  保留为草稿
                </button>
              </div>
            </div>
          )}

          {redirectConfirm && (
            <div
              role="alertdialog"
              aria-label="确认打断并改做"
              className="mb-1.5 rounded-md border p-2 text-xs"
              style={{
                borderColor: "var(--accent-border, var(--accent))",
                background: "var(--bg-surface)",
                color: "var(--text-secondary)",
              }}
            >
              <div className="mb-1.5 font-medium" style={{ color: "var(--text-primary)" }}>
                打断并改做？
              </div>
              <div className="grid gap-2 sm:grid-cols-2">
                <div
                  className="rounded border p-2"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-elevated)" }}
                >
                  <div className="mb-0.5 text-[10px] font-medium" style={{ color: "var(--text-muted)" }}>
                    当前工作
                  </div>
                  <div className="max-h-24 overflow-y-auto whitespace-pre-wrap break-words">
                    {live.turnId ? `回合 ${live.turnId}` : "当前回合"}
                    {[
                      live.progress?.text,
                      live.progress?.command,
                      live.progress?.tool,
                      live.progress?.phase,
                    ].find((part) => Boolean(part && String(part).trim()))
                      ? ` · ${[
                          live.progress?.text,
                          live.progress?.command,
                          live.progress?.tool,
                          live.progress?.phase,
                        ].find((part) => Boolean(part && String(part).trim()))}`
                      : ""}
                  </div>
                </div>
                <div
                  className="rounded border p-2"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-elevated)" }}
                >
                  <div className="mb-0.5 text-[10px] font-medium" style={{ color: "var(--text-muted)" }}>
                    替换内容
                  </div>
                  <div className="max-h-24 overflow-y-auto whitespace-pre-wrap break-words">
                    {redirectConfirm.text || "（仅附件）"}
                  </div>
                </div>
              </div>
              <div className="mt-1.5">
                {redirectImpact(
                  Math.max(
                    0,
                    queued.length -
                      (redirectConfirm.replaces !== undefined &&
                      queued.some((item) => item.seq === redirectConfirm.replaces)
                        ? 1
                        : 0),
                  ),
                )}
              </div>
              <div className="mt-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
                停止当前回合与暂停队列由主机处理，本端不承诺原子生效；若请求响应丢失，请以主机状态为准。
              </div>
              <div className="mt-2 flex flex-wrap items-center justify-end gap-1.5">
                <button
                  type="button"
                  onClick={() => {
                    setRedirectConfirm(null);
                    requestAnimationFrame(() => textareaRef.current?.focus());
                  }}
                  className="h-7 rounded border px-2 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)" }}
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={submitting}
                  onClick={() => {
                    const pendingRedirect = redirectConfirm;
                    if (pendingRedirect.replaces !== undefined) {
                      setRedirectConfirm(null);
                      void confirmQueueRedirect(pendingRedirect.text, pendingRedirect.replaces, pendingRedirect.turnId);
                      return;
                    }
                    const current = useAppStore.getState().drafts[sessionId] ?? EMPTY_DRAFT;
                    if (draftContentSignature(current) !== pendingRedirect.signature) {
                      const hasExtras =
                        current.images.length > 0 ||
                        (current.files ?? []).some(
                          (file) => !file.uploading && !file.paused && !file.error && Boolean(file.path),
                        ) ||
                        (current.comments ?? []).length > 0;
                      setRedirectConfirm({
                        text: current.text.trim() || (hasExtras ? "（仅附件）" : "（空白草稿）"),
                        signature: draftContentSignature(current),
                      });
                      pushToast("info", "草稿已变更，请确认最新内容后再改做");
                      return;
                    }
                    setRedirectConfirm(null);
                    void sendAction("redirect");
                  }}
                  className="inline-flex h-7 items-center gap-1 rounded px-2 font-medium disabled:opacity-40"
                  style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                >
                  <FastForward size={11} />
                  <span>停止并改做</span>
                </button>
              </div>
            </div>
          )}

          {!isEditingQueue && <DraftReferences sessionId={sessionId} text={draft.text} />}
          {!isEditingQueue && renderAttachmentsRow("dock")}
          {!isEditingQueue && renderCommentChips("dock")}

          <div className="phone-input flex items-start gap-1">
            <button
              type="button"
              className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-[var(--bg-hover)] sm:hidden"
              aria-label="附件、模型与发送选项"
              aria-expanded={phoneOptions}
              onClick={() => setPhoneOptions(!phoneOptions)}
            >
              <Plus size={18} className={phoneOptions ? "rotate-45" : ""} />
            </button>
            {!isEditingQueue && (
              <div className="flex shrink-0 flex-col items-center">
                <button
                  type="button"
                  title="提示词库 · 搜索并填空"
                  aria-label="提示词库"
                  className="inline-flex size-8 items-center justify-center rounded-full text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--signal)] pointer-fine:h-[26px]"
                  onClick={() => window.dispatchEvent(new CustomEvent("praxis:open-prompts", { detail: { sessionId } }))}
                >
                  <BookOpenText size={16} />
                </button>
                {draft.text.trim() && (
                  <button
                    type="button"
                    aria-label="优化提示词"
                    title="优化提示词"
                    className="inline-flex size-8 items-center justify-center rounded-full text-[var(--signal)] hover:bg-[var(--signal-soft)] pointer-fine:h-[26px]"
                    onClick={() => window.dispatchEvent(new CustomEvent("praxis:open-prompts", { detail: { sessionId, enhance: true } }))}
                  >
                    <WandSparkles size={16} />
                  </button>
                )}
              </div>
            )}
            <textarea
              ref={textareaRef}
              aria-label={isEditingQueue ? "编辑待交付消息" : "输入消息"}
              rows={1}
              enterKeyHint={isCoarse ? "enter" : "send"}
              value={activeInputText}
              readOnly={isEditingQueue && submitting}
              onChange={(e) => {
                setActiveInputText(e.target.value);
                setHistoryIdx(null);
                setSlashIndex(0);
                setSlashNavigated(false);
                setSlashDismissed(false);
                setSkillIndex(0);
                setSkillDismissed(false);
              }}
              onKeyDown={handleKeyDown}
              onPaste={(e) => handleComposerPaste(e, textareaRef.current)}
              placeholder={
                isEditingQueue
                  ? `编辑待交付消息 #${editingQueueSeq}…`
                  : live.busy
                    ? queueOnly
                      ? "ACP 运行中仅支持排队，不插入当前回合…"
                      : isCoarse
                        ? "输入消息，点排队发送…"
                        : "输入补充内容，按 Enter 排队"
                    : isCoarse
                      ? "输入消息…"
                      : "描述任务，@ 引用文件，/ 查看命令"
              }
              className="praxis-composer-input min-w-0 flex-1 resize-none bg-transparent px-1.5 py-0.5 text-[var(--prose-size)] leading-relaxed focus:outline-none sm:py-1"
            />
            <button
              type="button"
              onClick={() => {
                setModelMenuOpen(false);
                setEffortMenuOpen(false);
                setModeMenuOpen(false);
                setOpenExtraOptId(null);
                setExpandedEditorOpen(true);
              }}
              className="mt-0.5 inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md opacity-65 hover:bg-[var(--bg-hover)] hover:opacity-100"
              style={{ color: "var(--text-secondary)" }}
              title="全屏多行编辑 (Cmd/Ctrl+Shift+E)"
              aria-label="全屏多行编辑"
            >
              <Maximize2 size={13} />
            </button>
          </div>

          <div
            data-composer-actions
            data-phone-folded={!phoneOptions || undefined}
            className={
              live.busy
                ? "mt-1 flex flex-col gap-1.5 border-t pt-1.5 sm:mt-1.5 sm:flex-row sm:items-center sm:justify-between sm:gap-2"
                : "mt-1 flex flex-nowrap items-center justify-between gap-1.5 border-t pt-1.5 sm:mt-1.5 sm:gap-2"
            }
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <div className="praxis-no-scrollbar flex min-w-0 flex-1 flex-nowrap items-center gap-1.5 overflow-x-auto sm:flex-wrap sm:overflow-visible">
              <input
                ref={fileInputRef}
                type="file"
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
                className="inline-flex h-8 w-8 shrink-0 items-center justify-center gap-1 rounded-md text-[13px] hover:bg-[var(--bg-hover)] sm:h-7 sm:w-auto sm:px-2"
                style={{ color: "var(--text-secondary)" }}
                title="添加文件或图片（也支持粘贴或拖拽）"
                aria-label="添加文件或图片"
              >
                <Paperclip size={14} />
              </button>

              {!isAcp && (
                <>
                  <button ref={permissionsButton} type="button" aria-haspopup="dialog"
                    aria-label={`切换权限，当前${permissionLabel}`} aria-expanded={permissionsOpen}
                    title={preset?.hint ?? "当前会话权限"}
                    className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[13px] hover:bg-[var(--bg-hover)] sm:h-7"
                    style={{ color: preset?.id === "full-access" ? "var(--danger)" : preset?.id === "auto" ? "var(--warn)" : "var(--text-secondary)" }}
                    onClick={() => setPermissionsOpen(v => !v)}>
                    <Shield size={14} />{permissionLabel}<ChevronDown size={11} />
                  </button>
                  {permissionsOpen && permissionsStyle && createPortal(
                    <div ref={permissionsPanel} role="dialog" aria-label="当前会话权限"
                      className="z-[120] rounded-xl border border-[var(--border-default)] bg-[var(--bg-surface)] p-3 shadow-[var(--shadow-popover)]"
                      style={permissionsStyle}>
                      <PermissionControls permissions={permissions} busy={permissionsBusy} applyControl={async control => {
                        setPermissionsBusy(true);
                        try {
                          pushToast("ok", await applySessionPermissions({ session_id: sessionId, workspace, control }));
                          if (window.innerWidth < 640) setPermissionsOpen(false);
                        } catch (error) {
                          pushToast("error", error instanceof Error ? error.message : String(error));
                        } finally {
                          setPermissionsBusy(false);
                        }
                      }} />
                      {!permissions?.mode && <p className="mt-2 text-[13px]">尚未获取当前会话权限</p>}
                    </div>, document.body,
                  )}
                </>
              )}
              {/* Inline Model Picker (Native) */}
              {!isAcp && (
                <div ref={modelMenuRef} className="relative inline-flex shrink-0 items-center">
                  <button
                    type="button"
                    disabled={modelBusy}
                    onClick={() => {
                      setEffortMenuOpen(false);
                      setModeMenuOpen(false);
                      setModelMenuOpen((v) => !v);
                    }}
                    className="inline-flex h-8 max-w-[128px] shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:h-7 sm:max-w-[170px]"
                    style={{
                      borderColor: modelMenuOpen ? "var(--accent-border)" : "var(--border-subtle)",
                      background: modelMenuOpen ? "var(--accent-soft)" : "var(--bg-elevated)",
                      color: modelMenuOpen ? "var(--accent)" : "var(--text-secondary)",
                    }}
                    title={currentModel ? `当前模型: ${currentModel}（点击切换）` : "点击切换模型"}
                    aria-expanded={modelMenuOpen}
                  >
                    <Cpu size={11} className="shrink-0" style={{ color: "var(--accent)" }} />
                    <span className="mono truncate">{shortModelName(currentModel)}</span>
                    <ChevronDown size={11} className="shrink-0 opacity-70" />
                  </button>

                  {modelMenuOpen && (
                    <div
                      className="praxis-animate-in fixed inset-x-3 bottom-20 z-40 mb-2 flex max-h-[45dvh] w-auto flex-col overflow-y-auto overscroll-contain rounded-xl border text-[13px] sm:absolute sm:inset-x-auto sm:bottom-full sm:left-0 sm:w-[min(440px,calc(100vw-2rem))]"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-default)",
                        boxShadow: "var(--shadow-popover)",
                      }}
                    >
                      <div
                        className="flex shrink-0 items-center gap-1.5 border-b px-2.5 py-2"
                        style={{ borderColor: "var(--border-subtle)" }}
                      >
                        <Search size={12} style={{ color: "var(--text-muted)" }} />
                        <input
                          ref={modelSearchRef}
                          type="text"
                          value={modelSearch}
                          onChange={(e) => setModelSearch(e.target.value)}
                          placeholder="搜索已配置模型..."
                          className="w-full bg-transparent text-[13px] focus:outline-none"
                          style={{ color: "var(--text-primary)" }}
                        />
                        {modelSearch && (
                          <button
                            type="button"
                            onClick={() => setModelSearch("")}
                            className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            <X size={11} />
                          </button>
                        )}
                      </div>
                      <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-1 sm:max-h-60">
                        {catalogModels.length === 0 ? (
                          <div
                            className="px-3 py-4 text-center text-[13px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {modelSearch.trim()
                              ? "未找到匹配的已配置模型"
                              : "暂无已配置的模型，请在账户设置中配置 Provider"}
                          </div>
                        ) : (
                          catalogModels.map((m) => {
                            const active = m.key === currentModel;
                            return (
                              <button
                                key={m.key}
                                type="button"
                                disabled={modelBusy}
                                onClick={() => void selectModel(m.key)}
                                title={m.key}
                                className="flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                                style={{
                                  background: active ? "var(--accent-soft)" : "transparent",
                                  color: active ? "var(--accent)" : "var(--text-primary)",
                                }}
                              >
                                <span className="mono min-w-0 truncate text-[13px]">{m.key}</span>
                                <span className="flex shrink-0 items-center gap-1">
                                  {m.context_window && (
                                    <span
                                      className="mono tabular text-xs"
                                      style={{ color: "var(--text-muted)" }}
                                    >
                                      {Math.round(m.context_window / 1000)}K
                                    </span>
                                  )}
                                  {active && <Check size={12} />}
                                </span>
                              </button>
                            );
                          })
                        )}
                      </div>
                    </div>
                  )}
                </div>
              )}

              {/* Inline Model Picker (ACP) */}
              {isAcp && acpModelOpt && acpModelOpt.options.length > 0 && (
                <div ref={modelMenuRef} className="relative inline-flex shrink-0 items-center">
                  <button
                    type="button"
                    disabled={modelBusy}
                    onClick={() => {
                      setEffortMenuOpen(false);
                      setModeMenuOpen(false);
                      setOpenExtraOptId(null);
                      setModelMenuOpen((v) => !v);
                    }}
                    className="inline-flex h-8 max-w-[128px] shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:h-7 sm:max-w-[180px]"
                    style={{
                      borderColor: modelMenuOpen ? "var(--accent-border)" : "var(--border-subtle)",
                      background: modelMenuOpen ? "var(--accent-soft)" : "var(--bg-elevated)",
                      color: modelMenuOpen ? "var(--accent)" : "var(--text-secondary)",
                    }}
                    title={`当前模型: ${acpModelOpt.current_value || currentModel || "默认"}（点击切换）`}
                    aria-expanded={modelMenuOpen}
                  >
                    <Cpu size={11} className="shrink-0" style={{ color: "var(--accent)" }} />
                    <span className="mono truncate">
                      {shortModelName(
                        findAcpChoiceName(acpModelOpt, acpModelOpt.current_value || currentModel),
                      )}
                    </span>
                    <ChevronDown size={11} className="shrink-0 opacity-70" />
                  </button>

                  {modelMenuOpen && (
                    <div
                      className="praxis-animate-in fixed inset-x-3 bottom-20 z-40 mb-2 flex max-h-[45dvh] w-auto flex-col overflow-y-auto overscroll-contain rounded-xl border text-[13px] sm:absolute sm:inset-x-auto sm:bottom-full sm:left-0 sm:w-[min(440px,calc(100vw-2rem))]"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-default)",
                        boxShadow: "var(--shadow-popover)",
                      }}
                    >
                      <div
                        className="flex shrink-0 items-center gap-1.5 border-b px-2.5 py-2"
                        style={{ borderColor: "var(--border-subtle)" }}
                      >
                        <Search size={12} style={{ color: "var(--text-muted)" }} />
                        <input
                          ref={modelSearchRef}
                          type="text"
                          value={modelSearch}
                          onChange={(e) => setModelSearch(e.target.value)}
                          placeholder={`搜索 ${acpModelOpt.options.length} 个模型...`}
                          className="w-full bg-transparent text-[13px] focus:outline-none"
                          style={{ color: "var(--text-primary)" }}
                        />
                        {modelSearch && (
                          <button
                            type="button"
                            onClick={() => setModelSearch("")}
                            className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            <X size={11} />
                          </button>
                        )}
                      </div>
                      <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-1 sm:max-h-60">
                        {acpModelMatches.items.length === 0 ? (
                          <div
                            className="px-3 py-4 text-center text-[13px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            未找到匹配模型
                          </div>
                        ) : (
                          acpModelMatches.items.map((choice) => {
                            const active = choice.value === acpModelOpt.current_value;
                            return (
                              <button
                                key={choice.value}
                                type="button"
                                disabled={modelBusy}
                                onClick={() => void selectAcpConfig(acpModelOpt, choice, "model")}
                                className="flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                                style={{
                                  background: active ? "var(--accent-soft)" : "transparent",
                                  color: active ? "var(--accent)" : "var(--text-primary)",
                                }}
                                title={choice.description || choice.value}
                              >
                                <div className="min-w-0 flex-1">
                                  <div className="truncate text-[13px] font-medium">
                                    {choice.name}
                                  </div>
                                  {choice.name !== choice.value && (
                                    <div
                                      className="mono truncate text-xs"
                                      style={{ color: "var(--text-muted)" }}
                                    >
                                      {choice.value}
                                    </div>
                                  )}
                                </div>
                                {active && <Check size={12} className="shrink-0" />}
                              </button>
                            );
                          })
                        )}
                      </div>
                      {acpModelMatches.total > acpModelMatches.items.length && (
                        <div
                          className="border-t px-2.5 py-1.5 text-xs"
                          style={{
                            borderColor: "var(--border-subtle)",
                            color: "var(--text-muted)",
                          }}
                        >
                          显示前 {acpModelMatches.items.length} / 共 {acpModelMatches.total} 个模型，输入关键词筛选
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )}

              {/* Inline Effort Picker (Native) */}
              {!isAcp && (
                <div ref={effortMenuRef} className="relative inline-flex shrink-0 items-center">
                  <button
                    type="button"
                    disabled={effortBusy}
                    onClick={() => {
                      setModelMenuOpen(false);
                      setModeMenuOpen(false);
                      setEffortMenuOpen((v) => !v);
                    }}
                    className="inline-flex h-8 shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:h-7"
                    style={{
                      borderColor: effortMenuOpen ? "var(--accent-border)" : "var(--border-subtle)",
                      background: effortMenuOpen ? "var(--accent-soft)" : "var(--bg-elevated)",
                      color: effortMenuOpen ? "var(--accent)" : "var(--text-secondary)",
                    }}
                    title={`当前推理强度: ${currentEffort || "默认"}（点击切换）`}
                    aria-expanded={effortMenuOpen}
                  >
                    <Gauge size={11} className="shrink-0" style={{ color: "var(--text-muted)" }} />
                    <span className="mono">{currentEffort || "effort"}</span>
                  </button>

                  {effortMenuOpen && (
                    <div
                      className="praxis-animate-in fixed inset-x-3 bottom-20 z-40 mb-2 max-h-[45dvh] w-auto overflow-y-auto overscroll-contain rounded-xl border p-1 text-[13px] sm:absolute sm:inset-x-auto sm:bottom-full sm:left-0 sm:w-36"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-default)",
                        boxShadow: "var(--shadow-popover)",
                      }}
                    >
                      <div
                        className="px-2 py-1 text-xs font-medium"
                        style={{ color: "var(--text-muted)" }}
                      >
                        推理强度
                      </div>
                      {EFFORT_OPTIONS.map((opt) => {
                        const active = currentEffort === opt.value;
                        return (
                          <button
                            key={opt.value}
                            type="button"
                            disabled={effortBusy}
                            onClick={() => void selectSetting({ set_effort: opt.value })}
                            className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                            style={{
                              background: active ? "var(--accent-soft)" : "transparent",
                              color: active ? "var(--accent)" : "var(--text-primary)",
                            }}
                          >
                            <span className="mono text-[13px]">{opt.value}</span>
                            <span className="flex items-center gap-1">
                              <span className="text-xs" style={{ color: "var(--text-muted)" }}>
                                {opt.label}
                              </span>
                              {active && <Check size={11} />}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              )}

              {!isAcp && (
                <FastSelect show={activeShow} disabled={effortBusy || live.busy}
                  onChange={(value) => void selectSetting({ set_fast: value })} />
              )}
              {/* Inline Effort Picker (ACP) */}
              {isAcp && acpEffortOpt && acpEffortOpt.options.length > 0 && (
                <div ref={effortMenuRef} className="relative inline-flex shrink-0 items-center">
                  <button
                    type="button"
                    disabled={effortBusy}
                    onClick={() => {
                      setModelMenuOpen(false);
                      setModeMenuOpen(false);
                      setOpenExtraOptId(null);
                      setEffortMenuOpen((v) => !v);
                    }}
                    className="inline-flex h-8 max-w-[110px] shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:h-7 sm:max-w-none"
                    style={{
                      borderColor: effortMenuOpen ? "var(--accent-border)" : "var(--border-subtle)",
                      background: effortMenuOpen ? "var(--accent-soft)" : "var(--bg-elevated)",
                      color: effortMenuOpen ? "var(--accent)" : "var(--text-secondary)",
                    }}
                    title={`${acpEffortOpt.name || "推理强度"}: ${acpEffortOpt.current_value || "默认"}（点击切换）`}
                    aria-expanded={effortMenuOpen}
                  >
                    <Gauge size={11} className="shrink-0" style={{ color: "var(--text-muted)" }} />
                    <span className="mono truncate">
                      {findAcpChoiceName(acpEffortOpt, acpEffortOpt.current_value || currentEffort) ||
                        "effort"}
                    </span>
                    <ChevronDown size={11} className="shrink-0 opacity-70" />
                  </button>

                  {effortMenuOpen && (
                    <div
                      className="praxis-animate-in fixed inset-x-3 bottom-20 z-40 mb-2 max-h-[45dvh] w-auto overflow-y-auto overscroll-contain rounded-xl border p-1 text-[13px] sm:absolute sm:inset-x-auto sm:bottom-full sm:left-0 sm:w-44"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-default)",
                        boxShadow: "var(--shadow-popover)",
                      }}
                    >
                      <div
                        className="px-2 py-1 text-xs font-medium"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {acpEffortOpt.name || "推理强度"}
                      </div>
                      {acpEffortOpt.options.map((choice) => {
                        const active = choice.value === acpEffortOpt.current_value;
                        return (
                          <button
                            key={choice.value}
                            type="button"
                            disabled={effortBusy}
                            onClick={() => void selectAcpConfig(acpEffortOpt, choice, "effort")}
                            className="flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                            style={{
                              background: active ? "var(--accent-soft)" : "transparent",
                              color: active ? "var(--accent)" : "var(--text-primary)",
                            }}
                            title={choice.description || choice.value}
                          >
                            <div className="min-w-0 flex-1">
                              <div className="truncate text-[13px]">{choice.name}</div>
                              {choice.description && (
                                <div
                                  className="truncate text-xs"
                                  style={{ color: "var(--text-muted)" }}
                                >
                                  {choice.description}
                                </div>
                              )}
                            </div>
                            {active && <Check size={11} className="shrink-0" />}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              )}

              {/* Inline Mode Picker (Native) */}
              {!isAcp && currentMode && (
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
                        pushToast("ok", `已请求切换至 ${currentMode === "plan" ? "Build" : "Plan"} 模式`);
                      })
                      .catch((err) =>
                        pushToast("error", err instanceof Error ? err.message : String(err)),
                      )
                  }
                  className="inline-flex h-8 shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] sm:h-7"
                  style={{
                    borderColor: currentMode === "plan" ? "var(--signal)" : "var(--border-subtle)",
                    background: currentMode === "plan" ? "var(--signal-soft)" : "var(--bg-elevated)",
                    color: currentMode === "plan" ? "var(--signal)" : "var(--text-secondary)",
                  }}
                  title="点击切换 Build / Plan 工作模式 (/plan)"
                >
                  <span>{currentMode === "plan" ? "Plan" : "Build"}{activeShow?.pending_mode ? " · 待生效" : ""}</span>
                </button>
              )}

              {/* Inline Mode Picker (ACP) */}
              {isAcp && acpModeOpt && acpModeOpt.options.length > 0 && (
                acpModeOpt.options.length === 2 ? (
                  <button
                    type="button"
                    disabled={modeBusy}
                    onClick={() => {
                      const nextChoice =
                        acpModeOpt.options.find((o) => o.value !== acpModeOpt.current_value) ??
                        acpModeOpt.options[0];
                      if (nextChoice) void selectAcpConfig(acpModeOpt, nextChoice, "mode");
                    }}
                    className="inline-flex h-8 shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:h-7"
                    style={{
                      borderColor:
                        acpModeOpt.current_value === "plan"
                          ? "var(--signal)"
                          : "var(--border-subtle)",
                      background:
                        acpModeOpt.current_value === "plan"
                          ? "var(--signal-soft)"
                          : "var(--bg-elevated)",
                      color:
                        acpModeOpt.current_value === "plan"
                          ? "var(--signal)"
                          : "var(--text-secondary)",
                    }}
                    title={`${acpModeOpt.name || "工作模式"}: ${findAcpChoiceName(acpModeOpt)}（点击切换）`}
                  >
                    <span>{findAcpChoiceName(acpModeOpt)}</span>
                  </button>
                ) : (
                  <div ref={modeMenuRef} className="relative inline-flex shrink-0 items-center">
                    {(() => {
                      const curLow = acpModeOpt.current_value.toLowerCase();
                      const isPlanMode = curLow === "plan" || curLow.endsWith("#plan");
                      const isFullMode = [
                        "agent-full-access",
                        "bypass",
                        "bypasspermissions",
                        "yolo",
                        "full-access",
                        "__praxis_full_access__",
                        "skip-permissions-unsafe",
                        "dont-ask",
                        "dontask",
                      ].includes(curLow) || curLow.endsWith("#autopilot");
                      const isSecurityMode = acpModeOpt.options.some((c) =>
                        [
                          "read-only",
                          "workspace-write",
                          "agent-full-access",
                          "bypass",
                          "bypasspermissions",
                          "yolo",
                          "accept-edits",
                          "acceptedits",
                          "auto-accept",
                          "auto_edit",
                          "__praxis_full_access__",
                        ].includes(c.value.toLowerCase()),
                      );
                      return (
                    <button
                      type="button"
                      disabled={modeBusy}
                      onClick={() => {
                        setModelMenuOpen(false);
                        setEffortMenuOpen(false);
                        setOpenExtraOptId(null);
                        setModeMenuOpen((v) => !v);
                      }}
                      className="inline-flex h-8 shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:h-7"
                      style={{
                        borderColor:
                          modeMenuOpen || isPlanMode
                            ? "var(--signal)"
                            : isFullMode
                              ? "var(--accent-border)"
                              : "var(--border-subtle)",
                        background:
                          modeMenuOpen || isPlanMode
                            ? "var(--signal-soft)"
                            : isFullMode
                              ? "var(--accent-soft)"
                              : "var(--bg-elevated)",
                        color:
                          modeMenuOpen || isPlanMode
                            ? "var(--signal)"
                            : isFullMode
                              ? "var(--accent)"
                              : "var(--text-secondary)",
                      }}
                      title={`${acpModeOpt.name || "工作模式"}: ${findAcpChoiceName(acpModeOpt)}（点击切换）`}
                      aria-expanded={modeMenuOpen}
                    >
                      {isSecurityMode && <Shield size={11} className="shrink-0" />}
                      <span>{findAcpChoiceName(acpModeOpt)}</span>
                      <ChevronDown size={11} className="shrink-0 opacity-70" />
                    </button>
                      );
                    })()}

                    {modeMenuOpen && (
                      <div
                        className="praxis-animate-in fixed inset-x-3 bottom-20 z-40 mb-2 max-h-[45dvh] w-auto overflow-y-auto overscroll-contain rounded-xl border p-1 text-[13px] sm:absolute sm:inset-x-auto sm:bottom-full sm:left-0 sm:w-48"
                        style={{
                          background: "var(--bg-surface)",
                          borderColor: "var(--border-default)",
                          boxShadow: "var(--shadow-popover)",
                        }}
                      >
                        <div
                          className="px-2 py-1 text-xs font-medium"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {acpModeOpt.name || "工作模式"}
                        </div>
                        {acpModeOpt.options.map((choice) => {
                          const active = choice.value === acpModeOpt.current_value;
                          return (
                            <button
                              key={choice.value}
                              type="button"
                              disabled={modeBusy}
                              onClick={() => void selectAcpConfig(acpModeOpt, choice, "mode")}
                              className="flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                              style={{
                                background: active ? "var(--accent-soft)" : "transparent",
                                color: active ? "var(--accent)" : "var(--text-primary)",
                              }}
                              title={choice.description || choice.value}
                            >
                              <div className="min-w-0 flex-1">
                                <div className="truncate text-[13px]">{choice.name}</div>
                                {choice.description && (
                                  <div
                                    className="truncate text-xs"
                                    style={{ color: "var(--text-muted)" }}
                                  >
                                    {choice.description}
                                  </div>
                                )}
                              </div>
                              {active && <Check size={11} className="shrink-0" />}
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                )
              )}

              {/* Inline Extra ACP Options (e.g. Codex collaboration_mode/speed, OpenCode/Praxis permissions) */}
              {isAcp &&
                acpExtraOpts
                  .filter((opt) => opt.options.length > 0)
                  .map((opt) => {
                    const isOpen = openExtraOptId === opt.id;
                    const isBusy = extraOptBusyId === opt.id;
                    const isPerm =
                      opt.category === "permissions" ||
                      opt.id === "permissions" ||
                      opt.id === "allow_all" ||
                      opt.id === "approval_mode" ||
                      opt.id === "autonomy" ||
                      opt.id === "__praxis_permissions__";
                    const curLow = opt.current_value.toLowerCase();
                    const isHighlighted =
                      isOpen ||
                      (isPerm &&
                        [
                          "auto",
                          "auto-high",
                          "full-access",
                          "allow",
                          "yolo",
                          "on",
                          "trust-all",
                          "skip-permissions-unsafe",
                        ].includes(curLow)) ||
                      curLow === "plan" ||
                      curLow === "fast";
                    const curName = findAcpChoiceName(opt);

                    if (opt.options.length === 2) {
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          disabled={isBusy}
                          onClick={() => {
                            const nextChoice =
                              opt.options.find((o) => o.value !== opt.current_value) ??
                              opt.options[0];
                            if (nextChoice) void selectAcpExtraOpt(opt, nextChoice);
                          }}
                          className="inline-flex h-8 shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:h-7"
                          style={{
                            borderColor: isHighlighted
                              ? "var(--signal)"
                              : "var(--border-subtle)",
                            background: isHighlighted
                              ? "var(--signal-soft)"
                              : "var(--bg-elevated)",
                            color: isHighlighted ? "var(--signal)" : "var(--text-secondary)",
                          }}
                          title={`${opt.name || opt.id}: ${curName}（点击切换）`}
                        >
                          {isPerm && <Shield size={11} className="shrink-0" />}
                          <span className="truncate">{curName}</span>
                        </button>
                      );
                    }

                    return (
                      <div
                        key={opt.id}
                        ref={isOpen ? extraMenuRef : undefined}
                        className="relative inline-flex shrink-0 items-center"
                      >
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => {
                            setModelMenuOpen(false);
                            setEffortMenuOpen(false);
                            setModeMenuOpen(false);
                            setOpenExtraOptId(isOpen ? null : opt.id);
                          }}
                          className="inline-flex h-8 shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:h-7"
                          style={{
                            borderColor: isHighlighted
                              ? "var(--accent-border)"
                              : "var(--border-subtle)",
                            background: isHighlighted
                              ? "var(--accent-soft)"
                              : "var(--bg-elevated)",
                            color: isHighlighted ? "var(--accent)" : "var(--text-secondary)",
                          }}
                          title={`${opt.name || opt.id}: ${curName}（点击切换）`}
                          aria-expanded={isOpen}
                        >
                          {isPerm && <Shield size={11} className="shrink-0" />}
                          <span className="truncate">{curName}</span>
                          <ChevronDown size={11} className="shrink-0 opacity-70" />
                        </button>

                        {isOpen && (
                          <div
                            className="praxis-animate-in fixed inset-x-3 bottom-20 z-40 mb-2 max-h-[45dvh] w-auto overflow-y-auto overscroll-contain rounded-xl border p-1 text-[13px] sm:absolute sm:inset-x-auto sm:bottom-full sm:left-0 sm:w-56"
                            style={{
                              background: "var(--bg-surface)",
                              borderColor: "var(--border-default)",
                              boxShadow: "var(--shadow-popover)",
                            }}
                          >
                            <div
                              className="px-2 py-1 text-xs font-medium"
                              style={{ color: "var(--text-muted)" }}
                            >
                              {opt.name || opt.id}
                            </div>
                            {opt.options.map((choice) => {
                              const active = choice.value === opt.current_value;
                              return (
                                <button
                                  key={choice.value}
                                  type="button"
                                  disabled={isBusy}
                                  onClick={() => void selectAcpExtraOpt(opt, choice)}
                                  className="flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                                  style={{
                                    background: active ? "var(--accent-soft)" : "transparent",
                                    color: active ? "var(--accent)" : "var(--text-primary)",
                                  }}
                                  title={choice.description || choice.value}
                                >
                                  <div className="min-w-0 flex-1">
                                    <div className="truncate text-[13px] font-medium">
                                      {choice.name}
                                    </div>
                                    {choice.description && (
                                      <div
                                        className="truncate text-xs"
                                        style={{ color: "var(--text-muted)" }}
                                      >
                                        {choice.description}
                                      </div>
                                    )}
                                  </div>
                                  {active && <Check size={11} className="shrink-0" />}
                                </button>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    );
                  })}

                <button
                  type="button"
                  onClick={() => setBtwOpen(sessionId, !live.btw.open)}
                  className="inline-flex h-8 shrink-0 items-center gap-1 rounded-full px-2 text-[13px] hover:bg-[var(--bg-hover)] sm:h-7"
                  style={{
                    color: live.btw.open ? "var(--accent)" : "var(--text-secondary)",
                    background: live.btw.open ? "var(--accent-soft)" : "transparent",
                  }}
                  title="旁路讨论 · BTW / Grill Me / 优化提示词"
                >
                  <MessageSquarePlus size={13} />
                  <span>BTW</span>
                </button>

              <div className="hidden shrink-0 sm:inline-flex">
                <ContextRing
                  sessionId={sessionId}
                  workspace={workspace}
                  activeShow={activeShow}
                  activeUsage={activeUsage}
                  busy={live.busy}
                  isAcp={isAcp}
                  onRefreshSession={onRefreshSession}
                />
              </div>

            </div>

            <div
              className={
                live.busy
                  ? "praxis-no-scrollbar flex w-full shrink-0 flex-nowrap items-center justify-end gap-1 overflow-x-auto sm:w-auto sm:gap-1.5"
                  : "flex shrink-0 items-center justify-end gap-1.5"
              }
            >
              {live.busy && (
                <>
                  <button
                    type="button"
                    data-phone-action="stop"
                    aria-label="停止当前回合"
                    onClick={() => void cancelTurn()}
                    className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border px-2 text-xs font-medium hover:bg-[var(--danger-soft)] sm:h-7 sm:px-2.5"
                    style={{
                      borderColor: "var(--danger)",
                      color: "var(--danger)",
                      background: "transparent",
                    }}
                    title="停止当前回合"
                  >
                    <Square size={11} />
                    <span>停止</span>
                  </button>
                  {queueOnly && (
                    <span
                      className="shrink-0 rounded px-1.5 py-0.5 text-[10px]"
                      style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                      title="ACP 会话不能插入当前回合"
                    >
                      仅支持排队
                    </span>
                  )}
                  <div className="inline-flex shrink-0">
                    <button
                      type="button"
                      aria-haspopup="menu"
                      ref={moreButtonRef}
                      data-phone-action="more"
                      aria-label="更多操作"
                      aria-expanded={moreMenuOpen}
                      onClick={() => setMoreMenuOpen((v) => !v)}
                      className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border px-2 text-xs font-medium hover:bg-[var(--bg-hover)] sm:h-7"
                      style={{
                        borderColor: moreMenuOpen ? "var(--accent-border, var(--accent))" : "var(--border-default)",
                        color: "var(--text-secondary)",
                      }}
                      title="更多操作"
                    >
                      <MoreHorizontal size={13} />
                      <span>更多</span>
                    </button>
                    {moreMenuOpen && moreMenuStyle && createPortal(
                      <div
                        ref={moreMenuRef}
                        role="menu"
                        aria-label="更多操作"
                        className="z-[120] rounded-xl border p-1 text-xs text-[var(--text-primary)]"
                        style={{
                          ...moreMenuStyle,
                          background: "var(--bg-surface)",
                          borderColor: "var(--border-default)",
                          boxShadow: "var(--shadow-popover)",
                        }}
                      >
                        {queueOnly && (
                          <div
                            className="px-2 py-1 text-[12px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            ACP 会话仅支持排队
                          </div>
                        )}
                        <button
                          type="button"
                          role="menuitem"
                          disabled={
                            submitting ||
                            isEditingQueue ||
                            hasPendingAttachments ||
                            queueOnly ||
                            !hasSendableContent
                          }
                          onClick={() => {
                            setMoreMenuOpen(false);
                            void sendAction("steer");
                          }}
                          className="flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-40"
                          title={
                            queueOnly
                              ? "ACP 会话仅支持排队，不能插入当前回合"
                              : "在下一步注入指令，不中断当前工具执行"
                          }
                        >
                          <CornerDownLeft size={13} className="mt-0.5 shrink-0" style={{ color: "var(--warn)" }} />
                          <span className="min-w-0">
                            <span className="block font-medium">下一步补充</span>
                            <span className="block text-[10px]" style={{ color: "var(--text-muted)" }}>
                              {queueOnly ? "仅支持排队" : "注入当前回合下一步，不打断工具"}
                            </span>
                          </span>
                        </button>
                        <button
                          type="button"
                          role="menuitem"
                          disabled={submitting || isEditingQueue || hasPendingAttachments || !hasSendableContent}
                          onClick={() => {
                            setMoreMenuOpen(false);
                            const hasExtras =
                              draft.images.length > 0 ||
                              readyDraftFiles.length > 0 ||
                              draftComments.length > 0;
                            setRedirectConfirm({
                              text:
                                draft.text.trim() ||
                                (hasExtras ? "（仅附件）" : ""),
                              signature: draftContentSignature(
                                useAppStore.getState().drafts[sessionId] ?? EMPTY_DRAFT,
                              ),
                            });
                          }}
                          className="flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-40"
                          title="停止当前回合转向新目标"
                        >
                          <FastForward size={13} className="mt-0.5 shrink-0" style={{ color: "var(--accent)" }} />
                          <span className="min-w-0">
                            <span className="block font-medium">打断并改做</span>
                            <span className="block text-[10px]" style={{ color: "var(--text-muted)" }}>
                              确认后停止当前回合并替换目标
                            </span>
                          </span>
                        </button>
                        <button
                          type="button"
                          role="menuitem"
                          disabled={submitting || isEditingQueue || !!live.btw.requestId || !draft.text.trim()}
                          onClick={() => {
                            setMoreMenuOpen(false);
                            sendBtwFromDraft();
                          }}
                          className="flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-40"
                          title="发起旁路快问，不影响主回合"
                        >
                          <MessageSquarePlus size={13} className="mt-0.5 shrink-0" style={{ color: "var(--signal)" }} />
                          <span className="min-w-0">
                            <span className="block font-medium">旁白提问</span>
                            <span className="block text-[10px]" style={{ color: "var(--text-muted)" }}>
                              {isAcp ? "仅原生会话可用" : "另开旁路问答，不打断主回合"}
                            </span>
                          </span>
                        </button>
                        <button
                          type="button"
                          role="menuitem"
                          disabled={submitting || isEditingQueue}
                          onClick={() => {
                            setMoreMenuOpen(false);
                            setSchedulePopoverOpen(true);
                          }}
                          className="flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-40"
                          title="定时或周期发送当前草稿"
                        >
                          <Clock size={13} className="mt-0.5 shrink-0" style={{ color: "var(--text-secondary)" }} />
                          <span className="min-w-0">
                            <span className="block font-medium">定时发送</span>
                            <span className="block text-[10px]" style={{ color: "var(--text-muted)" }}>
                              按设定时间或周期发送
                            </span>
                          </span>
                        </button>
                      </div>,
                      document.body,
                    )}
                  </div>
                </>
              )}
              <button
                data-phone-action="send"
                ref={sendBtnRef}
                type="button"
                disabled={submitting || (!isEditingQueue && hasPendingAttachments)}
                aria-disabled={
                  submitting ||
                  (!isEditingQueue && hasPendingAttachments) ||
                  !hasSendableContent
                }
                title={
                  isEditingQueue
                    ? "保存修改"
                    : hasPendingImages
                      ? "图片处理中，请稍候"
                      : hasUploadingFiles
                        ? "文件上传中，请稍候"
                        : live.busy
                          ? "排队发送（长按或右键可定时/周期发送）"
                          : isCoarse ? "发送消息（长按可定时发送）" : "发送消息（Enter 发送，长按或右键可定时/周期发送）"
                }
                onPointerDown={(e) => {
                  if (e.pointerType === "mouse" && e.button !== 0) return;
                  if (isEditingQueue || submitting || hasPendingAttachments) return;
                  clearLongPressTimer();
                  longPressTriggeredRef.current = false;
                  pointerDownPosRef.current = { x: e.clientX, y: e.clientY };
                  longPressTimerRef.current = window.setTimeout(() => {
                    longPressTimerRef.current = null;
                    longPressTriggeredRef.current = true;
                    pointerDownPosRef.current = null;
                    setSchedulePopoverOpen(true);
                  }, 380);
                }}
                onPointerMove={(e) => {
                  const downPos = pointerDownPosRef.current;
                  if (!downPos || longPressTimerRef.current === null) return;
                  const dx = e.clientX - downPos.x;
                  const dy = e.clientY - downPos.y;
                  if (dx * dx + dy * dy > 64) {
                    clearLongPressTimer();
                    pointerDownPosRef.current = null;
                  }
                }}
                onPointerUp={() => {
                  clearLongPressTimer();
                  pointerDownPosRef.current = null;
                }}
                onPointerLeave={() => {
                  clearLongPressTimer();
                  longPressTriggeredRef.current = false;
                  pointerDownPosRef.current = null;
                }}
                onPointerCancel={() => {
                  clearLongPressTimer();
                  longPressTriggeredRef.current = false;
                  pointerDownPosRef.current = null;
                }}
                onContextMenu={(e) => {
                  if (isEditingQueue) return;
                  e.preventDefault();
                  clearLongPressTimer();
                  longPressTriggeredRef.current = false;
                  pointerDownPosRef.current = null;
                  setSchedulePopoverOpen(true);
                }}
                onClick={(e) => {
                  if (longPressTriggeredRef.current) {
                    longPressTriggeredRef.current = false;
                    e.preventDefault();
                    return;
                  }
                  if (!hasSendableContent) return;
                  void sendAction("auto");
                }}
                className={`inline-flex h-8 shrink-0 items-center gap-1 rounded-md px-3 text-xs font-medium disabled:opacity-40 sm:h-7 sm:gap-1.5 ${
                  !hasSendableContent ? "opacity-40" : ""
                }`}
                style={{
                  background: "var(--accent)",
                  color: "var(--text-inverse)",
                }}
              >
                <Send size={14} />
                <span>{composerPrimaryLabel(live.busy, isEditingQueue)}</span>
              </button>
            </div>
          </div>
        </div>
      </div>

      {/* Fullscreen / Expanded Multi-Line Composer Modal */}
      {expandedEditorOpen &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            role="dialog"
            aria-modal="true"
            aria-label="全屏多行编辑"
            className="fixed inset-0 z-50 flex items-stretch justify-center bg-black/55 sm:items-center sm:p-6"
            onClick={() => setExpandedEditorOpen(false)}
          >
            <div
              className={`praxis-animate-in flex h-full w-full flex-col overflow-hidden sm:h-[min(82dvh,760px)] sm:rounded-2xl sm:border ${chatWide ? "sm:max-w-6xl" : "sm:max-w-4xl"}`}
              style={{
                background: "var(--bg-surface)",
                borderColor: "var(--border-default)",
                boxShadow: "var(--shadow-popover)",
                paddingTop: "env(safe-area-inset-top)",
                paddingBottom: "env(safe-area-inset-bottom)",
              }}
              onClick={(e) => e.stopPropagation()}
            >
              {/* Header */}
              <div
                className="flex shrink-0 items-center justify-between gap-2 border-b px-3 py-2 sm:px-4"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <div className="flex min-w-0 items-center gap-2">
                  <span className="text-xs font-semibold sm:text-sm">
                    {isEditingQueue ? `编辑待交付消息 #${editingQueueSeq}` : "多行编辑"}
                  </span>
                  <span
                    className="mono tabular text-[11px]"
                    style={{ color: "var(--text-muted)" }}
                  >
                    {activeInputText ? activeInputText.split("\n").length : 0} 行 ·{" "}
                    {activeInputText.length} 字
                  </span>
                  {currentModel && (
                    <span
                      className="mono hidden truncate rounded-full border px-2 py-0.5 text-[10px] sm:inline"
                      style={{
                        borderColor: "var(--border-subtle)",
                        background: "var(--bg-elevated)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      {shortModelName(currentModel)}
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  onClick={() => {
                    setExpandedEditorOpen(false);
                    requestAnimationFrame(() => textareaRef.current?.focus());
                  }}
                  className="inline-flex h-8 items-center gap-1 rounded-md border px-2.5 text-xs hover:bg-[var(--bg-hover)] sm:h-7"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                  title="收起全屏编辑（保留草稿，Esc）"
                >
                  <Minimize2 size={13} />
                  <span>收起</span>
                </button>
              </div>

              {/* Attached images, uploaded files & selection comments */}
              {!isEditingQueue &&
                (draft.images.length > 0 ||
                  draftFiles.length > 0 ||
                  draftComments.length > 0 ||
                  pendingImageAdds > 0) && (
                <div
                  className="shrink-0 border-b px-3 pt-2 sm:px-4"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  {renderAttachmentsRow("exp")}
                  {renderCommentChips("exp")}
                </div>
              )}

              {!isEditingQueue && <DraftReferences sessionId={sessionId} text={draft.text} />}
              {/* Full-height multiline textarea */}
              <textarea
                ref={expandedTextareaRef}
                value={activeInputText}
                readOnly={isEditingQueue && submitting}
                onChange={(e) => {
                  setActiveInputText(e.target.value);
                  setHistoryIdx(null);
                }}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
                  if (e.key === "Escape") {
                    e.preventDefault();
                    setExpandedEditorOpen(false);
                    requestAnimationFrame(() => textareaRef.current?.focus());
                    return;
                  }
                  if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                    e.preventDefault();
                    void sendAction("auto");
                  }
                }}
                onPaste={(e) => handleComposerPaste(e, expandedTextareaRef.current)}
                placeholder="在此自由输入多行内容（Enter 换行，Cmd/Ctrl+Enter 发送，支持粘贴图片、/命令、@文件）..."
                className="praxis-composer-input min-h-0 flex-1 w-full resize-none bg-transparent px-3 py-3 text-[var(--prose-size)] leading-relaxed focus:outline-none sm:px-5 sm:py-4"
              />

              {/* Footer */}
              <div
                className="flex shrink-0 flex-nowrap items-center justify-between gap-2 border-t px-3 py-2 sm:px-4"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <div className="flex min-w-0 items-center gap-2">
                  <button
                    type="button"
                    onClick={() => fileInputRef.current?.click()}
                    className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border px-2.5 text-xs hover:bg-[var(--bg-hover)] sm:h-7"
                    style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                  >
                    <Paperclip size={14} />
                    <span>附件</span>
                  </button>
                  <span
                    className="hidden truncate text-[11px] sm:inline"
                    style={{ color: "var(--text-muted)" }}
                  >
                    Enter 换行 · Cmd/Ctrl+Enter 发送 · Esc 收起
                  </span>
                </div>
                <div className="praxis-no-scrollbar flex shrink-0 flex-nowrap items-center gap-1.5 overflow-x-auto">
                  {live.busy && (
                    <button
                      type="button"
                      aria-label="停止当前回合"
                      onClick={() => void cancelTurn()}
                      className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border px-2.5 text-xs font-medium hover:bg-[var(--danger-soft)] sm:h-7"
                      style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
                      title="停止当前回合"
                    >
                      <Square size={11} />
                      <span>停止</span>
                    </button>
                  )}
                  {live.busy && queueOnly && (
                    <span
                      className="shrink-0 rounded px-1.5 py-0.5 text-[10px]"
                      style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                    >
                      仅支持排队
                    </span>
                  )}
                  {live.busy && !queueOnly && (
                    <button
                      type="button"
                      disabled={submitting || isEditingQueue || hasPendingAttachments || !hasSendableContent}
                      onClick={() => void sendAction("steer")}
                      className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border px-2.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40 sm:h-7"
                      style={{ borderColor: "var(--border-default)", color: "var(--warn)" }}
                      title="下一步补充：注入当前回合下一步，不打断工具"
                    >
                      <CornerDownLeft size={12} />
                      <span>下一步补充</span>
                    </button>
                  )}
                  {live.busy && (
                    <button
                      type="button"
                      disabled={submitting || isEditingQueue || hasPendingAttachments || !hasSendableContent}
                      onClick={() => {
                        const hasExtras =
                          draft.images.length > 0 ||
                          readyDraftFiles.length > 0 ||
                          draftComments.length > 0;
                        setExpandedEditorOpen(false);
                        setRedirectConfirm({
                          text: draft.text.trim() || (hasExtras ? "（仅附件）" : ""),
                          signature: draftContentSignature(
                            useAppStore.getState().drafts[sessionId] ?? EMPTY_DRAFT,
                          ),
                        });
                      }}
                      className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border px-2.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40 sm:h-7"
                      style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                      title="打断并改做：确认后停止当前回合并替换目标"
                    >
                      <FastForward size={12} />
                      <span>打断并改做</span>
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={submitting || (!isEditingQueue && hasPendingAttachments) || !hasSendableContent}
                    onClick={() => void sendAction("auto")}
                    className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-md px-3.5 text-xs font-medium disabled:opacity-40 sm:h-7"
                    style={{
                      background: "var(--accent)",
                      color: "var(--text-inverse)",
                    }}
                  >
                    <Send size={12} />
                    <span>{composerPrimaryLabel(live.busy, isEditingQueue)}</span>
                  </button>
                </div>
              </div>
            </div>
          </div>,
          document.body,
        )}

      <ScheduleSendPopover
        open={schedulePopoverOpen}
        anchorEl={sendBtnRef.current}
        onClose={() => setSchedulePopoverOpen(false)}
        sessionId={sessionId}
        initialPrompt={draft.text}
        onScheduled={(info, usedDraft) => {
          if (usedDraft) {
            consumeSubmittedDraft(sessionId, { text: draft.text });
          }
          pushToast("ok", `已安排定时发送，下次触发: ${new Date(info.next_at).toLocaleString()}`);
        }}
      />

      <ZoomLightbox
        open={Boolean(lightboxImage)}
        onClose={() => setLightboxImage(null)}
        title={lightboxImage?.name || "图片预览"}
        downloadUrl={lightboxImage?.url}
        downloadName={lightboxImage?.name || "image"}
      >
        {lightboxImage && (
          <img
            src={lightboxImage.url}
            alt={lightboxImage.name || "预览"}
            className="block max-w-none select-none"
            draggable={false}
          />
        )}
      </ZoomLightbox>
    </div>
  );
};
