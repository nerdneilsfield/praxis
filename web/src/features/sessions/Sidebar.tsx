import React, { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Bot,
  ChevronDown,
  ChevronRight,
  FolderGit2,
  GitBranch,
  GitFork,
  LayoutGrid,
  PanelLeftClose,
  Pencil,
  Plus,
  Search,
  Trash2,
} from "lucide-react";
import { rpc } from "../../rpc/client";
import type { SessionSummary } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { HankoMark } from "../../components/HankoMark";

function shortDir(path: string): string {
  const parts = path.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] || path;
}

function sessionLabel(s: SessionSummary): string {
  return s.name || s.title || "（空会话）";
}

function formatCost(cost: number | null | undefined): string {
  if (cost === null || cost === undefined || cost <= 0) return "";
  return cost < 0.01 ? `$${cost.toFixed(4)}` : `$${cost.toFixed(2)}`;
}

export const Sidebar: React.FC = () => {
  const queryClient = useQueryClient();
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const remoteHost = useAppStore((s) => s.remoteHost);
  const decisions = useAppStore((s) => s.decisions);
  const liveSessions = useAppStore((s) => s.sessions);
  const selectSession = useAppStore((s) => s.selectSession);
  const setSelectedWorkspace = useAppStore((s) => s.setSelectedWorkspace);
  const setActiveModal = useAppStore((s) => s.setActiveModal);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const setSidebarOpen = useAppStore((s) => s.setSidebarOpen);
  const pushToast = useAppStore((s) => s.pushToast);

  const [filter, setFilter] = useState("");
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({});
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameText, setRenameText] = useState("");
  const [creating, setCreating] = useState(false);
  const [newMenuOpen, setNewMenuOpen] = useState(false);
  const [worktreeOpen, setWorktreeOpen] = useState(false);
  const [worktreeBranch, setWorktreeBranch] = useState("");
  const newMenuRef = useRef<HTMLDivElement | null>(null);
  const worktreeInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!worktreeOpen) return;
    if (typeof window !== "undefined" && window.matchMedia("(pointer: coarse)").matches) return;
    requestAnimationFrame(() => worktreeInputRef.current?.focus());
  }, [worktreeOpen]);

  useEffect(() => {
    if (!newMenuOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (newMenuRef.current && !newMenuRef.current.contains(e.target as Node)) {
        setNewMenuOpen(false);
        setWorktreeOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setNewMenuOpen(false);
        setWorktreeOpen(false);
      }
    };
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [newMenuOpen]);

  const { data: workspacesData } = useQuery({
    queryKey: ["workspaces"],
    queryFn: () => rpc.call("workspace/list", {}),
  });

  const { data: sessionsData, isLoading } = useQuery({
    queryKey: ["sessions"],
    queryFn: () => rpc.call("sessions/list", { all: true }),
  });

  const { data: profilesData } = useQuery({
    queryKey: ["profiles"],
    queryFn: () => rpc.call("agents/profiles", {}),
  });

  const allSessions = sessionsData?.sessions ?? [];
  const workspaces = useMemo(() => {
    const set = new Set<string>(workspacesData?.workspaces ?? []);
    if (defaultWorkspace) set.add(defaultWorkspace);
    for (const s of allSessions) {
      if (s.project) set.add(s.project);
    }
    return Array.from(set);
  }, [workspacesData, defaultWorkspace, allSessions]);

  const waitingBySession = useMemo(() => {
    const map = new Map<string, number>();
    for (const d of Object.values(decisions)) {
      map.set(d.session_id, (map.get(d.session_id) ?? 0) + 1);
    }
    return map;
  }, [decisions]);

  const grouped = useMemo(() => {
    const q = filter.trim().toLowerCase();
    const filtered = allSessions.filter((s) => {
      if (selectedWorkspace && s.project !== selectedWorkspace && s.workspace !== selectedWorkspace) {
        return false;
      }
      if (!q) return true;
      return (
        sessionLabel(s).toLowerCase().includes(q) ||
        s.session_id.toLowerCase().includes(q) ||
        s.workspace.toLowerCase().includes(q) ||
        (s.backend_profile ?? "").toLowerCase().includes(q)
      );
    });

    const byProject = new Map<
      string,
      { roots: SessionSummary[]; childrenByParent: Map<string, SessionSummary[]> }
    >();
    const ids = new Set(filtered.map((s) => s.session_id));

    for (const s of filtered) {
      const proj = s.project || s.workspace;
      let bucket = byProject.get(proj);
      if (!bucket) {
        bucket = { roots: [], childrenByParent: new Map() };
        byProject.set(proj, bucket);
      }
      if (s.parent && ids.has(s.parent)) {
        const list = bucket.childrenByParent.get(s.parent) ?? [];
        list.push(s);
        bucket.childrenByParent.set(s.parent, list);
      } else {
        bucket.roots.push(s);
      }
    }

    return Array.from(byProject.entries());
  }, [allSessions, selectedWorkspace, filter]);

  const createNewSession = async (opts?: { worktree?: boolean; branch?: string }) => {
    const ws = selectedWorkspace || defaultWorkspace || workspaces[0];
    if (!ws) {
      pushToast(
        "warn",
        remoteHost
          ? "没有可用工作区，可在启动时传入 --workspace <远程路径>，或在远端执行 praxis trust allow"
          : "没有可用工作区，请先用 praxis trust allow 信任目录",
      );
      return;
    }
    setCreating(true);
    try {
      const isWorktree = Boolean(opts?.worktree);
      const trimmedBranch = opts?.branch?.trim() || undefined;
      const created = await (
        rpc as unknown as {
          call: (
            method: "session/create",
            params: { workspace: string; worktree?: boolean; branch?: string },
          ) => Promise<{
            session_id: string;
            model: string;
            effort: string;
            name: string;
            backend: string;
            backend_profile?: string | null;
            workspace?: string;
            branch?: string;
          }>;
        }
      ).call(
        "session/create",
        isWorktree
          ? { workspace: ws, worktree: true, branch: trimmedBranch }
          : { workspace: ws },
      );
      selectSession(created.session_id);
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      if (isWorktree) {
        void queryClient.invalidateQueries({ queryKey: ["workspaces"] });
        pushToast(
          "ok",
          created.branch
            ? `已创建 Git Worktree 会话 (${created.branch})`
            : "已创建 Git Worktree 会话",
        );
      }
      setNewMenuOpen(false);
      setWorktreeOpen(false);
      setWorktreeBranch("");
      if (window.innerWidth < 768) setSidebarOpen(false);
    } catch (err) {
      pushToast("error", `创建会话失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setCreating(false);
    }
  };

  const commitRename = async (sessionId: string) => {
    const trimmed = renameText.trim();
    setRenamingId(null);
    if (!trimmed) return;
    try {
      await rpc.call("session/name", { session_id: sessionId, name: trimmed });
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
    } catch (err) {
      pushToast("error", `重命名失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const discardSession = async (sessionId: string) => {
    try {
      const res = await rpc.call("session/discard", { session_id: sessionId });
      if (res.discarded) {
        useAppStore.getState().closeTab(sessionId);
        void queryClient.invalidateQueries({ queryKey: ["sessions"] });
        pushToast("ok", "已清理空会话");
      } else {
        pushToast("info", "该会话已有记录或正在运行，无法丢弃");
      }
    } catch (err) {
      pushToast("error", `清理失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const forkSession = async (sessionId: string) => {
    try {
      const res = await rpc.call("session/fork", { session_id: sessionId });
      selectSession(res.session_id);
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast("ok", "已分叉出新会话");
    } catch (err) {
      pushToast("error", `分叉失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const renderSessionRow = (
    s: SessionSummary,
    depth: number,
    childrenByParent: Map<string, SessionSummary[]>,
  ) => {
    const kids = childrenByParent.get(s.session_id) ?? [];
    const hasWaitingDescendant = kids.some(
      (k) => k.waiting || (waitingBySession.get(k.session_id) ?? 0) > 0,
    );
    const expanded = Boolean(expandedParents[s.session_id]) || hasWaitingDescendant;
    const isActive = s.session_id === activeSessionId;
    const isAcp = s.backend === "acp";
    const isWaiting = s.waiting || (waitingBySession.get(s.session_id) ?? 0) > 0;
    const liveBlocked = liveSessions[s.session_id]?.blocked;
    const blocked = liveBlocked !== undefined ? liveBlocked : (s.blocked ?? null);
    const isRunning = s.state !== "idle";
    const cost = formatCost(s.own_cost_usd);

    return (
      <div key={s.session_id}>
        <div
          className="group flex items-center gap-1.5 rounded-md px-2 py-1.5 text-left text-xs"
          style={{
            paddingLeft: `${8 + depth * 14}px`,
            background: isActive ? "var(--bg-active)" : "transparent",
            color: isActive ? "var(--text-primary)" : "var(--text-secondary)",
          }}
        >
          {kids.length > 0 ? (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                setExpandedParents((m) => ({ ...m, [s.session_id]: !expanded }));
              }}
              className="inline-flex min-h-8 min-w-8 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
              aria-label="展开子会话"
            >
              {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
            </button>
          ) : (
            <span className="inline-block w-4 shrink-0" />
          )}

          {renamingId === s.session_id ? (
            <input
              autoFocus
              value={renameText}
              onChange={(e) => setRenameText(e.target.value)}
              onBlur={() => void commitRename(s.session_id)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void commitRename(s.session_id);
                if (e.key === "Escape") setRenamingId(null);
              }}
              className="w-full rounded border px-1.5 py-0.5 text-xs"
              style={{
                background: "var(--bg-input)",
                borderColor: "var(--accent)",
                color: "var(--text-primary)",
              }}
            />
          ) : (
            <button
              type="button"
              onClick={() => {
                selectSession(s.session_id);
                if (window.innerWidth < 768) setSidebarOpen(false);
              }}
              className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
            >
              <span
                className="inline-block h-1.5 w-1.5 shrink-0 rounded-full"
                style={{
                  background: blocked
                    ? "var(--danger)"
                    : isWaiting
                      ? "var(--warn)"
                      : s.failed
                        ? "var(--danger)"
                        : isRunning
                          ? "var(--accent)"
                          : "var(--border-strong)",
                }}
              />
              <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
                {sessionLabel(s)}
              </span>
              {isAcp && (
                <span
                  className="mono shrink-0 rounded px-1 py-0.2 text-[10px]"
                  style={{
                    background: "var(--accent-soft)",
                    color: "var(--accent)",
                  }}
                >
                  acp:{s.backend_profile || "agent"}
                </span>
              )}
              {s.workspace !== s.project && (
                <GitBranch size={11} className="shrink-0" style={{ color: "var(--text-muted)" }} />
              )}
            </button>
          )}

          <div className="flex shrink-0 items-center gap-1">
            {blocked && (
              <span
                className="rounded px-1 text-[10px] font-medium"
                style={{ background: "var(--danger-soft)", color: "var(--danger)" }}
                title={blocked.category ? `[${blocked.category}] ${blocked.reason}` : blocked.reason}
              >
                阻塞
              </span>
            )}
            {isWaiting && (
              <span
                className="rounded px-1 text-[10px] font-medium"
                style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
              >
                审批
              </span>
            )}
            {s.pending > 0 && (
              <span
                className="tabular rounded px-1 text-[10px]"
                style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                title={`${s.pending} 条待交付`}
              >
                Q{s.pending}
              </span>
            )}
            {s.unread_count > 0 && !isActive && (
              <span
                className="tabular rounded-full px-1.5 text-[10px] font-medium"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                {s.unread_count}
              </span>
            )}
            {cost && (
              <span
                className={`tabular text-[10px] ${
                  isActive
                    ? "hidden"
                    : "hidden group-hover:hidden [@media(hover:none)]:hidden sm:inline"
                }`}
                style={{ color: "var(--text-muted)" }}
              >
                {cost}
              </span>
            )}
            <div
              className={`${
                isActive
                  ? "flex"
                  : "hidden group-hover:flex group-focus-within:flex [@media(hover:none)]:flex"
              } items-center gap-0.5`}
            >
              {s.last_seq > 0 && (
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    void forkSession(s.session_id);
                  }}
                  className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                  title="从该会话分叉新会话"
                  aria-label="从该会话分叉新会话"
                >
                  <GitFork size={11} />
                </button>
              )}
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  setRenamingId(s.session_id);
                  setRenameText(s.name || "");
                }}
                className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                title="重命名"
                aria-label="重命名会话"
              >
                <Pencil size={11} />
              </button>
              {s.last_seq === 0 && (
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    void discardSession(s.session_id);
                  }}
                  className="inline-flex min-h-7 min-w-7 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0 sm:p-0.5"
                  title="清理空会话"
                  aria-label="清理空会话"
                >
                  <Trash2 size={11} />
                </button>
              )}
            </div>
          </div>
        </div>
        {blocked && (
          <div
            className="truncate pb-1 text-[10px]"
            style={{ paddingLeft: `${28 + depth * 14}px`, color: "var(--danger)" }}
            title={blocked.category ? `[${blocked.category}] ${blocked.reason}` : blocked.reason}
          >
            {blocked.category ? `${blocked.category}: ` : ""}
            {blocked.reason}
          </div>
        )}
        {expanded && kids.map((k) => renderSessionRow(k, depth + 1, childrenByParent))}
      </div>
    );
  };

  return (
    <aside
      className="flex h-full w-full flex-col"
      style={{
        background: "var(--bg-shell)",
      }}
    >
      {/* Top header */}
      <div
        className="flex h-11 items-center justify-between px-3"
      >
        <div className="flex items-center gap-2">
          <HankoMark size={20} />
          <span className="text-sm font-semibold tracking-tight">Praxis</span>
          <span
            className="mono rounded px-1.5 py-0.5 text-[10px]"
            style={{ background: "var(--bg-surface)", color: "var(--text-muted)" }}
          >
            web
          </span>
        </div>
        <div className="flex items-center gap-1">
          {/* Split New-Session Button + Worktree / ACP Popover */}
          <div ref={newMenuRef} className="relative flex items-center">
            <div
              className="inline-flex min-h-9 items-stretch overflow-hidden rounded-md border sm:h-7 sm:min-h-0"
              style={{
                background: "var(--accent-soft)",
                borderColor: "var(--accent-border)",
                color: "var(--accent)",
              }}
            >
              <button
                type="button"
                onClick={() => void createNewSession()}
                disabled={creating}
                className="inline-flex items-center gap-1 px-2.5 text-xs font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:px-2"
                title="在本地目录快速新建会话"
              >
                <Plus size={13} />
                <span>新会话</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setNewMenuOpen((v) => !v);
                  if (newMenuOpen) setWorktreeOpen(false);
                }}
                disabled={creating}
                className="inline-flex min-h-9 items-center justify-center border-l px-2.5 hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:min-h-0 sm:px-1.5"
                style={{ borderColor: "var(--accent-border)" }}
                title="更多新建选项（Git Worktree / ACP Agent）"
                aria-label="展开新建会话选项"
                aria-expanded={newMenuOpen}
              >
                <ChevronDown size={12} />
              </button>
            </div>

            {newMenuOpen && (
              <div
                className="praxis-animate-in absolute -right-8 top-full z-40 mt-1.5 w-60 rounded-lg border p-1.5 text-xs md:left-0 md:right-auto md:w-64"
                style={{
                  background: "var(--bg-surface)",
                  borderColor: "var(--border-default)",
                  boxShadow: "var(--shadow-popover)",
                }}
              >
                <button
                  type="button"
                  disabled={creating}
                  onClick={() => void createNewSession({ worktree: false })}
                  className="flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                >
                  <FolderGit2
                    size={13}
                    className="mt-0.5 shrink-0"
                    style={{ color: "var(--accent)" }}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="font-medium" style={{ color: "var(--text-primary)" }}>
                      本地目录新建 (Local)
                    </div>
                    <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      在当前工作区直接开始对话
                    </div>
                  </div>
                </button>

                <button
                  type="button"
                  disabled={creating}
                  onClick={() => setWorktreeOpen((v) => !v)}
                  className="mt-0.5 flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-50"
                  style={{
                    background: worktreeOpen ? "var(--bg-active)" : "transparent",
                  }}
                >
                  <GitBranch
                    size={13}
                    className="mt-0.5 shrink-0"
                    style={{ color: "var(--signal)" }}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="font-medium" style={{ color: "var(--text-primary)" }}>
                      新建 Git Worktree (隔离分支)
                    </div>
                    <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      检出独立工作树与分支，互不干扰
                    </div>
                  </div>
                </button>

                {worktreeOpen && (
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      void createNewSession({ worktree: true, branch: worktreeBranch });
                    }}
                    className="mt-1 space-y-1.5 rounded-md border p-2"
                    style={{
                      background: "var(--bg-canvas)",
                      borderColor: "var(--border-subtle)",
                    }}
                  >
                    <label className="block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      分支名（可选）
                    </label>
                    <input
                      ref={worktreeInputRef}
                      value={worktreeBranch}
                      onChange={(e) => setWorktreeBranch(e.target.value)}
                      placeholder="praxis/feat-xxx，留空自动生成"
                      className="mono w-full rounded border px-2 py-1 text-[11px]"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                    />
                    <button
                      type="submit"
                      disabled={creating}
                      className="inline-flex w-full items-center justify-center gap-1 rounded-md border px-2 py-1 text-[11px] font-medium hover:opacity-90 disabled:opacity-50"
                      style={{
                        background: "var(--signal-soft)",
                        borderColor: "var(--signal-border)",
                        color: "var(--signal)",
                      }}
                    >
                      <GitBranch size={11} />
                      <span>{creating ? "创建中..." : "创建 Worktree 会话"}</span>
                    </button>
                  </form>
                )}

                <div
                  className="my-1 border-t"
                  style={{ borderColor: "var(--border-subtle)" }}
                />

                <button
                  type="button"
                  onClick={() => {
                    setNewMenuOpen(false);
                    setWorktreeOpen(false);
                    setActiveModal("new-acp");
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <Bot size={13} className="shrink-0" style={{ color: "var(--accent)" }} />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-1 font-medium" style={{ color: "var(--text-primary)" }}>
                      <span>ACP 外部 Agent</span>
                      {(profilesData?.profiles?.length ?? 0) > 0 && (
                        <span
                          className="tabular rounded px-1 text-[10px]"
                          style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                        >
                          {profilesData?.profiles?.length}
                        </span>
                      )}
                    </div>
                  </div>
                </button>
              </div>
            )}
          </div>
          <button
            type="button"
            onClick={() => setSidebarOpen(false)}
            className="inline-flex h-7 w-7 items-center justify-center rounded hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-secondary)" }}
            title="收起左侧栏 (Cmd/Ctrl+B)"
            aria-label="收起侧栏"
          >
            <PanelLeftClose size={14} />
          </button>
        </div>
      </div>

      {/* Workspace selector & filter */}
      <div
        className="space-y-2 border-b p-2.5"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <select
          value={selectedWorkspace ?? ""}
          onChange={(e) => setSelectedWorkspace(e.target.value || null)}
          className="w-full rounded-md border px-2 py-1.5 text-xs"
          style={{
            background: "var(--bg-input)",
            borderColor: "var(--border-default)",
          }}
        >
          <option value="">全部工作区 ({workspaces.length})</option>
          {workspaces.map((ws) => (
            <option key={ws} value={ws}>
              {shortDir(ws)} — {ws}
            </option>
          ))}
        </select>

        <div className="relative">
          <Search
            size={13}
            className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
            style={{ color: "var(--text-muted)" }}
          />
          <input
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder="过滤会话..."
            className="w-full rounded-md border py-1.5 pl-8 pr-2 text-xs"
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-default)",
            }}
          />
        </div>

        <div className="grid grid-cols-2 gap-1.5">
          <button
            type="button"
            onClick={() => {
              setViewMode("board");
              if (window.innerWidth < 768) setSidebarOpen(false);
            }}
            className="flex items-center justify-center gap-1.5 rounded-md border px-2 py-1 text-xs hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
          >
            <LayoutGrid size={13} />
            <span>看板</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setActiveModal("search");
              if (window.innerWidth < 768) setSidebarOpen(false);
            }}
            className="flex items-center justify-center gap-1.5 rounded-md border px-2 py-1 text-xs hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
          >
            <Search size={13} />
            <span>搜历史</span>
          </button>
        </div>
      </div>

      {/* Grouped sessions list */}
      <div className="flex-1 overflow-y-auto p-2">
        {isLoading ? (
          <div className="space-y-2 p-2">
            {[1, 2, 3, 4].map((i) => (
              <div
                key={i}
                className="h-7 animate-pulse rounded"
                style={{ background: "var(--bg-elevated)" }}
              />
            ))}
          </div>
        ) : grouped.length === 0 ? (
          <div className="p-4 text-center text-xs leading-relaxed" style={{ color: "var(--text-muted)" }}>
            {workspaces.length === 0 && remoteHost
              ? "暂无可用工作区。可在启动时传入 --workspace <远程路径>，或在远端执行 praxis trust allow。"
              : "暂无会话。点击上方「新会话」开始。"}
          </div>
        ) : (
          grouped.map(([proj, group]) => (
            <div key={proj} className="mb-3">
              <div
                className="mb-1 flex items-center gap-1.5 px-2 text-xs font-medium"
                style={{ color: "var(--text-muted)" }}
                title={proj}
              >
                <FolderGit2 size={12} />
                <span className="truncate">{shortDir(proj)}</span>
                <span className="tabular ml-auto text-[11px]">{group.roots.length}</span>
              </div>
              <div className="space-y-0.5">
                {group.roots.map((root) => renderSessionRow(root, 0, group.childrenByParent))}
              </div>
            </div>
          ))
        )}
      </div>
    </aside>
  );
};
