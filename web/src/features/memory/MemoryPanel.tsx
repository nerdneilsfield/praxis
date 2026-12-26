import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  BookOpen,
  Check,
  FileText,
  Loader2,
  Pencil,
  Pin,
  Plus,
  RefreshCw,
  Search,
  Sparkles,
  Star,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import { useAppStore } from "../../stores/app";

export type MemoryScope = "project" | "global";
export type MemoryKind = "fact" | "preference" | "decision" | "episode";
export type MemoryMode = "auto" | "pinned" | "off";

export interface MemoryItem {
  id: string;
  scope: MemoryScope;
  workspace?: string | null;
  kind: MemoryKind | string;
  title: string;
  content: string;
  tags: string[];
  importance: number;
  pinned: boolean;
  auto_inject: boolean;
  file_path?: string | null;
  is_overview?: boolean;
  source_session_id?: string | null;
  created_at?: number;
  updated_at?: number;
}

export interface MemorySettings {
  mode: MemoryMode;
  max_items?: number;
  max_chars?: number;
}

export interface MemoryPanelProps {
  workspace: string;
  sessionId: string | null;
  digestTriggerSeq?: number;
  onDigestTriggered?: () => void;
  onOpenFile?: (path: string) => void;
}

interface DigestPreviewDraft {
  sourceSessionId: string;
  workspace: string;
  title: string;
  content: string;
  kind: MemoryKind;
  scope: MemoryScope;
  tagsText: string;
  importance: number;
}

type MemoryRpcCaller = {
  call: (method: string, params?: Record<string, unknown>) => Promise<unknown>;
};

const memoryRpc = rpc as unknown as MemoryRpcCaller;

const KIND_LABELS: Record<string, string> = {
  fact: "事实",
  preference: "偏好",
  decision: "决策",
  episode: "纪要",
  overview: "概览",
};

const SCOPE_LABELS: Record<string, string> = {
  project: "项目",
  global: "全局",
};

const MODE_OPTIONS: Array<{ value: MemoryMode; label: string; desc: string }> = [
  { value: "auto", label: "自动召回", desc: "置顶 + 语义/关键词按需注入" },
  { value: "pinned", label: "仅置顶", desc: "仅注入 Pin 的记忆" },
  { value: "off", label: "关闭", desc: "本轮不注入任何记忆" },
];

function isOverviewItem(mem: MemoryItem): boolean {
  if (mem.is_overview) return true;
  if (mem.id === "overview" || mem.kind === "overview") return true;
  const fp = mem.file_path ?? "";
  return fp === "MEMORY.md" || fp.endsWith("/MEMORY.md");
}

function normalizeMemoryItem(raw: unknown): MemoryItem | null {
  if (!raw || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const id = String(o.id ?? "");
  if (!id) return null;
  return {
    id,
    scope: o.scope === "global" ? "global" : "project",
    workspace: typeof o.workspace === "string" ? o.workspace : null,
    kind: typeof o.kind === "string" ? o.kind : "fact",
    title: String(o.title ?? ""),
    content: String(o.content ?? ""),
    tags: Array.isArray(o.tags) ? o.tags.map((t) => String(t)).filter(Boolean) : [],
    importance: typeof o.importance === "number" && Number.isFinite(o.importance) ? o.importance : 3,
    pinned: Boolean(o.pinned),
    auto_inject: o.auto_inject !== undefined ? Boolean(o.auto_inject) : true,
    file_path: typeof o.file_path === "string" ? o.file_path : null,
    is_overview: Boolean(o.is_overview),
    source_session_id: typeof o.source_session_id === "string" ? o.source_session_id : null,
    created_at: typeof o.created_at === "number" ? o.created_at : undefined,
    updated_at: typeof o.updated_at === "number" ? o.updated_at : undefined,
  };
}

function unwrapMemoriesResponse(res: unknown): {
  items: MemoryItem[];
  settings?: MemorySettings;
} {
  if (Array.isArray(res)) {
    return {
      items: res.map(normalizeMemoryItem).filter((x): x is MemoryItem => x !== null),
    };
  }
  if (!res || typeof res !== "object") {
    return { items: [] };
  }
  const o = res as Record<string, unknown>;
  const rawList = Array.isArray(o.hits)
    ? o.hits
    : Array.isArray(o.memories)
      ? o.memories
      : Array.isArray(o.items)
        ? o.items
        : Array.isArray(o.results)
          ? o.results
          : [];
  const items: MemoryItem[] = [];
  if (o.overview && typeof o.overview === "object") {
    const ov = normalizeMemoryItem({ ...(o.overview as Record<string, unknown>), is_overview: true });
    if (ov) items.push(ov);
  }
  for (const entry of rawList) {
    // memory/search might return RecalledMemory `{ memory, score, reason }`
    const candidate =
      entry && typeof entry === "object" && "memory" in (entry as Record<string, unknown>)
        ? (entry as Record<string, unknown>).memory
        : entry;
    const item = normalizeMemoryItem(candidate);
    if (item && !items.some((x) => x.id === item.id)) {
      items.push(item);
    }
  }
  let settings: MemorySettings | undefined;
  if (o.settings && typeof o.settings === "object") {
    const st = o.settings as Record<string, unknown>;
    const mode =
      st.mode === "pinned" || st.mode === "off" || st.mode === "auto" ? st.mode : "auto";
    settings = {
      mode,
      max_items: typeof st.max_items === "number" ? st.max_items : undefined,
      max_chars: typeof st.max_chars === "number" ? st.max_chars : undefined,
    };
  }
  return { items, settings };
}

function parseTags(raw: string): string[] {
  return raw
    .split(/[,，\s]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

export const MemoryPanel: React.FC<MemoryPanelProps> = ({
  workspace,
  sessionId,
  digestTriggerSeq = 0,
  onDigestTriggered,
  onOpenFile,
}) => {
  const pushToast = useAppStore((s) => s.pushToast);

  const [mode, setMode] = useState<MemoryMode>("auto");
  const [memories, setMemories] = useState<MemoryItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [searchQuery, setSearchQuery] = useState("");
  const [scopeFilter, setScopeFilter] = useState<"all" | MemoryScope>("all");
  const [kindFilter, setKindFilter] = useState<"all" | MemoryKind>("all");

  const [creating, setCreating] = useState(false);
  const [newScope, setNewScope] = useState<MemoryScope>("project");
  const [newKind, setNewKind] = useState<MemoryKind>("fact");
  const [newTitle, setNewTitle] = useState("");
  const [newContent, setNewContent] = useState("");
  const [newTags, setNewTags] = useState("");
  const [newImportance, setNewImportance] = useState(3);
  const [newPinned, setNewPinned] = useState(false);
  const [newAutoInject, setNewAutoInject] = useState(true);
  const [submittingCreate, setSubmittingCreate] = useState(false);

  const [editingId, setEditingId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState("");
  const [editContent, setEditContent] = useState("");
  const [editTags, setEditTags] = useState("");
  const [editImportance, setEditImportance] = useState(3);
  const [editKind, setEditKind] = useState<MemoryKind>("fact");
  const [savingEdit, setSavingEdit] = useState(false);

  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  const [digestLoading, setDigestLoading] = useState(false);
  const [digestDraft, setDigestDraft] = useState<DigestPreviewDraft | null>(null);
  const [digestSaving, setDigestSaving] = useState(false);
  const fetchGenRef = useRef(0);
  const digestGenRef = useRef(0);

  useEffect(() => {
    return () => {
      fetchGenRef.current += 1;
      digestGenRef.current += 1;
    };
  }, []);

  useEffect(() => {
    digestGenRef.current += 1;
    setDigestLoading(false);
    setDigestDraft((prev) =>
      prev && (prev.sourceSessionId !== (sessionId ?? "") || prev.workspace !== workspace)
        ? null
        : prev,
    );
  }, [sessionId, workspace]);

  const fetchMemories = useCallback(async () => {
    const gen = ++fetchGenRef.current;
    setLoading(true);
    setError(null);
    try {
      const q = searchQuery.trim();
      const params: Record<string, unknown> = {
        workspace: workspace || undefined,
        scope: scopeFilter === "all" ? undefined : scopeFilter,
        kind: kindFilter === "all" ? undefined : kindFilter,
      };
      const res = q
        ? await memoryRpc.call("memory/search", { ...params, query: q })
        : await memoryRpc.call("memory/list", params);
      if (fetchGenRef.current !== gen) return;
      const parsed = unwrapMemoriesResponse(res);
      setMemories(parsed.items);
      if (parsed.settings) {
        setMode(parsed.settings.mode);
      }
    } catch (err) {
      if (fetchGenRef.current !== gen) return;
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (fetchGenRef.current === gen) {
        setLoading(false);
      }
    }
  }, [workspace, searchQuery, scopeFilter, kindFilter]);

  useEffect(() => {
    void fetchMemories();
  }, [fetchMemories]);

  const handleModeChange = async (nextMode: MemoryMode) => {
    const prev = mode;
    setMode(nextMode);
    try {
      await memoryRpc.call("memory/setSettings", {
        workspace: workspace || undefined,
        mode: nextMode,
      });
      pushToast("ok", `记忆模式已切换为「${MODE_OPTIONS.find((m) => m.value === nextMode)?.label}」`);
    } catch (err) {
      setMode(prev);
      pushToast("error", `切换失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newTitle.trim() || !newContent.trim()) return;
    setSubmittingCreate(true);
    try {
      await memoryRpc.call("memory/create", {
        scope: newScope,
        workspace: newScope === "project" ? workspace || undefined : undefined,
        kind: newKind,
        title: newTitle.trim(),
        content: newContent.trim(),
        tags: parseTags(newTags),
        importance: newImportance,
        pinned: newPinned,
        auto_inject: newAutoInject,
        source_session_id: sessionId || undefined,
      });
      setCreating(false);
      setNewTitle("");
      setNewContent("");
      setNewTags("");
      setNewImportance(3);
      setNewPinned(false);
      setNewAutoInject(true);
      pushToast("ok", "已创建记忆");
      await fetchMemories();
    } catch (err) {
      pushToast("error", `创建失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setSubmittingCreate(false);
    }
  };

  const startEdit = (mem: MemoryItem) => {
    setEditingId(mem.id);
    setEditTitle(mem.title);
    setEditContent(mem.content);
    setEditTags(mem.tags.join(", "));
    setEditImportance(mem.importance);
    setEditKind(
      mem.kind === "preference" || mem.kind === "decision" || mem.kind === "episode"
        ? mem.kind
        : "fact",
    );
  };

  const saveEdit = async (mem: MemoryItem) => {
    if (!editContent.trim()) return;
    setSavingEdit(true);
    try {
      const overview = isOverviewItem(mem);
      await memoryRpc.call(
        "memory/update",
        overview
          ? {
              id: mem.id,
              workspace: workspace || undefined,
              content: editContent.trim(),
            }
          : {
              id: mem.id,
              workspace: workspace || undefined,
              title: editTitle.trim() || mem.title,
              content: editContent.trim(),
              tags: parseTags(editTags),
              importance: editImportance,
              kind: editKind,
            },
      );
      setEditingId(null);
      pushToast("ok", "已更新记忆");
      await fetchMemories();
    } catch (err) {
      pushToast("error", `更新失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setSavingEdit(false);
    }
  };

  const toggleField = async (mem: MemoryItem, field: "pinned" | "auto_inject") => {
    setBusyId(mem.id);
    try {
      await memoryRpc.call("memory/update", {
        id: mem.id,
        workspace: isOverviewItem(mem) ? undefined : workspace || undefined,
        [field]: !mem[field],
      });
      setMemories((prev) =>
        prev.map((m) => (m.id === mem.id ? { ...m, [field]: !m[field] } : m)),
      );
    } catch (err) {
      pushToast("error", `更新失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setBusyId(null);
    }
  };

  const handleDelete = async (mem: MemoryItem) => {
    setBusyId(mem.id);
    try {
      const res = (await memoryRpc.call("memory/delete", {
        id: mem.id,
        workspace: workspace || undefined,
      })) as { deleted?: boolean } | null | undefined;
      setConfirmDeleteId(null);
      if (res && res.deleted === false) {
        pushToast("info", "该记忆已不存在");
        await fetchMemories();
        return;
      }
      pushToast("ok", "已删除记忆");
      setMemories((prev) => prev.filter((m) => m.id !== mem.id));
    } catch (err) {
      pushToast("error", `删除失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setBusyId(null);
    }
  };

  const handleDigestPreview = useCallback(async () => {
    if (!sessionId) {
      pushToast("warn", "请先选择一个会话");
      return;
    }
    const targetSessionId = sessionId;
    const targetWorkspace = workspace;
    const gen = ++digestGenRef.current;
    setDigestLoading(true);
    try {
      const res = await memoryRpc.call("memory/digest", {
        session_id: targetSessionId,
        workspace: targetWorkspace || undefined,
        save: false,
      });
      if (digestGenRef.current !== gen) return;
      const o = (res && typeof res === "object" ? res : {}) as Record<string, unknown>;
      const firstCandidate = Array.isArray(o.memories)
        ? (o.memories[0] as Record<string, unknown> | undefined)
        : Array.isArray(o.candidates)
          ? (o.candidates[0] as Record<string, unknown> | undefined)
          : o.memory && typeof o.memory === "object"
            ? (o.memory as Record<string, unknown>)
            : o;
      const title = String(firstCandidate?.title ?? "会话关键纪要");
      const content = String(firstCandidate?.content ?? firstCandidate?.summary ?? "");
      if (!content.trim()) {
        pushToast("info", "当前会话暂无可提取的新增记忆");
        return;
      }
      const kindRaw = String(firstCandidate?.kind ?? "episode");
      const kind: MemoryKind =
        kindRaw === "fact" || kindRaw === "preference" || kindRaw === "decision"
          ? kindRaw
          : "episode";
      const scope: MemoryScope = firstCandidate?.scope === "global" ? "global" : "project";
      const tags = Array.isArray(firstCandidate?.tags)
        ? firstCandidate.tags.map(String).join(", ")
        : "";
      const importance =
        typeof firstCandidate?.importance === "number" ? firstCandidate.importance : 4;

      setDigestDraft({
        sourceSessionId: targetSessionId,
        workspace: targetWorkspace,
        title,
        content,
        kind,
        scope,
        tagsText: tags,
        importance,
      });
    } catch (err) {
      if (digestGenRef.current !== gen) return;
      pushToast("error", `提取失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      if (digestGenRef.current === gen) {
        setDigestLoading(false);
      }
    }
  }, [sessionId, workspace, pushToast]);

  const handleDigestPreviewRef = useRef(handleDigestPreview);
  handleDigestPreviewRef.current = handleDigestPreview;
  const onDigestTriggeredRef = useRef(onDigestTriggered);
  onDigestTriggeredRef.current = onDigestTriggered;
  const handledDigestSeqRef = useRef(0);

  useEffect(() => {
    const win = window as Window & { __praxisMemoryPanelMounted?: boolean };
    win.__praxisMemoryPanelMounted = true;
    const onTriggerDigest = () => {
      void handleDigestPreviewRef.current();
    };
    window.addEventListener("praxis:trigger-memory-digest", onTriggerDigest);
    return () => {
      win.__praxisMemoryPanelMounted = false;
      window.removeEventListener("praxis:trigger-memory-digest", onTriggerDigest);
    };
  }, []);

  useEffect(() => {
    if (digestTriggerSeq > 0 && digestTriggerSeq !== handledDigestSeqRef.current) {
      handledDigestSeqRef.current = digestTriggerSeq;
      onDigestTriggeredRef.current?.();
      void handleDigestPreviewRef.current();
    }
  }, [digestTriggerSeq]);

  const handleDigestConfirmSave = async () => {
    if (!digestDraft || !digestDraft.sourceSessionId) return;
    setDigestSaving(true);
    try {
      const targetWorkspace =
        digestDraft.scope === "project" ? digestDraft.workspace || undefined : undefined;
      const title = digestDraft.title.trim() || "会话关键纪要";
      const content = digestDraft.content.trim();
      const tags = parseTags(digestDraft.tagsText);

      let savedId: string | null = null;
      if (digestDraft.kind === "episode") {
        const digestRes = await memoryRpc.call("memory/digest", {
          session_id: digestDraft.sourceSessionId,
          workspace: targetWorkspace,
          scope: digestDraft.scope,
          save: true,
        });
        const savedList = unwrapMemoriesResponse(digestRes).items;
        const candidateId = savedList[0]?.id;
        if (candidateId && !candidateId.startsWith("preview_")) {
          savedId = candidateId;
        }
      } else {
        const listRes = await memoryRpc.call("memory/list", {
          workspace: targetWorkspace,
          scope: digestDraft.scope,
          kind: digestDraft.kind,
        });
        const existing = unwrapMemoriesResponse(listRes).items.find(
          (m) =>
            !isOverviewItem(m) &&
            m.source_session_id === digestDraft.sourceSessionId &&
            m.kind === digestDraft.kind &&
            m.scope === digestDraft.scope,
        );
        if (existing) {
          savedId = existing.id;
        }
      }

      if (savedId) {
        await memoryRpc.call("memory/update", {
          id: savedId,
          workspace: targetWorkspace,
          title,
          content,
          tags,
          importance: digestDraft.importance,
          kind: digestDraft.kind,
        });
      } else {
        await memoryRpc.call("memory/create", {
          scope: digestDraft.scope,
          workspace: targetWorkspace,
          kind: digestDraft.kind,
          title,
          content,
          tags,
          importance: digestDraft.importance,
          source_session_id: digestDraft.sourceSessionId,
        });
      }
      setDigestDraft(null);
      pushToast("ok", "已保存本会话记忆纪要");
      await fetchMemories();
    } catch (err) {
      pushToast("error", `保存失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setDigestSaving(false);
    }
  };

  const displayedMemories = useMemo(() => {
    return [...memories].sort((a, b) => {
      const ovA = isOverviewItem(a) ? 1 : 0;
      const ovB = isOverviewItem(b) ? 1 : 0;
      if (ovA !== ovB) return ovB - ovA;
      if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
      return b.importance - a.importance;
    });
  }, [memories]);

  return (
    <div className="flex h-full flex-col gap-3 overflow-y-auto p-3 text-xs">
      {/* Top mode switcher + digest CTA */}
      <div
        className="rounded-lg border p-2.5"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
      >
        <div className="mb-2 flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 font-semibold" style={{ color: "var(--text-primary)" }}>
            <BookOpen size={14} style={{ color: "var(--accent)" }} />
            <span>Markdown 记忆模式</span>
          </div>
          <button
            type="button"
            onClick={() => void fetchMemories()}
            className="rounded p-1 hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-secondary)" }}
            title="刷新记忆列表"
          >
            <RefreshCw size={13} className={loading ? "animate-spin" : ""} />
          </button>
        </div>

        <div
          className="grid grid-cols-3 gap-1 rounded-md border p-0.5"
          style={{ borderColor: "var(--border-default)", background: "var(--bg-canvas)" }}
        >
          {MODE_OPTIONS.map((opt) => {
            const active = mode === opt.value;
            return (
              <button
                key={opt.value}
                type="button"
                onClick={() => void handleModeChange(opt.value)}
                className="rounded px-2 py-1 text-center font-medium transition-colors"
                style={
                  active
                    ? { background: "var(--accent-soft)", color: "var(--accent)" }
                    : { color: "var(--text-secondary)" }
                }
                title={opt.desc}
              >
                {opt.label}
              </button>
            );
          })}
        </div>

        <div className="mt-2 flex items-center justify-between gap-2">
          <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
            {MODE_OPTIONS.find((m) => m.value === mode)?.desc}
          </span>
          <button
            type="button"
            disabled={!sessionId || digestLoading}
            onClick={() => void handleDigestPreview()}
            className="inline-flex shrink-0 items-center gap-1 rounded-md px-2.5 py-1 text-[11px] font-medium disabled:opacity-45"
            style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
            title="从当前会话提取关键决策、事实与纪要"
          >
            {digestLoading ? <Loader2 size={12} className="animate-spin" /> : <Sparkles size={12} />}
            <span>一键提取本会话记忆</span>
          </button>
        </div>
      </div>

      {/* Digest preview card */}
      {digestDraft && (
        <div
          className="rounded-lg border p-2.5"
          style={{ borderColor: "var(--signal-border)", background: "var(--bg-elevated)" }}
        >
          <div className="mb-2 flex items-center justify-between">
            <span className="inline-flex items-center gap-1 font-semibold" style={{ color: "var(--signal)" }}>
              <Sparkles size={13} />
              <span>提取预览（可编辑后保存）</span>
            </span>
            <button
              type="button"
              onClick={() => setDigestDraft(null)}
              className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
            >
              <X size={13} />
            </button>
          </div>
          <div className="space-y-2">
            <input
              value={digestDraft.title}
              onChange={(e) => setDigestDraft({ ...digestDraft, title: e.target.value })}
              placeholder="记忆标题"
              className="w-full rounded border px-2 py-1 text-xs"
              style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
            />
            <div className="grid grid-cols-2 gap-2">
              <select
                value={digestDraft.scope}
                onChange={(e) =>
                  setDigestDraft({ ...digestDraft, scope: e.target.value as MemoryScope })
                }
                className="rounded border px-2 py-1 text-xs"
                style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
              >
                <option value="project">项目级</option>
                <option value="global">全局级</option>
              </select>
              <select
                value={digestDraft.kind}
                onChange={(e) =>
                  setDigestDraft({ ...digestDraft, kind: e.target.value as MemoryKind })
                }
                className="rounded border px-2 py-1 text-xs"
                style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
              >
                <option value="episode">纪要 (episode)</option>
                <option value="decision">决策 (decision)</option>
                <option value="fact">事实 (fact)</option>
                <option value="preference">偏好 (preference)</option>
              </select>
            </div>
            <textarea
              rows={4}
              value={digestDraft.content}
              onChange={(e) => setDigestDraft({ ...digestDraft, content: e.target.value })}
              className="w-full rounded border px-2 py-1.5 text-xs"
              style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
            />
            <input
              value={digestDraft.tagsText}
              onChange={(e) => setDigestDraft({ ...digestDraft, tagsText: e.target.value })}
              placeholder="标签（逗号分隔）"
              className="w-full rounded border px-2 py-1 text-xs"
              style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
            />
            <div className="flex items-center justify-end gap-2">
              <button
                type="button"
                onClick={() => setDigestDraft(null)}
                className="rounded border px-2.5 py-1 hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)" }}
              >
                放弃
              </button>
              <button
                type="button"
                disabled={digestSaving || !digestDraft.content.trim()}
                onClick={() => void handleDigestConfirmSave()}
                className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium disabled:opacity-45"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                {digestSaving ? <Loader2 size={12} className="animate-spin" /> : <Check size={12} />}
                <span>确认保存</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Search + filters + new */}
      <div className="space-y-2">
        <div className="flex items-center gap-1.5">
          <div className="relative flex-1">
            <Search
              size={13}
              className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2"
              style={{ color: "var(--text-muted)" }}
            />
            <input
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="搜索记忆标题、正文或标签…"
              className="w-full rounded-md border py-1.5 pl-7 pr-2 text-xs"
              style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
            />
          </div>
          <button
            type="button"
            onClick={() => setCreating((v) => !v)}
            className="inline-flex shrink-0 items-center gap-1 rounded-md border px-2.5 py-1.5 font-medium hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: creating ? "var(--accent-border)" : "var(--border-default)",
              background: creating ? "var(--accent-soft)" : "var(--bg-surface)",
              color: creating ? "var(--accent)" : "var(--text-primary)",
            }}
          >
            <Plus size={13} />
            <span>新建记忆</span>
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <div
            className="inline-flex rounded border p-0.5 text-[11px]"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
          >
            {(["all", "project", "global"] as const).map((sc) => (
              <button
                key={sc}
                type="button"
                onClick={() => setScopeFilter(sc)}
                className="rounded px-2 py-0.5"
                style={
                  scopeFilter === sc
                    ? { background: "var(--accent-soft)", color: "var(--accent)" }
                    : { color: "var(--text-secondary)" }
                }
              >
                {sc === "all" ? "全部" : SCOPE_LABELS[sc]}
              </button>
            ))}
          </div>

          <div
            className="inline-flex flex-wrap rounded border p-0.5 text-[11px]"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
          >
            {(["all", "fact", "preference", "decision", "episode"] as const).map((kd) => (
              <button
                key={kd}
                type="button"
                onClick={() => setKindFilter(kd)}
                className="rounded px-2 py-0.5"
                style={
                  kindFilter === kd
                    ? { background: "var(--accent-soft)", color: "var(--accent)" }
                    : { color: "var(--text-secondary)" }
                }
              >
                {kd === "all" ? "全部类型" : KIND_LABELS[kd]}
              </button>
            ))}
          </div>
        </div>
      </div>

      {/* Inline create form */}
      {creating && (
        <form
          onSubmit={(e) => void handleCreate(e)}
          className="space-y-2 rounded-lg border p-2.5"
          style={{ borderColor: "var(--accent-border)", background: "var(--bg-surface)" }}
        >
          <div className="flex items-center justify-between">
            <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
              新建 Markdown 记忆
            </span>
            <button
              type="button"
              onClick={() => setCreating(false)}
              className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
            >
              <X size={13} />
            </button>
          </div>
          <div className="grid grid-cols-2 gap-2">
            <select
              value={newScope}
              onChange={(e) => setNewScope(e.target.value as MemoryScope)}
              className="rounded border px-2 py-1 text-xs"
              style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
            >
              <option value="project">项目作用域</option>
              <option value="global">全局作用域</option>
            </select>
            <select
              value={newKind}
              onChange={(e) => setNewKind(e.target.value as MemoryKind)}
              className="rounded border px-2 py-1 text-xs"
              style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
            >
              <option value="fact">事实 (fact)</option>
              <option value="preference">偏好 (preference)</option>
              <option value="decision">决策 (decision)</option>
              <option value="episode">纪要 (episode)</option>
            </select>
          </div>
          <input
            required
            value={newTitle}
            onChange={(e) => setNewTitle(e.target.value)}
            placeholder="标题（如：测试命令约定）"
            className="w-full rounded border px-2 py-1 text-xs"
            style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
          />
          <textarea
            required
            rows={3}
            value={newContent}
            onChange={(e) => setNewContent(e.target.value)}
            placeholder="记忆正文（支持 Markdown）…"
            className="w-full rounded border px-2 py-1.5 text-xs"
            style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
          />
          <div className="flex flex-wrap items-center gap-2">
            <input
              value={newTags}
              onChange={(e) => setNewTags(e.target.value)}
              placeholder="标签（逗号分隔）"
              className="min-w-0 flex-1 rounded border px-2 py-1 text-xs"
              style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
            />
            <div className="flex items-center gap-0.5" title="重要度">
              {[1, 2, 3, 4, 5].map((star) => (
                <button
                  key={star}
                  type="button"
                  onClick={() => setNewImportance(star)}
                  className="p-0.5"
                >
                  <Star
                    size={12}
                    fill={star <= newImportance ? "var(--warn)" : "none"}
                    style={{ color: star <= newImportance ? "var(--warn)" : "var(--text-muted)" }}
                  />
                </button>
              ))}
            </div>
          </div>
          <div className="flex items-center justify-between gap-2 pt-1">
            <div className="flex items-center gap-3 text-[11px]" style={{ color: "var(--text-secondary)" }}>
              <label className="inline-flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  checked={newPinned}
                  onChange={(e) => setNewPinned(e.target.checked)}
                />
                <span>置顶 (Pin)</span>
              </label>
              <label className="inline-flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  checked={newAutoInject}
                  onChange={(e) => setNewAutoInject(e.target.checked)}
                />
                <span>自动注入</span>
              </label>
            </div>
            <button
              type="submit"
              disabled={submittingCreate || !newTitle.trim() || !newContent.trim()}
              className="inline-flex items-center gap-1 rounded px-3 py-1 font-medium disabled:opacity-45"
              style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
            >
              {submittingCreate && <Loader2 size={12} className="animate-spin" />}
              <span>保存</span>
            </button>
          </div>
        </form>
      )}

      {error && (
        <div
          className="rounded-md border px-2.5 py-2 text-[11px]"
          style={{
            borderColor: "var(--danger)",
            background: "var(--danger-soft)",
            color: "var(--danger)",
          }}
        >
          加载记忆失败: {error}
        </div>
      )}

      {/* Memory cards */}
      {displayedMemories.length === 0 && !loading ? (
        <div
          className="rounded-lg border border-dashed py-8 text-center text-[11px]"
          style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
        >
          {searchQuery.trim() ? "没有匹配的记忆条目" : "暂无记忆，点击「新建记忆」或「一键提取本会话记忆」"}
        </div>
      ) : (
        <div className="space-y-2">
          {displayedMemories.map((mem) => {
            const overview = isOverviewItem(mem);
            const isEditing = editingId === mem.id;
            const isBusy = busyId === mem.id;
            return (
              <div
                key={mem.id}
                className="rounded-lg border p-2.5 transition-colors"
                style={{
                  borderColor: overview
                    ? "var(--accent-border)"
                    : mem.pinned
                      ? "var(--signal-border)"
                      : "var(--border-subtle)",
                  background: "var(--bg-surface)",
                }}
              >
                {isEditing ? (
                  <div className="space-y-2">
                    {!overview && (
                      <div className="flex items-center gap-2">
                        <input
                          value={editTitle}
                          onChange={(e) => setEditTitle(e.target.value)}
                          className="min-w-0 flex-1 rounded border px-2 py-1 text-xs"
                          style={{
                            borderColor: "var(--border-default)",
                            background: "var(--bg-input)",
                          }}
                        />
                        <select
                          value={editKind}
                          onChange={(e) => setEditKind(e.target.value as MemoryKind)}
                          className="rounded border px-2 py-1 text-xs"
                          style={{
                            borderColor: "var(--border-default)",
                            background: "var(--bg-input)",
                          }}
                        >
                          <option value="fact">事实</option>
                          <option value="preference">偏好</option>
                          <option value="decision">决策</option>
                          <option value="episode">纪要</option>
                        </select>
                      </div>
                    )}
                    <textarea
                      rows={4}
                      value={editContent}
                      onChange={(e) => setEditContent(e.target.value)}
                      className="w-full rounded border px-2 py-1.5 text-xs"
                      style={{
                        borderColor: "var(--border-default)",
                        background: "var(--bg-input)",
                      }}
                    />
                    {!overview && (
                      <div className="flex items-center gap-2">
                        <input
                          value={editTags}
                          onChange={(e) => setEditTags(e.target.value)}
                          placeholder="标签（逗号分隔）"
                          className="min-w-0 flex-1 rounded border px-2 py-1 text-xs"
                          style={{
                            borderColor: "var(--border-default)",
                            background: "var(--bg-input)",
                          }}
                        />
                        <div className="flex items-center gap-0.5">
                          {[1, 2, 3, 4, 5].map((star) => (
                            <button
                              key={star}
                              type="button"
                              onClick={() => setEditImportance(star)}
                              className="p-0.5"
                            >
                              <Star
                                size={12}
                                fill={star <= editImportance ? "var(--warn)" : "none"}
                                style={{
                                  color: star <= editImportance ? "var(--warn)" : "var(--text-muted)",
                                }}
                              />
                            </button>
                          ))}
                        </div>
                      </div>
                    )}
                    <div className="flex justify-end gap-1.5">
                      <button
                        type="button"
                        onClick={() => setEditingId(null)}
                        className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-default)" }}
                      >
                        取消
                      </button>
                      <button
                        type="button"
                        disabled={savingEdit || !editContent.trim()}
                        onClick={() => void saveEdit(mem)}
                        className="inline-flex items-center gap-1 rounded px-2.5 py-1 text-[11px] font-medium disabled:opacity-45"
                        style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                      >
                        {savingEdit && <Loader2 size={11} className="animate-spin" />}
                        <span>保存</span>
                      </button>
                    </div>
                  </div>
                ) : (
                  <>
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          {overview && (
                            <span
                              className="mono rounded px-1.5 py-0.5 text-[10px] font-semibold"
                              style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                            >
                              MEMORY.md 概览
                            </span>
                          )}
                          <span
                            className="font-semibold"
                            style={{ color: "var(--text-primary)" }}
                          >
                            {mem.title || (overview ? "项目记忆概览" : mem.id)}
                          </span>
                          <span
                            className="rounded px-1.5 py-0.5 text-[10px]"
                            style={{
                              background: "var(--bg-elevated)",
                              color: "var(--text-secondary)",
                            }}
                          >
                            {SCOPE_LABELS[mem.scope] ?? mem.scope}
                          </span>
                          {!overview && (
                            <span
                              className="rounded px-1.5 py-0.5 text-[10px]"
                              style={{
                                background: "var(--bg-elevated)",
                                color: "var(--text-secondary)",
                              }}
                            >
                              {KIND_LABELS[mem.kind] ?? mem.kind}
                            </span>
                          )}
                        </div>
                      </div>

                      <div className="flex shrink-0 items-center gap-1">
                        {!overview && (
                          <>
                            <button
                              type="button"
                              disabled={isBusy}
                              onClick={() => void toggleField(mem, "pinned")}
                              className="rounded p-1 hover:bg-[var(--bg-hover)]"
                              style={{
                                color: mem.pinned ? "var(--signal)" : "var(--text-muted)",
                              }}
                              title={mem.pinned ? "取消置顶" : "置顶 (Pin)"}
                            >
                              <Pin size={12} />
                            </button>
                            <button
                              type="button"
                              disabled={isBusy}
                              onClick={() => void toggleField(mem, "auto_inject")}
                              className="rounded p-1 hover:bg-[var(--bg-hover)]"
                              style={{
                                color: mem.auto_inject ? "var(--ok)" : "var(--text-muted)",
                              }}
                              title={mem.auto_inject ? "自动注入已开启" : "自动注入已关闭"}
                            >
                              <Zap size={12} />
                            </button>
                          </>
                        )}
                        <button
                          type="button"
                          onClick={() => startEdit(mem)}
                          className="rounded p-1 hover:bg-[var(--bg-hover)]"
                          style={{ color: "var(--text-secondary)" }}
                          title="编辑"
                        >
                          <Pencil size={12} />
                        </button>
                        {!overview && (
                          confirmDeleteId === mem.id ? (
                            <div className="flex items-center gap-1">
                              <button
                                type="button"
                                disabled={isBusy}
                                onClick={() => void handleDelete(mem)}
                                className="rounded px-1.5 py-0.5 text-[10px] font-medium"
                                style={{
                                  background: "var(--danger)",
                                  color: "var(--text-inverse)",
                                }}
                              >
                                确认删除
                              </button>
                              <button
                                type="button"
                                onClick={() => setConfirmDeleteId(null)}
                                className="rounded px-1 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                              >
                                取消
                              </button>
                            </div>
                          ) : (
                            <button
                              type="button"
                              onClick={() => setConfirmDeleteId(mem.id)}
                              className="rounded p-1 hover:bg-[var(--bg-hover)]"
                              style={{ color: "var(--text-muted)" }}
                              title="删除"
                            >
                              <Trash2 size={12} />
                            </button>
                          )
                        )}
                      </div>
                    </div>

                    <div
                      className="mt-1.5 whitespace-pre-wrap break-words text-[11px] leading-relaxed"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      {mem.content}
                    </div>

                    <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-[10px]">
                      <div className="flex flex-wrap items-center gap-1">
                        {!overview && (
                          <span className="inline-flex items-center gap-0.5 mr-1" title={`重要度 ${mem.importance}/5`}>
                            {[1, 2, 3, 4, 5].map((star) => (
                              <Star
                                key={star}
                                size={10}
                                fill={star <= mem.importance ? "var(--warn)" : "none"}
                                style={{
                                  color: star <= mem.importance ? "var(--warn)" : "var(--text-muted)",
                                }}
                              />
                            ))}
                          </span>
                        )}
                        {mem.tags.map((tag) => (
                          <span
                            key={tag}
                            className="rounded px-1.5 py-0.5"
                            style={{
                              background: "var(--bg-elevated)",
                              color: "var(--text-secondary)",
                            }}
                          >
                            #{tag}
                          </span>
                        ))}
                      </div>

                      {mem.file_path && (
                        <button
                          type="button"
                          onClick={() => onOpenFile?.(mem.file_path!)}
                          disabled={!onOpenFile}
                          className="mono inline-flex max-w-full items-center gap-1 truncate rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)] disabled:cursor-default"
                          style={{ color: "var(--accent)" }}
                          title={`在文件工作台中打开 ${mem.file_path}`}
                        >
                          <FileText size={10} className="shrink-0" />
                          <span className="truncate">{mem.file_path}</span>
                        </button>
                      )}
                    </div>
                  </>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
