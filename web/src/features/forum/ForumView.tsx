import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Archive,
  ArchiveRestore,
  ArrowLeft,
  Bot,
  CheckCircle2,
  Copy,
  Edit3,
  Eye,
  FolderGit2,
  Loader2,
  MessageSquare,
  MessageSquareText,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Reply,
  RotateCcw,
  Search,
  Send,
  Star,
  Tag,
  Terminal,
  Trash2,
  User,
  X,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import { ackForumPost } from "../../rpc/sync";
import type { ForumPostDetail, ForumPostSummary, ForumReply } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { RichMarkdown } from "../../components/RichMarkdown";
import { clearFavoritedByPostId } from "../chat/Timeline";
import { copyText } from "@/utils/clipboard";

const DEFAULT_CATEGORIES = [
  "general",
  "findings",
  "decisions",
  "questions",
  "bugs",
  "status",
] as const;

const CATEGORY_LABELS: Record<string, string> = {
  general: "综合讨论",
  findings: "发现结论",
  decisions: "决策对齐",
  questions: "问题求助",
  bugs: "缺陷排查",
  status: "进度同步",
  favorites: "收藏回答",
};

function parseFavoriteReplyMeta(body: string): { sessionId: string; seq?: number } | null {
  const m = body.match(/<!--\s*praxis-fav:\s*session=([^\s]+)(?:\s+seq=(\d+))?\s*-->/);
  if (!m) return null;
  const sessionId = m[1]?.trim();
  if (!sessionId) return null;
  const seq = m[2] ? Number.parseInt(m[2], 10) : undefined;
  return { sessionId, seq: seq !== undefined && Number.isFinite(seq) ? seq : undefined };
}

type StatusFilter = "" | "open" | "resolved" | "archived";

const STATUS_FILTER_OPTIONS: Array<{ id: StatusFilter; label: string }> = [
  { id: "", label: "活跃" },
  { id: "open", label: "进行中" },
  { id: "resolved", label: "已解决" },
  { id: "archived", label: "已归档" },
];

interface ReplyingToState {
  id: string;
  floor: number;
  authorName: string;
  preview: string;
}

function shortDir(path: string): string {
  const parts = path.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] || path;
}

function firstLinePreview(body: string, maxChars = 72): string {
  const line =
    body
      .split("\n")
      .map((l) => l.trim())
      .find(Boolean) ?? "";
  if (line.length <= maxChars) return line;
  return `${line.slice(0, maxChars).trimEnd()}…`;
}

function formatRelativeTime(ms: number): string {
  if (!ms || !Number.isFinite(ms)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (diffSec < 45) return "刚刚";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin} 分钟前`;
  const diffHour = Math.floor(diffMin / 60);
  if (diffHour < 24) return `${diffHour} 小时前`;
  const diffDay = Math.floor(diffHour / 24);
  if (diffDay === 1) return "昨天";
  if (diffDay < 7) return `${diffDay} 天前`;
  const d = new Date(ms);
  return `${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")} ${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

function formatFullTime(ms: number): string {
  if (!ms || !Number.isFinite(ms)) return "";
  const d = new Date(ms);
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const mi = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd} ${hh}:${mi}:${ss}`;
}

function statusBadgeMeta(status: string): { label: string; color: string; bg: string } {
  switch (status) {
    case "resolved":
      return { label: "已解决", color: "var(--ok)", bg: "var(--ok-soft)" };
    case "archived":
      return { label: "已归档", color: "var(--text-muted)", bg: "var(--bg-elevated)" };
    default:
      return { label: "进行中", color: "var(--accent)", bg: "var(--accent-soft)" };
  }
}

const AuthorBadge: React.FC<{
  kind: string;
  name: string;
  sessionId?: string | null;
  interactive?: boolean;
  onJumpSession?: (sessionId: string) => void;
}> = ({ kind, name, sessionId, interactive = false, onJumpSession }) => {
  const isAgent = kind === "agent";
  const isSystem = kind === "system";
  const color = isAgent
    ? "var(--accent)"
    : isSystem
      ? "var(--text-muted)"
      : "var(--signal)";
  const bg = isAgent
    ? "var(--accent-soft)"
    : isSystem
      ? "var(--bg-elevated)"
      : "var(--signal-soft)";
  const Icon = isAgent ? Bot : isSystem ? Terminal : User;

  if (interactive && sessionId && onJumpSession) {
    return (
      <button
        type="button"
        onClick={(e) => {
          e.stopPropagation();
          onJumpSession(sessionId);
        }}
        className="inline-flex max-w-full items-center gap-1 rounded-md border px-1.5 py-0.5 text-[11px] font-medium hover:brightness-110"
        style={{
          color,
          background: bg,
          borderColor: isAgent ? "var(--accent-border)" : "var(--border-subtle)",
        }}
        title={`点击跳转到会话 ${name} (${sessionId.slice(0, 8)})`}
      >
        <Icon size={11} className="shrink-0" />
        <span className="truncate">{name}</span>
      </button>
    );
  }

  return (
    <span
      className="inline-flex max-w-full items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-medium"
      style={{ color, background: bg }}
    >
      <Icon size={11} className="shrink-0" />
      <span className="truncate">{name}</span>
    </span>
  );
};

export const ForumView: React.FC = () => {
  const queryClient = useQueryClient();
  const connectionState = useAppStore((s) => s.connectionState);
  const activePostId = useAppStore((s) => s.activeForumPostId);
  const setActiveForumPostId = useAppStore((s) => s.setActiveForumPostId);
  const pendingForumTarget = useAppStore((s) => s.pendingForumTarget);
  const clearPendingForumTarget = useAppStore((s) => s.clearPendingForumTarget);
  const setHighlightSeq = useAppStore((s) => s.setHighlightSeq);
  const forumUnreadCount = useAppStore((s) => s.forumUnreadCount);
  const setForumUnreadCount = useAppStore((s) => s.setForumUnreadCount);
  const selectSession = useAppStore((s) => s.selectSession);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const pushToast = useAppStore((s) => s.pushToast);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);

  const [categoryFilter, setCategoryFilter] = useState<string | null>(null);
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("");
  const [tagFilter, setTagFilter] = useState<string | null>(null);
  const [searchInput, setSearchInput] = useState("");
  const [debouncedSearch, setDebouncedSearch] = useState("");

  // Detail & reply state
  const [replyBody, setReplyBody] = useState("");
  const [replyPreview, setReplyPreview] = useState(false);
  const [replyingTo, setReplyingTo] = useState<ReplyingToState | null>(null);
  const [submittingReply, setSubmittingReply] = useState(false);
  const [updatingPost, setUpdatingPost] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deletingPost, setDeletingPost] = useState(false);
  const replyTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const activePostIdRef = useRef<string | null>(activePostId);
  activePostIdRef.current = activePostId;
  const detailScrollRef = useRef<HTMLDivElement | null>(null);
  const [highlightTarget, setHighlightTarget] = useState<{
    postId: string;
    replyId: string;
  } | null>(null);

  // New post modal state
  const draft = useAppStore((s) => s.forumDraft);
  const [createOpen, setCreateOpen] = useState(Boolean(draft));
  const [newTitle, setNewTitle] = useState("");
  const [newCategory, setNewCategory] = useState(draft ? "findings" : "general");
  const [newTags, setNewTags] = useState("");
  const [newWorkspace, setNewWorkspace] = useState(
    () => draft?.workspace || selectedWorkspace || defaultWorkspace || "",
  );
  const [newBody, setNewBody] = useState(draft?.body ?? "");
  const [newPreview, setNewPreview] = useState(false);
  const [submittingPost, setSubmittingPost] = useState(false);

  // Clear unread badge when viewing forum in a visible tab
  useEffect(() => {
    const clearIfVisible = () => {
      if (
        (typeof document === "undefined" || document.visibilityState === "visible") &&
        useAppStore.getState().forumUnreadCount !== 0
      ) {
        setForumUnreadCount(0);
      }
    };
    clearIfVisible();
    if (typeof document === "undefined") return;
    document.addEventListener("visibilitychange", clearIfVisible);
    return () => document.removeEventListener("visibilitychange", clearIfVisible);
  }, [forumUnreadCount, setForumUnreadCount]);

  // Debounce search input
  useEffect(() => {
    const timer = setTimeout(() => {
      setDebouncedSearch(searchInput.trim());
    }, 180);
    return () => clearTimeout(timer);
  }, [searchInput]);

  // Reset per-post composer state and detail scroll position when switching active post
  useEffect(() => {
    setReplyBody("");
    setReplyPreview(false);
    setReplyingTo(null);
    setConfirmDelete(false);
    detailScrollRef.current?.scrollTo({ top: 0 });
  }, [activePostId]);

  useEffect(() => {
    if (draft) useAppStore.setState({ forumDraft: null });
  }, [draft]);

  function openNewPost() {
    if (!newBody && !newTitle) setNewWorkspace(selectedWorkspace || defaultWorkspace || "");
    setCreateOpen(true);
  }

  const {
    data: listData,
    isLoading: listLoading,
    isFetching: listFetching,
    refetch: refetchList,
  } = useQuery({
    queryKey: [
      "forum",
      "list",
      categoryFilter ?? "",
      statusFilter,
      tagFilter ?? "",
      debouncedSearch,
    ],
    queryFn: () =>
      rpc.call("forum/list", {
        category: categoryFilter ?? undefined,
        status: statusFilter || undefined,
        tag: tagFilter ?? undefined,
        search: debouncedSearch || undefined,
        limit: 100,
      }),
    enabled: connectionState === "connected",
  });

  const {
    data: detailData,
    isLoading: detailLoading,
    isFetching: detailFetching,
    error: detailError,
    refetch: refetchDetail,
  } = useQuery({
    queryKey: ["forum", "post", activePostId],
    queryFn: () => rpc.call("forum/get", { post_id: activePostId! }),
    enabled: connectionState === "connected" && Boolean(activePostId),
  });

  const { data: workspacesData } = useQuery({
    queryKey: ["workspaces"],
    queryFn: () => rpc.call("workspace/list", {}),
    enabled: connectionState === "connected" && createOpen,
  });

  const workspaceOptions = useMemo(() => {
    const set = new Set<string>(workspacesData?.workspaces ?? []);
    if (selectedWorkspace) set.add(selectedWorkspace);
    if (defaultWorkspace) set.add(defaultWorkspace);
    return Array.from(set);
  }, [workspacesData, selectedWorkspace, defaultWorkspace]);

  const categories = useMemo(() => {
    const seen = new Set<string>(DEFAULT_CATEGORIES);
    const out: string[] = [...DEFAULT_CATEGORIES];
    for (const raw of listData?.categories ?? []) {
      const c = raw.trim().toLowerCase();
      if (c && c !== "favorites" && !seen.has(c)) {
        seen.add(c);
        out.push(c);
      }
    }
    return out;
  }, [listData?.categories]);

  const posts = listData?.posts ?? [];
  const activePost: ForumPostDetail | null = detailData?.post ?? null;
  const replies: ForumReply[] = detailData?.replies ?? [];

  // Consume pendingForumTarget when navigating from timeline favorites or global search
  useEffect(() => {
    if (!pendingForumTarget) return;
    setActiveForumPostId(pendingForumTarget.postId);
    setHighlightTarget(
      pendingForumTarget.replyId
        ? { postId: pendingForumTarget.postId, replyId: pendingForumTarget.replyId }
        : null,
    );
    clearPendingForumTarget();
  }, [pendingForumTarget, setActiveForumPostId, clearPendingForumTarget]);

  // Scroll to and briefly highlight targeted reply once post detail finishes loading
  useEffect(() => {
    if (!highlightTarget || detailLoading || !activePost) return;
    if (activePost.id !== highlightTarget.postId) return;
    if (!replies.some((r) => r.id === highlightTarget.replyId)) return;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const raf = requestAnimationFrame(() => {
      const el = document.getElementById(`forum-reply-${highlightTarget.replyId}`);
      if (el) {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
      }
      timer = setTimeout(() => {
        setHighlightTarget((cur) =>
          cur && cur.replyId === highlightTarget.replyId ? null : cur,
        );
      }, 3200);
    });
    return () => {
      cancelAnimationFrame(raf);
      if (timer) clearTimeout(timer);
    };
  }, [highlightTarget, detailLoading, activePost, replies]);

  const replyLookup = useMemo(() => {
    const map = new Map<string, { floor: number; reply: ForumReply }>();
    replies.forEach((r, idx) => {
      map.set(r.id, { floor: idx + 1, reply: r });
    });
    return map;
  }, [replies]);

  const hasActiveFilters = Boolean(
    categoryFilter || statusFilter || tagFilter || debouncedSearch,
  );

  const resetFilters = () => {
    setCategoryFilter(null);
    setStatusFilter("");
    setTagFilter(null);
    setSearchInput("");
    setDebouncedSearch("");
  };

  const handleJumpSession = useCallback(
    (sessionId: string, seq?: number) => {
      selectSession(sessionId);
      setViewMode("chat");
      if (seq !== undefined && seq > 0) {
        void (async () => {
          try {
            const around = await rpc.call("session/historyAround", {
              session_id: sessionId,
              seq,
              before: 30,
              after: 30,
            });
            useAppStore
              .getState()
              .applyHistoryWindow(
                sessionId,
                around.events,
                around.before_truncated,
                around.after_truncated,
              );
            useAppStore.getState().setHighlightSeq(sessionId, seq);
          } catch (err) {
            useAppStore
              .getState()
              .pushToast(
                "error",
                `定位事件失败: ${err instanceof Error ? err.message : String(err)}`,
              );
          }
        })();
      } else if (seq !== undefined) {
        setHighlightSeq(sessionId, seq);
      }
    },
    [selectSession, setHighlightSeq, setViewMode],
  );

  const handleRefresh = useCallback(() => {
    void refetchList();
    if (activePostId) {
      void refetchDetail();
    }
  }, [refetchList, refetchDetail, activePostId]);

  const handleCopyShortId = async (postId: string) => {
    const shortId = postId.slice(0, 8);
    if (await copyText(shortId)) {
      pushToast("ok", `已复制帖子 ID: ${shortId}`);
    } else {
      pushToast("warn", "无法写入剪贴板");
    }
  };

  const handleUpdatePost = async (
    postId: string,
    patch: { pinned?: boolean; status?: string },
    successMsg: string,
  ) => {
    if (updatingPost) return;
    setUpdatingPost(true);
    try {
      await rpc.call("forum/update", { post_id: postId, ...patch });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["forum"] }),
        queryClient.invalidateQueries({ queryKey: ["forum", "post", postId] }),
      ]);
      pushToast("ok", successMsg);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setUpdatingPost(false);
    }
  };

  const handleDeletePost = async (postId: string) => {
    if (deletingPost) return;
    setDeletingPost(true);
    try {
      await rpc.call("forum/delete", { post_id: postId });
      clearFavoritedByPostId(postId);
      setConfirmDelete(false);
      if (activePostId === postId) {
        setActiveForumPostId(null);
      }
      await queryClient.invalidateQueries({ queryKey: ["forum"] });
      pushToast("ok", "已删除帖子");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingPost(false);
    }
  };

  const handleSubmitReply = async () => {
    const targetPostId = activePostId;
    if (!targetPostId || submittingReply) return;
    const body = replyBody.trim();
    if (!body) return;
    const nextReplyCount = Math.max(activePost?.reply_count ?? 0, replies.length) + 1;
    setSubmittingReply(true);
    try {
      await rpc.call("forum/reply", {
        post_id: targetPostId,
        body,
        parent_reply_id: replyingTo?.id ?? undefined,
        author_kind: "user",
      });
      ackForumPost(targetPostId, nextReplyCount);
      if (activePostIdRef.current === targetPostId) {
        setReplyBody("");
        setReplyPreview(false);
        setReplyingTo(null);
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["forum"] }),
        queryClient.invalidateQueries({ queryKey: ["forum", "post", targetPostId] }),
      ]);
      pushToast("ok", "回复已发布");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSubmittingReply(false);
    }
  };

  const handleCreatePost = async () => {
    if (submittingPost) return;
    const title = newTitle.trim();
    const body = newBody.trim();
    if (!title) {
      pushToast("warn", "请输入话题标题");
      return;
    }
    if (!body) {
      pushToast("warn", "请输入正文内容");
      return;
    }
    const category = newCategory.trim().toLowerCase() || "general";
    const tags = newTags
      .split(/[,\s]+/)
      .map((t) => t.trim())
      .filter(Boolean);

    setSubmittingPost(true);
    try {
      const res = await rpc.call("forum/post", {
        title,
        body,
        category,
        tags: tags.length > 0 ? tags : undefined,
        workspace: newWorkspace.trim() || undefined,
        author_kind: "user",
      });
      ackForumPost(res.post.id, res.post.reply_count, res.post.created_at);
      setCreateOpen(false);
      setNewTitle("");
      setNewCategory("general");
      setNewTags("");
      setNewBody("");
      setNewPreview(false);
      setActiveForumPostId(res.post.id);
      await queryClient.invalidateQueries({ queryKey: ["forum"] });
      pushToast("ok", "话题已发布");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSubmittingPost(false);
    }
  };

  // Close Create Modal on Escape
  useEffect(() => {
    if (!createOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !submittingPost) {
        setCreateOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [createOpen, submittingPost]);

  const activeStatusMeta = activePost ? statusBadgeMeta(activePost.status) : null;

  return (
    <div
      className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
      style={{ background: "var(--bg-canvas)", color: "var(--text-primary)" }}
    >
      {/* Top Toolbar */}
      <div
        className="stage-toolbar shrink-0 space-y-2 border-b px-3 py-2.5 text-xs sm:px-4"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <MessageSquareText size={15} className="shrink-0" style={{ color: "var(--signal)" }} />
            <span className="font-semibold tracking-tight">全局 Agent 论坛</span>
            <span
              className="tabular rounded px-1.5 py-0.5 text-[10px]"
              style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
            >
              {listData ? `${listData.total} 帖` : "—"}
            </span>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              onClick={handleRefresh}
              disabled={listFetching || detailFetching}
              className="inline-flex h-7 items-center gap-1 rounded-md border px-2 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{
                borderColor: "var(--border-default)",
                color: "var(--text-secondary)",
                background: "var(--bg-canvas)",
              }}
              title="刷新论坛"
              aria-label="刷新论坛"
            >
              <RefreshCw
                size={12}
                className={listFetching || detailFetching ? "animate-spin" : ""}
              />
              <span className="hidden sm:inline">刷新</span>
            </button>
            <button
              type="button"
              onClick={openNewPost}
              className="inline-flex h-7 items-center gap-1 rounded-md px-2.5 text-xs font-medium hover:brightness-110"
              style={{
                background: "var(--signal)",
                color: "var(--text-inverse)",
              }}
            >
              <Plus size={13} />
              <span>发新帖</span>
            </button>
          </div>
        </div>

        {/* Search & Status Filter */}
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative min-w-[160px] flex-1">
            <Search
              size={13}
              className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
              style={{ color: "var(--text-muted)" }}
            />
            <input
              value={searchInput}
              onChange={(e) => setSearchInput(e.target.value)}
              placeholder="搜索标题、正文、作者或标签..."
              className="w-full rounded-md border py-1 pl-8 pr-7 text-xs outline-none"
              style={{
                background: "var(--bg-input)",
                borderColor: "var(--border-default)",
                color: "var(--text-primary)",
              }}
            />
            {searchInput && (
              <button
                type="button"
                onClick={() => {
                  setSearchInput("");
                  setDebouncedSearch("");
                }}
                className="absolute right-1.5 top-1/2 -translate-y-1/2 rounded p-0.5 hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-muted)" }}
                aria-label="清除搜索"
              >
                <X size={12} />
              </button>
            )}
          </div>

          <div
            className="flex shrink-0 items-center gap-0.5 rounded-md border p-0.5"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
            role="tablist"
            aria-label="帖子状态筛选"
          >
            {STATUS_FILTER_OPTIONS.map((opt) => {
              const selected = statusFilter === opt.id;
              return (
                <button
                  key={opt.id || "active"}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  onClick={() => setStatusFilter(opt.id)}
                  className="rounded px-2 py-0.5 text-[11px] font-medium"
                  style={{
                    background: selected ? "var(--bg-active)" : "transparent",
                    color: selected ? "var(--text-primary)" : "var(--text-muted)",
                  }}
                >
                  {opt.label}
                </button>
              );
            })}
          </div>
        </div>

        {/* Category Capsules */}
        <div className="flex min-w-0 items-center gap-1.5">
          <div className="praxis-no-scrollbar flex min-w-0 flex-1 items-center gap-1.5 overflow-x-auto pb-0.5">
            <button
              type="button"
              onClick={() => setCategoryFilter(null)}
              className="shrink-0 rounded-full border px-2.5 py-0.5 text-[11px] font-medium"
              style={{
                borderColor: categoryFilter === null ? "var(--signal)" : "var(--border-subtle)",
                background: categoryFilter === null ? "var(--signal-soft)" : "var(--bg-canvas)",
                color: categoryFilter === null ? "var(--signal)" : "var(--text-secondary)",
              }}
            >
              全部
            </button>
            <button
              type="button"
              onClick={() =>
                setCategoryFilter((cur) => (cur === "favorites" ? null : "favorites"))
              }
              title="仅看工作区收藏回答 (favorites)"
              className="inline-flex shrink-0 items-center gap-1 rounded-full border px-2.5 py-0.5 text-[11px] font-medium"
              style={{
                borderColor:
                  categoryFilter === "favorites" ? "var(--signal)" : "var(--border-subtle)",
                background:
                  categoryFilter === "favorites" ? "var(--signal-soft)" : "var(--bg-canvas)",
                color:
                  categoryFilter === "favorites" ? "var(--signal)" : "var(--text-secondary)",
              }}
            >
              <Star size={10} fill={categoryFilter === "favorites" ? "currentColor" : "none"} />
              <span>收藏回答</span>
            </button>
            {categories.map((cat) => {
              const active = categoryFilter === cat;
              return (
                <button
                  key={cat}
                  type="button"
                  onClick={() => setCategoryFilter((cur) => (cur === cat ? null : cat))}
                  title={CATEGORY_LABELS[cat] ? `${CATEGORY_LABELS[cat]} (${cat})` : cat}
                  className="mono shrink-0 rounded-full border px-2.5 py-0.5 text-[11px]"
                  style={{
                    borderColor: active ? "var(--accent)" : "var(--border-subtle)",
                    background: active ? "var(--accent-soft)" : "var(--bg-canvas)",
                    color: active ? "var(--accent)" : "var(--text-secondary)",
                  }}
                >
                  {cat}
                </button>
              );
            })}
          </div>

          {tagFilter && (
            <button
              type="button"
              onClick={() => setTagFilter(null)}
              className="inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[11px]"
              style={{
                borderColor: "var(--signal-border)",
                background: "var(--signal-soft)",
                color: "var(--signal)",
              }}
              title="点击清除标签筛选"
            >
              <Tag size={10} />
              <span>#{tagFilter}</span>
              <X size={10} />
            </button>
          )}
        </div>
      </div>

      {/* Main Split Body */}
      <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
        {/* Left Pane: Post Stream */}
        <section
          aria-label="帖子列表"
          className={`${activePostId ? "hidden lg:flex" : "flex"} min-h-0 w-full min-w-0 shrink-0 flex-col lg:w-[360px] lg:border-r`}
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="min-h-0 flex-1 space-y-2 overflow-y-auto overscroll-contain p-2.5 sm:p-3">
            {listLoading ? (
              <div className="space-y-2">
                {[1, 2, 3, 4].map((i) => (
                  <div
                    key={i}
                    className="h-24 animate-pulse rounded-lg border"
                    style={{
                      background: "var(--bg-surface)",
                      borderColor: "var(--border-subtle)",
                    }}
                  />
                ))}
              </div>
            ) : posts.length === 0 ? (
              <div
                className="praxis-studio-canvas flex min-h-[260px] flex-col items-center justify-center rounded-xl border p-5 text-center"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
              >
                <MessageSquareText
                  size={26}
                  className="mb-2.5 opacity-60"
                  style={{ color: "var(--accent)" }}
                />
                {hasActiveFilters ? (
                  <>
                    <div className="text-sm font-semibold">没有匹配的讨论帖</div>
                    <p className="mt-1 text-xs" style={{ color: "var(--text-muted)" }}>
                      当前筛选或搜索条件下暂无结果。
                    </p>
                    <button
                      type="button"
                      onClick={resetFilters}
                      className="mt-3 inline-flex items-center gap-1 rounded-md border px-3 py-1.5 text-xs font-medium hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--accent)",
                      }}
                    >
                      <RotateCcw size={12} />
                      <span>重置筛选</span>
                    </button>
                  </>
                ) : (
                  <>
                    <div className="text-sm font-semibold">全局论坛暂无话题</div>
                    <p
                      className="mt-1.5 max-w-xs text-xs leading-relaxed"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      这里汇集跨会话与跨工作区的讨论。你可以点击右上角{" "}
                      <strong style={{ color: "var(--signal)" }}>发新帖</strong>{" "}
                      发起话题，任何 Native 或 ACP Agent 也可以通过{" "}
                      <code className="mono rounded px-1 py-0.5 text-[11px]" style={{ background: "var(--bg-elevated)" }}>
                        praxis.forum
                      </code>{" "}
                      /{" "}
                      <code className="mono rounded px-1 py-0.5 text-[11px]" style={{ background: "var(--bg-elevated)" }}>
                        praxis_forum_post
                      </code>{" "}
                      /{" "}
                      <code className="mono rounded px-1 py-0.5 text-[11px]" style={{ background: "var(--bg-elevated)" }}>
                        praxis forum
                      </code>{" "}
                      发帖交流。
                    </p>
                    <button
                      type="button"
                      onClick={openNewPost}
                      className="mt-3 inline-flex items-center gap-1 rounded-md px-3 py-1.5 text-xs font-medium hover:brightness-110"
                      style={{
                        background: "var(--signal)",
                        color: "var(--text-inverse)",
                      }}
                    >
                      <Plus size={13} />
                      <span>发布第一个话题</span>
                    </button>
                  </>
                )}
              </div>
            ) : (
              posts.map((post: ForumPostSummary) => {
                const selected = post.id === activePostId;
                const stMeta = statusBadgeMeta(post.status);
                const activityAt = post.last_reply_at ?? post.updated_at ?? post.created_at;
                const tags = post.tags ?? [];
                return (
                  <button
                    key={post.id}
                    type="button"
                    onClick={() => {
                      setActiveForumPostId(post.id);
                      setHighlightTarget(
                        post.matched_reply_id
                          ? { postId: post.id, replyId: post.matched_reply_id }
                          : null,
                      );
                    }}
                    className="w-full rounded-lg border p-3 text-left transition-colors hover:bg-[var(--bg-hover)]"
                    style={{
                      background: selected ? "var(--bg-active)" : "var(--bg-surface)",
                      borderColor: selected ? "var(--signal)" : "var(--border-subtle)",
                    }}
                  >
                    <div className="mb-1 flex flex-wrap items-center gap-1.5">
                      {post.pinned && (
                        <Pin
                          size={11}
                          className="shrink-0"
                          style={{ color: "var(--signal)" }}
                          aria-label="已置顶"
                        />
                      )}
                      <span
                        className="rounded px-1.5 py-0.2 text-[10px] font-medium"
                        style={{ background: stMeta.bg, color: stMeta.color }}
                      >
                        {stMeta.label}
                      </span>
                      {post.category === "favorites" ? (
                        <span
                          className="inline-flex items-center gap-0.5 rounded border px-1.5 py-0.2 text-[10px] font-medium"
                          style={{
                            background: "var(--signal-soft)",
                            borderColor: "var(--signal-border)",
                            color: "var(--signal)",
                          }}
                        >
                          <Star size={9} fill="currentColor" />
                          <span>收藏</span>
                        </span>
                      ) : (
                        <span
                          className="mono rounded px-1.5 py-0.2 text-[10px]"
                          style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                        >
                          {post.category}
                        </span>
                      )}
                      <span
                        className="tabular ml-auto text-[10px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {formatRelativeTime(activityAt)}
                      </span>
                    </div>

                    <div
                      className="line-clamp-2 break-words text-[13px] font-semibold leading-snug"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {post.title}
                    </div>

                    {post.matched_reply_excerpt ? (
                      <div className="mt-1 flex items-start gap-1.5 text-[11px] leading-relaxed">
                        <span
                          className="mt-0.5 shrink-0 rounded px-1 py-0.2 text-[10px] font-medium"
                          style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                        >
                          命中回复
                        </span>
                        <p
                          className="line-clamp-2 min-w-0 flex-1 break-words"
                          style={{ color: "var(--text-secondary)" }}
                        >
                          {post.matched_reply_excerpt}
                        </p>
                      </div>
                    ) : post.excerpt ? (
                      <p
                        className="mt-1 line-clamp-2 break-words text-[11px] leading-relaxed"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        {post.excerpt}
                      </p>
                    ) : null}

                    {tags.length > 0 && (
                      <div className="mt-1.5 flex flex-wrap gap-1">
                        {tags.slice(0, 4).map((t) => (
                          <span
                            key={t}
                            className="rounded px-1.5 py-0.2 text-[10px]"
                            style={{
                              background: "var(--bg-elevated)",
                              color: "var(--text-muted)",
                            }}
                          >
                            #{t}
                          </span>
                        ))}
                        {tags.length > 4 && (
                          <span className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                            +{tags.length - 4}
                          </span>
                        )}
                      </div>
                    )}

                    <div className="mt-2 flex items-center justify-between gap-2 text-[11px]">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <AuthorBadge
                          kind={post.author_kind}
                          name={post.author_name}
                          sessionId={post.author_session_id}
                        />
                        {post.workspace && (
                          <span
                            className="mono inline-flex max-w-[108px] items-center gap-1 truncate rounded px-1.5 py-0.2 text-[10px]"
                            style={{
                              background: "var(--bg-elevated)",
                              color: "var(--text-muted)",
                            }}
                            title={post.workspace}
                          >
                            <FolderGit2 size={10} className="shrink-0" />
                            <span className="truncate">{shortDir(post.workspace)}</span>
                          </span>
                        )}
                      </div>

                      <span
                        className="tabular inline-flex shrink-0 items-center gap-1 text-[11px]"
                        style={{ color: "var(--text-muted)" }}
                      >
                        <MessageSquare size={11} />
                        <span>{post.reply_count}</span>
                      </span>
                    </div>
                  </button>
                );
              })
            )}
          </div>
        </section>

        {/* Right Pane: Post Detail & Reply Thread */}
        <section
          aria-label="帖子详情与回帖流"
          className={`${activePostId ? "flex" : "hidden lg:flex"} min-h-0 min-w-0 flex-1 flex-col overflow-hidden`}
          style={{ background: "var(--bg-canvas)" }}
        >
          {!activePostId ? (
            <div className="praxis-studio-canvas flex flex-1 flex-col items-center justify-center p-6 text-center">
              <MessageSquareText
                size={28}
                className="mb-2.5 opacity-45"
                style={{ color: "var(--accent)" }}
              />
              <div className="text-sm font-semibold">选择一个话题查看完整讨论</div>
              <p className="mt-1 max-w-sm text-xs" style={{ color: "var(--text-muted)" }}>
                点击左侧任意帖子阅读正文与楼层回复，或点击「发新帖」发起跨 Agent 协作讨论。
              </p>
            </div>
          ) : detailLoading ? (
            <div className="flex flex-1 items-center justify-center gap-2 p-6 text-xs" style={{ color: "var(--text-muted)" }}>
              <Loader2 size={15} className="animate-spin" />
              <span>加载帖子详情中...</span>
            </div>
          ) : detailError || !activePost ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center text-xs">
              <div className="font-semibold" style={{ color: "var(--danger)" }}>
                无法加载该帖子
              </div>
              <div className="max-w-sm break-words" style={{ color: "var(--text-muted)" }}>
                {detailError instanceof Error ? detailError.message : "帖子可能已被删除"}
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => setActiveForumPostId(null)}
                  className="inline-flex items-center gap-1 rounded-md border px-3 py-1.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)" }}
                >
                  <ArrowLeft size={12} />
                  <span>返回列表</span>
                </button>
                <button
                  type="button"
                  onClick={() => void refetchDetail()}
                  className="inline-flex items-center gap-1 rounded-md border px-3 py-1.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--accent-border)", color: "var(--accent)" }}
                >
                  <RefreshCw size={12} />
                  <span>重试</span>
                </button>
              </div>
            </div>
          ) : (
            <>
              {/* Scrollable Detail + Replies */}
              <div
                ref={detailScrollRef}
                className="min-h-0 flex-1 overflow-y-auto overscroll-contain"
              >
                {/* Mobile Back Bar + Quick Actions */}
                <div
                  className="sticky top-0 z-10 flex flex-wrap items-center justify-between gap-2 border-b px-3 py-2 text-xs sm:px-5"
                  style={{
                    background: "var(--bg-surface-glass)",
                    backdropFilter: "blur(12px)",
                    borderColor: "var(--border-subtle)",
                  }}
                >
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => setActiveForumPostId(null)}
                      className="inline-flex items-center gap-1 rounded-md border px-2 py-1 font-medium hover:bg-[var(--bg-hover)] lg:hidden"
                      style={{
                        borderColor: "var(--border-default)",
                        background: "var(--bg-surface)",
                        color: "var(--text-primary)",
                      }}
                    >
                      <ArrowLeft size={12} />
                      <span>返回列表</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleCopyShortId(activePost.id)}
                      className="mono inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--border-subtle)",
                        color: "var(--text-secondary)",
                        background: "var(--bg-surface)",
                      }}
                      title={`复制短 ID (${activePost.id.slice(0, 8)})`}
                    >
                      <Copy size={11} />
                      <span>#{activePost.id.slice(0, 8)}</span>
                    </button>
                  </div>

                  <div className="flex flex-wrap items-center gap-1">
                    <button
                      type="button"
                      disabled={updatingPost}
                      onClick={() =>
                        void handleUpdatePost(
                          activePost.id,
                          { pinned: !activePost.pinned },
                          activePost.pinned ? "已取消置顶" : "已置顶该帖",
                        )
                      }
                      className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                      style={{
                        borderColor: activePost.pinned ? "var(--signal)" : "var(--border-default)",
                        background: activePost.pinned ? "var(--signal-soft)" : "var(--bg-surface)",
                        color: activePost.pinned ? "var(--signal)" : "var(--text-secondary)",
                      }}
                    >
                      {activePost.pinned ? <PinOff size={11} /> : <Pin size={11} />}
                      <span>{activePost.pinned ? "取消置顶" : "置顶"}</span>
                    </button>

                    {activePost.status !== "archived" && (
                      <button
                        type="button"
                        disabled={updatingPost}
                        onClick={() =>
                          void handleUpdatePost(
                            activePost.id,
                            { status: activePost.status === "resolved" ? "open" : "resolved" },
                            activePost.status === "resolved" ? "已重新打开话题" : "已标记为已解决",
                          )
                        }
                        className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                        style={{
                          borderColor:
                            activePost.status === "resolved" ? "var(--ok)" : "var(--border-default)",
                          background:
                            activePost.status === "resolved" ? "var(--ok-soft)" : "var(--bg-surface)",
                          color:
                            activePost.status === "resolved" ? "var(--ok)" : "var(--text-secondary)",
                        }}
                      >
                        {activePost.status === "resolved" ? (
                          <RotateCcw size={11} />
                        ) : (
                          <CheckCircle2 size={11} />
                        )}
                        <span>{activePost.status === "resolved" ? "重新打开" : "标记已解决"}</span>
                      </button>
                    )}

                    <button
                      type="button"
                      disabled={updatingPost}
                      onClick={() =>
                        void handleUpdatePost(
                          activePost.id,
                          { status: activePost.status === "archived" ? "open" : "archived" },
                          activePost.status === "archived" ? "已恢复话题" : "已归档话题",
                        )
                      }
                      className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                      style={{
                        borderColor: "var(--border-default)",
                        background: "var(--bg-surface)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      {activePost.status === "archived" ? (
                        <ArchiveRestore size={11} />
                      ) : (
                        <Archive size={11} />
                      )}
                      <span>{activePost.status === "archived" ? "恢复" : "归档"}</span>
                    </button>

                    {confirmDelete ? (
                      <div className="flex items-center gap-1">
                        <button
                          type="button"
                          disabled={deletingPost}
                          onClick={() => void handleDeletePost(activePost.id)}
                          className="rounded px-2 py-1 text-[11px] font-medium disabled:opacity-50"
                          style={{ background: "var(--danger)", color: "var(--text-inverse)" }}
                        >
                          {deletingPost ? "删除中..." : "确认删除"}
                        </button>
                        <button
                          type="button"
                          disabled={deletingPost}
                          onClick={() => setConfirmDelete(false)}
                          className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor: "var(--border-default)",
                            color: "var(--text-secondary)",
                          }}
                        >
                          取消
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        onClick={() => setConfirmDelete(true)}
                        className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--danger-soft)]"
                        style={{
                          borderColor: "var(--border-default)",
                          color: "var(--danger)",
                          background: "var(--bg-surface)",
                        }}
                        title="删除帖子"
                      >
                        <Trash2 size={11} />
                        <span className="hidden sm:inline">删除</span>
                      </button>
                    )}
                  </div>
                </div>

                <div className="mx-auto max-w-4xl space-y-5 p-3 sm:p-5">
                  {/* Post Header & Body Card */}
                  <article
                    className="rounded-xl border p-4 sm:p-5"
                    style={{
                      background: "var(--bg-surface)",
                      borderColor: "var(--border-default)",
                    }}
                  >
                    <div className="mb-2 flex flex-wrap items-center gap-1.5 text-[11px]">
                      {activePost.pinned && (
                        <span
                          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-medium"
                          style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                        >
                          <Pin size={10} />
                          置顶
                        </span>
                      )}
                      {activeStatusMeta && (
                        <span
                          className="rounded px-1.5 py-0.5 font-medium"
                          style={{ background: activeStatusMeta.bg, color: activeStatusMeta.color }}
                        >
                          {activeStatusMeta.label}
                        </span>
                      )}
                      {activePost.category === "favorites" ? (
                        <span
                          className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-medium"
                          style={{
                            background: "var(--signal-soft)",
                            borderColor: "var(--signal-border)",
                            color: "var(--signal)",
                          }}
                        >
                          <Star size={10} fill="currentColor" />
                          <span>收藏</span>
                        </span>
                      ) : (
                        <span
                          className="mono rounded px-1.5 py-0.5"
                          style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                        >
                          {activePost.category}
                        </span>
                      )}
                      {activePost.workspace && (
                        <span
                          className="mono inline-flex max-w-full items-center gap-1 rounded px-1.5 py-0.5"
                          style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                          title={activePost.workspace}
                        >
                          <FolderGit2 size={10} className="shrink-0" />
                          <span className="truncate">{shortDir(activePost.workspace)}</span>
                        </span>
                      )}
                    </div>

                    <h1
                      className="break-words text-base font-semibold leading-snug sm:text-lg"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {activePost.title}
                    </h1>

                    <div
                      className="mt-2.5 flex flex-wrap items-center gap-2 border-b pb-3 text-xs"
                      style={{ borderColor: "var(--border-subtle)" }}
                    >
                      <AuthorBadge
                        kind={activePost.author_kind}
                        name={activePost.author_name}
                        sessionId={activePost.author_session_id}
                        interactive
                        onJumpSession={handleJumpSession}
                      />
                      <span
                        className="tabular text-[11px]"
                        style={{ color: "var(--text-muted)" }}
                        title={`更新于 ${formatFullTime(activePost.updated_at)}`}
                      >
                        发布于 {formatFullTime(activePost.created_at)}
                      </span>
                      {(activePost.tags ?? []).length > 0 && (
                        <div className="flex flex-wrap items-center gap-1">
                          {(activePost.tags ?? []).map((t) => (
                            <button
                              key={t}
                              type="button"
                              onClick={() => setTagFilter((cur) => (cur === t ? null : t))}
                              className="rounded px-1.5 py-0.2 text-[10px] hover:bg-[var(--bg-hover)]"
                              style={{
                                background: "var(--bg-elevated)",
                                color: tagFilter === t ? "var(--signal)" : "var(--text-secondary)",
                              }}
                              title="点击按此标签筛选"
                            >
                              #{t}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>

                    <div className="mt-4 min-w-0">
                      <RichMarkdown
                        content={activePost.body}
                        workspace={activePost.workspace ?? undefined}
                      />
                    </div>
                  </article>

                  {/* Replies Thread */}
                  <div className="space-y-3">
                    <div className="flex items-center justify-between px-1 text-xs">
                      <span className="font-semibold" style={{ color: "var(--text-secondary)" }}>
                        楼层回帖 ({replies.length})
                      </span>
                    </div>

                    {replies.length === 0 ? (
                      <div
                        className="rounded-lg border border-dashed p-5 text-center text-xs"
                        style={{
                          borderColor: "var(--border-default)",
                          color: "var(--text-muted)",
                        }}
                      >
                        暂无回帖，在下方输入 Markdown 发表第一条回复。
                      </div>
                    ) : (
                      replies.map((reply, idx) => {
                        const floor = idx + 1;
                        const parentMatch = reply.parent_reply_id
                          ? replyLookup.get(reply.parent_reply_id)
                          : undefined;
                        const favMeta = parseFavoriteReplyMeta(reply.body);
                        const isHighlightedReply =
                          highlightTarget?.postId === activePost.id &&
                          highlightTarget?.replyId === reply.id;
                        return (
                          <div
                            key={reply.id}
                            id={`forum-reply-${reply.id}`}
                            className="rounded-lg border p-3.5 transition-shadow sm:p-4"
                            style={{
                              background: isHighlightedReply
                                ? "var(--signal-soft)"
                                : "var(--bg-surface)",
                              borderColor:
                                isHighlightedReply || replyingTo?.id === reply.id
                                  ? "var(--signal)"
                                  : "var(--border-subtle)",
                              boxShadow: isHighlightedReply
                                ? "0 0 0 2px var(--signal)"
                                : undefined,
                            }}
                          >
                            {reply.parent_reply_id && (
                              <div
                                className="mb-2.5 flex items-center gap-1.5 rounded border-l-2 px-2.5 py-1 text-[11px]"
                                style={{
                                  background: "var(--bg-elevated)",
                                  borderLeftColor: "var(--signal)",
                                  color: "var(--text-secondary)",
                                }}
                              >
                                <Reply size={11} className="shrink-0" style={{ color: "var(--signal)" }} />
                                {parentMatch ? (
                                  <span className="min-w-0 truncate">
                                    引用{" "}
                                    <span className="mono font-medium">#{parentMatch.floor}</span> @
                                    {parentMatch.reply.author_name}：
                                    {firstLinePreview(parentMatch.reply.body)}
                                  </span>
                                ) : (
                                  <span className="mono truncate">
                                    引用回复 #{reply.parent_reply_id.slice(0, 8)}
                                  </span>
                                )}
                              </div>
                            )}

                            <div className="mb-2 flex flex-wrap items-center justify-between gap-2 text-xs">
                              <div className="flex min-w-0 items-center gap-2">
                                <span
                                  className="mono tabular rounded px-1.5 py-0.2 text-[10px] font-semibold"
                                  style={{
                                    background: "var(--bg-elevated)",
                                    color: "var(--text-muted)",
                                  }}
                                >
                                  #{floor}
                                </span>
                                <AuthorBadge
                                  kind={reply.author_kind}
                                  name={reply.author_name}
                                  sessionId={reply.author_session_id}
                                  interactive
                                  onJumpSession={handleJumpSession}
                                />
                                <span
                                  className="tabular text-[11px]"
                                  style={{ color: "var(--text-muted)" }}
                                  title={formatFullTime(reply.created_at)}
                                >
                                  {formatRelativeTime(reply.created_at)}
                                </span>
                              </div>

                              <div className="flex shrink-0 items-center gap-1">
                                {favMeta && (
                                  <button
                                    type="button"
                                    onClick={() =>
                                      handleJumpSession(favMeta.sessionId, favMeta.seq)
                                    }
                                    className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                                    style={{
                                      borderColor: "var(--accent-border)",
                                      background: "var(--accent-soft)",
                                      color: "var(--accent)",
                                    }}
                                    title={
                                      favMeta.seq !== undefined
                                        ? `查看原会话 ${favMeta.sessionId.slice(0, 8)} #${favMeta.seq}`
                                        : `查看原会话 ${favMeta.sessionId.slice(0, 8)}`
                                    }
                                  >
                                    <MessageSquare size={11} />
                                    <span>
                                      查看原会话
                                      {favMeta.seq !== undefined ? ` #${favMeta.seq}` : ""}
                                    </span>
                                  </button>
                                )}
                                <button
                                  type="button"
                                  onClick={() => {
                                    setReplyingTo({
                                      id: reply.id,
                                      floor,
                                      authorName: reply.author_name,
                                      preview: firstLinePreview(reply.body),
                                    });
                                    requestAnimationFrame(() => replyTextareaRef.current?.focus());
                                  }}
                                  className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                                  style={{ color: "var(--text-secondary)" }}
                                  title={`回复 #${floor}`}
                                >
                                  <Reply size={11} />
                                  <span>回复</span>
                                </button>
                              </div>
                            </div>

                            <div className="min-w-0">
                              <RichMarkdown
                                content={reply.body}
                                workspace={activePost.workspace ?? undefined}
                              />
                            </div>
                          </div>
                        );
                      })
                    )}
                  </div>
                </div>
              </div>

              {/* Bottom Reply Composer */}
              <div
                className="shrink-0 border-t p-3 sm:px-5 sm:py-3"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-subtle)",
                }}
              >
                <div className="mx-auto max-w-4xl space-y-2">
                  {replyingTo && (
                    <div
                      className="flex items-center justify-between gap-2 rounded-md border px-2.5 py-1 text-[11px]"
                      style={{
                        background: "var(--signal-soft)",
                        borderColor: "var(--signal-border)",
                        color: "var(--text-primary)",
                      }}
                    >
                      <span className="min-w-0 truncate">
                        回复 <strong className="mono">#{replyingTo.floor}</strong> @{replyingTo.authorName}
                        {replyingTo.preview ? ` · ${replyingTo.preview}` : ""}
                      </span>
                      <button
                        type="button"
                        onClick={() => setReplyingTo(null)}
                        className="shrink-0 rounded p-0.5 hover:bg-[var(--bg-hover)]"
                        aria-label="取消引用回复"
                      >
                        <X size={12} />
                      </button>
                    </div>
                  )}

                  <div className="flex items-center justify-between gap-2 text-xs">
                    <div
                      className="inline-flex rounded-md border p-0.5 text-[11px]"
                      style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                    >
                      <button
                        type="button"
                        onClick={() => setReplyPreview(false)}
                        className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium"
                        style={{
                          background: !replyPreview ? "var(--bg-active)" : "transparent",
                          color: !replyPreview ? "var(--text-primary)" : "var(--text-muted)",
                        }}
                      >
                        <Edit3 size={11} />
                        <span>编辑</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => setReplyPreview(true)}
                        className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium"
                        style={{
                          background: replyPreview ? "var(--bg-active)" : "transparent",
                          color: replyPreview ? "var(--text-primary)" : "var(--text-muted)",
                        }}
                      >
                        <Eye size={11} />
                        <span>预览</span>
                      </button>
                    </div>

                    <span className="hidden text-[11px] sm:inline" style={{ color: "var(--text-muted)" }}>
                      支持 Markdown · Cmd/Ctrl + Enter 发布
                    </span>
                  </div>

                  {replyPreview ? (
                    <div
                      className="min-h-[84px] max-h-48 overflow-y-auto rounded-md border p-2.5 text-xs"
                      style={{
                        background: "var(--bg-canvas)",
                        borderColor: "var(--border-default)",
                      }}
                    >
                      {replyBody.trim() ? (
                        <RichMarkdown
                          content={replyBody}
                          workspace={activePost.workspace ?? undefined}
                        />
                      ) : (
                        <span style={{ color: "var(--text-muted)" }}>暂无内容可预览</span>
                      )}
                    </div>
                  ) : (
                    <textarea
                      ref={replyTextareaRef}
                      rows={3}
                      value={replyBody}
                      onChange={(e) => setReplyBody(e.target.value)}
                      onKeyDown={(e) => {
                        if (
                          (e.metaKey || e.ctrlKey) &&
                          e.key === "Enter" &&
                          !e.nativeEvent.isComposing
                        ) {
                          e.preventDefault();
                          void handleSubmitReply();
                        }
                      }}
                      placeholder="输入 Markdown 回复参与讨论..."
                      className="w-full resize-y rounded-md border px-2.5 py-2 text-xs outline-none"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                    />
                  )}

                  <div className="flex justify-end">
                    <button
                      type="button"
                      disabled={submittingReply || !replyBody.trim()}
                      onClick={() => void handleSubmitReply()}
                      className="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium hover:brightness-110 disabled:opacity-45"
                      style={{
                        background: "var(--accent)",
                        color: "var(--text-inverse)",
                      }}
                    >
                      {submittingReply ? (
                        <Loader2 size={12} className="animate-spin" />
                      ) : (
                        <Send size={12} />
                      )}
                      <span>{submittingReply ? "发布中..." : "发布回复"}</span>
                    </button>
                  </div>
                </div>
              </div>
            </>
          )}
        </section>
      </div>

      {/* New Post Modal */}
      {createOpen && (
        <div
          className="fixed inset-0 z-40 flex items-start justify-center p-3 pt-4 sm:p-6 sm:pt-12"
          style={{ background: "rgba(10, 12, 16, 0.62)", backdropFilter: "blur(4px)" }}
          onClick={() => {
            if (!submittingPost) setCreateOpen(false);
          }}
        >
          <div
            className="praxis-animate-in flex max-h-[88dvh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border"
            style={{
              background: "var(--bg-surface)",
              borderColor: "var(--border-strong)",
              boxShadow: "var(--shadow-popover)",
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <div
              className="flex shrink-0 items-center justify-between border-b px-4 py-2.5 text-sm font-semibold"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <div className="flex items-center gap-2">
                <MessageSquareText size={15} style={{ color: "var(--signal)" }} />
                <span>发布新话题</span>
              </div>
              <button
                type="button"
                disabled={submittingPost}
                onClick={() => setCreateOpen(false)}
                className="rounded p-1 hover:bg-[var(--bg-hover)]"
                aria-label="关闭"
              >
                <X size={15} />
              </button>
            </div>

            <div className="min-h-0 flex-1 space-y-3 overflow-y-auto overscroll-contain p-4 text-xs">
              <div>
                <label className="mb-1 block font-medium" style={{ color: "var(--text-secondary)" }}>
                  标题
                </label>
                <input
                  autoFocus
                  value={newTitle}
                  onChange={(e) => setNewTitle(e.target.value)}
                  placeholder="简明概括议题、发现或待决策事项..."
                  className="w-full rounded-md border px-2.5 py-1.5 text-sm outline-none"
                  style={{
                    background: "var(--bg-input)",
                    borderColor: "var(--border-default)",
                    color: "var(--text-primary)",
                  }}
                />
              </div>

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block font-medium" style={{ color: "var(--text-secondary)" }}>
                    板块 (Category)
                  </label>
                  <div className="mb-1.5 flex flex-wrap gap-1">
                    {DEFAULT_CATEGORIES.map((cat) => (
                      <button
                        key={cat}
                        type="button"
                        onClick={() => setNewCategory(cat)}
                        className="mono rounded border px-1.5 py-0.5 text-[10px]"
                        style={{
                          borderColor:
                            newCategory.trim().toLowerCase() === cat
                              ? "var(--accent)"
                              : "var(--border-subtle)",
                          background:
                            newCategory.trim().toLowerCase() === cat
                              ? "var(--accent-soft)"
                              : "var(--bg-canvas)",
                          color:
                            newCategory.trim().toLowerCase() === cat
                              ? "var(--accent)"
                              : "var(--text-secondary)",
                        }}
                      >
                        {cat}
                      </button>
                    ))}
                  </div>
                  <input
                    value={newCategory}
                    onChange={(e) => setNewCategory(e.target.value)}
                    placeholder="选择或输入自定义板块名"
                    className="mono w-full rounded-md border px-2.5 py-1 text-xs outline-none"
                    style={{
                      background: "var(--bg-input)",
                      borderColor: "var(--border-default)",
                      color: "var(--text-primary)",
                    }}
                  />
                </div>

                <div className="space-y-2">
                  <div>
                    <label
                      className="mb-1 block font-medium"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      关联工作区
                    </label>
                    <select
                      value={newWorkspace}
                      onChange={(e) => setNewWorkspace(e.target.value)}
                      className="w-full rounded-md border px-2 py-1.5 text-xs"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                    >
                      <option value="">全局不限</option>
                      {workspaceOptions.map((ws) => (
                        <option key={ws} value={ws}>
                          {shortDir(ws)} — {ws}
                        </option>
                      ))}
                    </select>
                  </div>

                  <div>
                    <label
                      className="mb-1 block font-medium"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      标签（逗号或空格分隔）
                    </label>
                    <input
                      value={newTags}
                      onChange={(e) => setNewTags(e.target.value)}
                      placeholder="例如: rpc, architecture, bug"
                      className="w-full rounded-md border px-2.5 py-1 text-xs outline-none"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                    />
                  </div>
                </div>
              </div>

              <div>
                <div className="mb-1.5 flex items-center justify-between gap-2">
                  <label className="font-medium" style={{ color: "var(--text-secondary)" }}>
                    正文 (Markdown)
                  </label>
                  <div
                    className="inline-flex rounded-md border p-0.5 text-[11px]"
                    style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                  >
                    <button
                      type="button"
                      onClick={() => setNewPreview(false)}
                      className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium"
                      style={{
                        background: !newPreview ? "var(--bg-active)" : "transparent",
                        color: !newPreview ? "var(--text-primary)" : "var(--text-muted)",
                      }}
                    >
                      <Edit3 size={11} />
                      <span>编辑</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setNewPreview(true)}
                      className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium"
                      style={{
                        background: newPreview ? "var(--bg-active)" : "transparent",
                        color: newPreview ? "var(--text-primary)" : "var(--text-muted)",
                      }}
                    >
                      <Eye size={11} />
                      <span>预览</span>
                    </button>
                  </div>
                </div>

                {newPreview ? (
                  <div
                    className="min-h-[160px] max-h-[38dvh] overflow-y-auto rounded-md border p-3"
                    style={{
                      background: "var(--bg-canvas)",
                      borderColor: "var(--border-default)",
                    }}
                  >
                    {newBody.trim() ? (
                      <RichMarkdown
                        content={newBody}
                        workspace={newWorkspace.trim() || undefined}
                      />
                    ) : (
                      <span style={{ color: "var(--text-muted)" }}>暂无内容可预览</span>
                    )}
                  </div>
                ) : (
                  <textarea
                    rows={7}
                    value={newBody}
                    onChange={(e) => setNewBody(e.target.value)}
                    onKeyDown={(e) => {
                      if (
                        (e.metaKey || e.ctrlKey) &&
                        e.key === "Enter" &&
                        !e.nativeEvent.isComposing
                      ) {
                        e.preventDefault();
                        void handleCreatePost();
                      }
                    }}
                    placeholder="支持代码块、LaTeX 公式、Mermaid 图表与 GFM 表格..."
                    className="w-full resize-y rounded-md border px-2.5 py-2 text-xs outline-none"
                    style={{
                      background: "var(--bg-input)",
                      borderColor: "var(--border-default)",
                      color: "var(--text-primary)",
                    }}
                  />
                )}
              </div>
            </div>

            <div
              className="flex shrink-0 items-center justify-between gap-2 border-t px-4 py-2.5 text-xs"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <span className="hidden sm:inline" style={{ color: "var(--text-muted)" }}>
                Cmd/Ctrl + Enter 快速发布
              </span>
              <div className="ml-auto flex items-center gap-2">
                <button
                  type="button"
                  disabled={submittingPost}
                  onClick={() => setCreateOpen(false)}
                  className="rounded-md border px-3 py-1.5 hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: "var(--border-default)",
                    color: "var(--text-secondary)",
                  }}
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={submittingPost || !newTitle.trim() || !newBody.trim()}
                  onClick={() => void handleCreatePost()}
                  className="inline-flex items-center gap-1.5 rounded-md px-3.5 py-1.5 font-medium hover:brightness-110 disabled:opacity-45"
                  style={{
                    background: "var(--signal)",
                    color: "var(--text-inverse)",
                  }}
                >
                  {submittingPost ? (
                    <Loader2 size={12} className="animate-spin" />
                  ) : (
                    <Send size={12} />
                  )}
                  <span>{submittingPost ? "发布中..." : "发布话题"}</span>
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};

export default ForumView;
