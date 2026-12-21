import React, { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDownToLine,
  ArrowUpFromLine,
  ExternalLink,
  GitBranch,
  GitCommitHorizontal,
  History,
  Loader2,
  Maximize2,
  Minimize2,
  Minus,
  Plus,
  RefreshCw,
  RotateCcw,
  Sparkles,
} from "lucide-react";
import { rpc, newClientMsgId } from "../../rpc/client";
import type { DiffScope, WorkspaceGitActionParams1 } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { DiffViewer } from "../../components/DiffViewer";

export const DiffPanel: React.FC<{
  workspace: string;
  sessionId?: string | null;
  fullScreen?: boolean;
  onToggleFullScreen?: () => void;
}> = ({ workspace, sessionId, fullScreen = false, onToggleFullScreen }) => {
  const queryClient = useQueryClient();
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile);
  const setViewMode = useAppStore((s) => s.setViewMode);
  const pushToast = useAppStore((s) => s.pushToast);

  const [mode, setMode] = useState<"git" | "turn">("git");
  const [scope, setScope] = useState<DiffScope>("head");
  const [commitRev, setCommitRev] = useState("");
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [fromTurn, setFromTurn] = useState("");
  const [toTurn, setToTurn] = useState("");

  // Git action UI state
  const [commitMsg, setCommitMsg] = useState("");
  const [gitBusy, setGitBusy] = useState<string | null>(null);
  const [creatingBranch, setCreatingBranch] = useState(false);
  const [newBranchName, setNewBranchName] = useState("");

  const { data: gitStatus, refetch: refetchStatus, isFetching: statusFetching } = useQuery({
    queryKey: ["workspace-git-status", workspace],
    queryFn: () => rpc.call("workspace/gitStatus", { workspace }),
    enabled: Boolean(workspace),
  });

  const { data: summaryRes, isFetching, refetch } = useQuery({
    queryKey: ["workspace-diff", workspace, scope, commitRev],
    queryFn: () =>
      rpc.call("workspace/diff", {
        workspace,
        scope,
        revision: scope === "commit" && commitRev.trim() ? commitRev.trim() : undefined,
      }),
    enabled:
      mode === "git" &&
      Boolean(workspace) &&
      (scope !== "commit" || Boolean(commitRev.trim())),
  });

  const files = summaryRes?.files ?? [];
  const activePath =
    selectedPath && files.some((f) => f.path === selectedPath)
      ? selectedPath
      : (files[0]?.path ?? null);

  useEffect(() => {
    setSelectedPath(null);
  }, [workspace, scope, commitRev]);

  const { data: fileDiffRes, refetch: refetchPatch } = useQuery({
    queryKey: ["workspace-diff-file", workspace, scope, commitRev, activePath],
    queryFn: () =>
      rpc.call("workspace/diff", {
        workspace,
        scope,
        revision: scope === "commit" && commitRev.trim() ? commitRev.trim() : undefined,
        path: activePath ?? undefined,
      }),
    enabled: mode === "git" && Boolean(workspace) && Boolean(activePath),
  });

  const { data: turnDiffRes, isFetching: turnFetching, refetch: refetchTurn } = useQuery({
    queryKey: ["session-diff", sessionId, fromTurn, toTurn],
    queryFn: () =>
      rpc.call("session/diff", {
        session_id: sessionId!,
        workspace,
        from_turn: fromTurn.trim(),
        to_turn: toTurn.trim() || undefined,
      }),
    enabled: mode === "turn" && Boolean(sessionId) && Boolean(fromTurn.trim()),
  });

  const refreshAll = () => {
    void refetchStatus();
    void refetch();
    if (activePath) void refetchPatch();
    void queryClient.invalidateQueries({ queryKey: ["workspace-git", workspace] });
  };

  const runGit = async (label: string, action: WorkspaceGitActionParams1): Promise<boolean> => {
    setGitBusy(label);
    try {
      const res = await rpc.call("workspace/gitAction", { workspace, ...action });
      pushToast("ok", res.summary || `${label} 成功`);
      refreshAll();
      return true;
    } catch (err) {
      pushToast("error", `${label} 失败: ${err instanceof Error ? err.message : String(err)}`);
      return false;
    } finally {
      setGitBusy(null);
    }
  };

  const handleCommit = async (alsoPush = false) => {
    const msg = commitMsg.trim();
    if (!msg) {
      pushToast("warn", "请输入提交信息 (Commit message)");
      return;
    }
    const ok = await runGit("提交 Commit", { action: "commit", message: msg, amend: false });
    if (ok) {
      setCommitMsg("");
      if (alsoPush) {
        await runGit("推送 Push", {
          action: "push",
          set_upstream: !gitStatus?.upstream,
        });
      }
    }
  };

  const askAiCommit = async () => {
    if (!sessionId) return;
    try {
      await rpc.call("turn/start", {
        workspace,
        session_id: sessionId,
        turn: {
          message:
            "请检查当前 git diff / git status，总结本次改动并帮我提交一个清晰简洁的本地 commit（不要 push）。",
        },
        client_msg_id: newClientMsgId(),
      });
      setViewMode("chat");
      pushToast("ok", "已通知 Agent 生成提交并执行 Commit");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const staged = gitStatus?.staged ?? [];
  const unstaged = gitStatus?.unstaged ?? [];
  const untracked = gitStatus?.untracked ?? [];
  const commits = gitStatus?.commits ?? [];
  const branches = gitStatus?.branches ?? [];

  return (
    <div className="flex h-full flex-col text-xs">
      {/* Top Git Control Bar */}
      <div
        className="flex flex-wrap items-center justify-between gap-2 border-b px-3 py-2"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
      >
        <div className="flex flex-wrap items-center gap-1.5">
          <GitBranch size={13} style={{ color: "var(--signal)" }} />
          {gitStatus?.is_repo ? (
            <>
              <select
                value={gitStatus.branch ?? ""}
                disabled={Boolean(gitBusy)}
                onChange={(e) => {
                  if (e.target.value && e.target.value !== gitStatus.branch) {
                    void runGit(`切换分支 ${e.target.value}`, {
                      action: "checkout",
                      branch: e.target.value,
                      create: false,
                    });
                  }
                }}
                className="mono rounded border px-1.5 py-0.5 text-xs font-medium"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                title="切换本地分支"
              >
                {gitStatus.branch && !branches.includes(gitStatus.branch) && (
                  <option value={gitStatus.branch}>{gitStatus.branch}</option>
                )}
                {branches.map((b) => (
                  <option key={b} value={b}>
                    {b}
                  </option>
                ))}
              </select>

              <button
                type="button"
                onClick={() => setCreatingBranch((v) => !v)}
                className="rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-subtle)" }}
                title="新建并切换分支"
              >
                <Plus size={11} />
              </button>

              {(gitStatus.ahead > 0 || gitStatus.behind > 0) && (
                <span
                  className="mono tabular rounded px-1.5 py-0.5 text-[10px]"
                  style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                  title={`领先远端 ${gitStatus.ahead} 个提交，落后 ${gitStatus.behind} 个提交`}
                >
                  ↑{gitStatus.ahead} ↓{gitStatus.behind}
                </span>
              )}

              <button
                type="button"
                disabled={Boolean(gitBusy)}
                onClick={() => void runGit("拉取 Pull", { action: "pull", rebase: false })}
                className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-default)" }}
                title="执行 git pull --ff-only"
              >
                {gitBusy === "拉取 Pull" ? (
                  <Loader2 size={11} className="animate-spin" />
                ) : (
                  <ArrowDownToLine size={11} />
                )}
                <span>Pull</span>
              </button>

              <button
                type="button"
                disabled={Boolean(gitBusy)}
                onClick={() =>
                  void runGit("推送 Push", {
                    action: "push",
                    set_upstream: !gitStatus.upstream,
                  })
                }
                className="inline-flex items-center gap-1 rounded border px-2 py-0.5 font-medium hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{
                  borderColor: gitStatus.ahead > 0 ? "var(--signal)" : "var(--border-default)",
                  background: gitStatus.ahead > 0 ? "var(--signal-soft)" : "transparent",
                  color: gitStatus.ahead > 0 ? "var(--signal)" : "var(--text-primary)",
                }}
                title={gitStatus.upstream ? `推送至 ${gitStatus.upstream}` : "推送并关联 origin 上游分支"}
              >
                {gitBusy === "推送 Push" ? (
                  <Loader2 size={11} className="animate-spin" />
                ) : (
                  <ArrowUpFromLine size={11} />
                )}
                <span>Push</span>
              </button>
            </>
          ) : (
            <span style={{ color: "var(--text-muted)" }}>非 Git 仓库</span>
          )}
        </div>

        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => setMode("git")}
            className="rounded border px-2 py-0.5"
            style={{
              borderColor: mode === "git" ? "var(--accent)" : "var(--border-subtle)",
              background: mode === "git" ? "var(--accent-soft)" : "transparent",
              color: mode === "git" ? "var(--accent)" : "var(--text-secondary)",
            }}
          >
            Git 工作区
          </button>
          {sessionId && (
            <button
              type="button"
              onClick={() => setMode("turn")}
              className="rounded border px-2 py-0.5"
              style={{
                borderColor: mode === "turn" ? "var(--accent)" : "var(--border-subtle)",
                background: mode === "turn" ? "var(--accent-soft)" : "transparent",
                color: mode === "turn" ? "var(--accent)" : "var(--text-secondary)",
              }}
            >
              回合 Diff
            </button>
          )}
          <button
            type="button"
            onClick={refreshAll}
            className="rounded p-1 hover:bg-[var(--bg-hover)]"
            title="刷新 Git 状态与 Diff"
          >
            <RefreshCw
              size={12}
              className={isFetching || statusFetching || turnFetching ? "animate-spin" : ""}
            />
          </button>
          {onToggleFullScreen && (
            <button
              type="button"
              onClick={onToggleFullScreen}
              className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
              style={{
                borderColor: fullScreen ? "var(--signal)" : "var(--border-subtle)",
                background: fullScreen ? "var(--signal-soft)" : "transparent",
                color: fullScreen ? "var(--signal)" : "var(--text-secondary)",
              }}
              title={fullScreen ? "退出 Git 全屏" : "全屏展开 Git & Diff 工作台"}
            >
              {fullScreen ? <Minimize2 size={12} /> : <Maximize2 size={12} />}
              <span>{fullScreen ? "退出全屏" : "全屏"}</span>
            </button>
          )}
        </div>
      </div>

      {/* Inline create new branch row */}
      {creatingBranch && (
        <div
          className="flex items-center gap-1.5 border-b px-3 py-1.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <span style={{ color: "var(--text-muted)" }}>新分支名:</span>
          <input
            autoFocus
            value={newBranchName}
            onChange={(e) => setNewBranchName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && newBranchName.trim()) {
                void runGit(`创建分支 ${newBranchName.trim()}`, {
                  action: "checkout",
                  branch: newBranchName.trim(),
                  create: true,
                }).then((ok) => {
                  if (ok) {
                    setNewBranchName("");
                    setCreatingBranch(false);
                  }
                });
              }
              if (e.key === "Escape") setCreatingBranch(false);
            }}
            placeholder="feat/my-change"
            className="mono flex-1 rounded border px-2 py-0.5 text-xs"
            style={{ background: "var(--bg-input)", borderColor: "var(--accent)" }}
          />
          <button
            type="button"
            disabled={!newBranchName.trim() || Boolean(gitBusy)}
            onClick={() => {
              void runGit(`创建分支 ${newBranchName.trim()}`, {
                action: "checkout",
                branch: newBranchName.trim(),
                create: true,
              }).then((ok) => {
                if (ok) {
                  setNewBranchName("");
                  setCreatingBranch(false);
                }
              });
            }}
            className="rounded px-2 py-0.5 font-medium"
            style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
          >
            创建并切换
          </button>
        </div>
      )}

      {mode === "git" ? (
        <div
          className={`min-h-0 flex-1 overflow-hidden ${fullScreen ? "grid grid-cols-1 lg:grid-cols-[340px_minmax(0,1fr)]" : "flex flex-col"}`}
        >
          {/* Left column: Stage / Unstage / Commit / Log */}
          <div
            className={`space-y-3 overflow-y-auto p-3 ${fullScreen ? "border-r" : "max-h-[46%] border-b"}`}
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
          >
            {/* Commit composer */}
            {gitStatus?.is_repo && (
              <div className="space-y-1.5">
                <textarea
                  rows={2}
                  value={commitMsg}
                  onChange={(e) => setCommitMsg(e.target.value)}
                  onKeyDown={(e) => {
                    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                      e.preventDefault();
                      void handleCommit(false);
                    }
                  }}
                  placeholder="输入提交信息（Cmd/Ctrl+Enter 提交已暂存改动）..."
                  className="w-full resize-none rounded-md border p-2 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
                <div className="flex flex-wrap items-center gap-1.5">
                  <button
                    type="button"
                    disabled={Boolean(gitBusy) || !commitMsg.trim() || staged.length === 0}
                    onClick={() => void handleCommit(false)}
                    className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium disabled:opacity-40"
                    style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                    title={staged.length === 0 ? "请先暂存至少一个文件" : "提交已暂存更改"}
                  >
                    <GitCommitHorizontal size={12} />
                    <span>Commit ({staged.length})</span>
                  </button>
                  <button
                    type="button"
                    disabled={Boolean(gitBusy) || !commitMsg.trim() || staged.length === 0}
                    onClick={() => void handleCommit(true)}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                    style={{ borderColor: "var(--signal)", color: "var(--signal)" }}
                  >
                    <ArrowUpFromLine size={11} />
                    <span>Commit & Push</span>
                  </button>
                  {sessionId && (
                    <button
                      type="button"
                      onClick={() => void askAiCommit()}
                      className="ml-auto inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                      title="让当前会话的 Agent 总结改动并提交"
                    >
                      <Sparkles size={11} style={{ color: "var(--signal)" }} />
                      <span>AI 提交</span>
                    </button>
                  )}
                </div>
              </div>
            )}

            {/* Staged changes */}
            {staged.length > 0 && (
              <div className="space-y-1">
                <div className="flex items-center justify-between text-[11px]">
                  <span className="font-semibold" style={{ color: "var(--ok)" }}>
                    已暂存 ({staged.length})
                  </span>
                  <button
                    type="button"
                    disabled={Boolean(gitBusy)}
                    onClick={() => void runGit("全部取消暂存", { action: "unstage", all: true, paths: [] })}
                    className="hover:underline"
                    style={{ color: "var(--text-muted)" }}
                  >
                    全部取消
                  </button>
                </div>
                {staged.map((entry) => (
                  <div
                    key={`staged-${entry.path}`}
                    className="group flex items-center gap-1.5 rounded px-1.5 py-1 hover:bg-[var(--bg-hover)]"
                    style={{
                      background:
                        scope === "staged" && activePath === entry.path ? "var(--bg-active)" : "transparent",
                    }}
                  >
                    <span className="mono w-3 text-center font-semibold" style={{ color: "var(--ok)" }}>
                      {entry.status}
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        setScope("staged");
                        setSelectedPath(entry.path);
                      }}
                      className="mono min-w-0 flex-1 truncate text-left text-[11px]"
                    >
                      {entry.path}
                    </button>
                    <button
                      type="button"
                      disabled={Boolean(gitBusy)}
                      onClick={() =>
                        void runGit(`取消暂存 ${entry.path}`, {
                          action: "unstage",
                          paths: [entry.path],
                          all: false,
                        })
                      }
                      className="rounded p-0.5 hover:bg-[var(--bg-elevated)]"
                      title="取消暂存 (Unstage)"
                    >
                      <Minus size={11} />
                    </button>
                  </div>
                ))}
              </div>
            )}

            {/* Unstaged + Untracked changes */}
            {(unstaged.length > 0 || untracked.length > 0) && (
              <div className="space-y-1">
                <div className="flex items-center justify-between text-[11px]">
                  <span className="font-semibold" style={{ color: "var(--warn)" }}>
                    未暂存更改 ({unstaged.length + untracked.length})
                  </span>
                  <button
                    type="button"
                    disabled={Boolean(gitBusy)}
                    onClick={() => void runGit("全部暂存", { action: "stage", all: true, paths: [] })}
                    className="hover:underline"
                    style={{ color: "var(--accent)" }}
                  >
                    全部暂存 (+)
                  </button>
                </div>
                {unstaged.map((entry) => (
                  <div
                    key={`unstaged-${entry.path}`}
                    className="group flex items-center gap-1.5 rounded px-1.5 py-1 hover:bg-[var(--bg-hover)]"
                    style={{
                      background:
                        scope === "unstaged" && activePath === entry.path
                          ? "var(--bg-active)"
                          : "transparent",
                    }}
                  >
                    <span className="mono w-3 text-center font-semibold" style={{ color: "var(--warn)" }}>
                      {entry.status}
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        setScope("unstaged");
                        setSelectedPath(entry.path);
                      }}
                      className="mono min-w-0 flex-1 truncate text-left text-[11px]"
                    >
                      {entry.path}
                    </button>
                    <button
                      type="button"
                      disabled={Boolean(gitBusy)}
                      onClick={() =>
                        void runGit(`暂存 ${entry.path}`, {
                          action: "stage",
                          paths: [entry.path],
                          all: false,
                        })
                      }
                      className="rounded p-0.5 hover:bg-[var(--bg-elevated)]"
                      title="暂存此文件 (Stage)"
                    >
                      <Plus size={11} />
                    </button>
                    <button
                      type="button"
                      disabled={Boolean(gitBusy)}
                      onClick={() => {
                        if (window.confirm(`确定放弃 ${entry.path} 的未暂存修改？此操作不可撤销。`)) {
                          void runGit(`放弃改动 ${entry.path}`, {
                            action: "discard",
                            path: entry.path,
                          });
                        }
                      }}
                      className="rounded p-0.5 hover:bg-[var(--danger-soft)]"
                      style={{ color: "var(--danger)" }}
                      title="放弃未暂存更改 (git checkout --)"
                    >
                      <RotateCcw size={11} />
                    </button>
                  </div>
                ))}
                {untracked.map((path) => (
                  <div
                    key={`untracked-${path}`}
                    className="group flex items-center gap-1.5 rounded px-1.5 py-1 hover:bg-[var(--bg-hover)]"
                  >
                    <span className="mono w-3 text-center font-semibold" style={{ color: "var(--accent)" }}>
                      ?
                    </span>
                    <button
                      type="button"
                      onClick={() => openWorkspaceFile({ workspace, path, mode: "source" })}
                      className="mono min-w-0 flex-1 truncate text-left text-[11px]"
                    >
                      {path}
                    </button>
                    <button
                      type="button"
                      disabled={Boolean(gitBusy)}
                      onClick={() =>
                        void runGit(`暂存 ${path}`, { action: "stage", paths: [path], all: false })
                      }
                      className="rounded p-0.5 hover:bg-[var(--bg-elevated)]"
                      title="暂存此新文件"
                    >
                      <Plus size={11} />
                    </button>
                  </div>
                ))}
              </div>
            )}

            {/* Recent commits log */}
            {commits.length > 0 && (
              <div className="space-y-1 border-t pt-2" style={{ borderColor: "var(--border-subtle)" }}>
                <div className="flex items-center gap-1 text-[11px] font-semibold" style={{ color: "var(--text-secondary)" }}>
                  <History size={11} />
                  <span>最近提交（点击查看补丁）</span>
                </div>
                {commits.map((c) => {
                  const active = scope === "commit" && commitRev === c.hash;
                  return (
                    <button
                      key={c.hash}
                      type="button"
                      onClick={() => {
                        setScope("commit");
                        setCommitRev(c.hash);
                      }}
                      className="block w-full rounded px-1.5 py-1 text-left hover:bg-[var(--bg-hover)]"
                      style={{ background: active ? "var(--bg-active)" : "transparent" }}
                    >
                      <div className="flex items-center gap-1.5">
                        <span className="mono shrink-0 text-[10px]" style={{ color: "var(--accent)" }}>
                          {c.hash}
                        </span>
                        <span className="truncate font-medium">{c.subject}</span>
                      </div>
                      <div className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                        {c.author} · {c.relative_time}
                      </div>
                    </button>
                  );
                })}
              </div>
            )}
          </div>

          {/* Right column: Scope tabs + File diff list + Virtualized Split/Unified DiffViewer */}
          <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-hidden p-3">
            <div className="flex flex-wrap items-center gap-1">
              {(
                [
                  ["head", "相对 HEAD"],
                  ["staged", "已暂存"],
                  ["unstaged", "未暂存"],
                  ["commit", "指定 Commit"],
                ] as Array<[DiffScope, string]>
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setScope(id)}
                  className="rounded border px-2 py-0.5"
                  style={{
                    borderColor: scope === id ? "var(--accent)" : "var(--border-subtle)",
                    background: scope === id ? "var(--accent-soft)" : "transparent",
                    color: scope === id ? "var(--accent)" : "var(--text-secondary)",
                  }}
                >
                  {label}
                </button>
              ))}
              {scope === "commit" && (
                <input
                  value={commitRev}
                  onChange={(e) => setCommitRev(e.target.value)}
                  placeholder="commit SHA 或 HEAD~1..."
                  className="mono flex-1 rounded border px-2 py-0.5 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
              )}
            </div>

            {files.length === 0 ? (
              <div className="flex flex-1 items-center justify-center text-center" style={{ color: "var(--text-muted)" }}>
                {scope === "commit" && !commitRev.trim()
                  ? "选择左侧历史提交或输入 commit SHA 查看补丁。"
                  : "当前范围内没有文本改动。"}
              </div>
            ) : (
              <>
                <div className="flex flex-wrap gap-1">
                  {files.map((f) => {
                    const act = f.path === activePath;
                    return (
                      <div
                        key={f.path}
                        className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px]"
                        style={{
                          borderColor: act ? "var(--signal)" : "var(--border-subtle)",
                          background: act ? "var(--signal-soft)" : "var(--bg-surface)",
                        }}
                      >
                        <button
                          type="button"
                          onClick={() => setSelectedPath(f.path)}
                          className="mono max-w-[200px] truncate"
                        >
                          {f.path}
                        </button>
                        <span className="mono tabular text-[10px]">
                          <span style={{ color: "var(--ok)" }}>+{f.added ?? 0}</span>{" "}
                          <span style={{ color: "var(--danger)" }}>-{f.removed ?? 0}</span>
                        </span>
                        <button
                          type="button"
                          onClick={() => openWorkspaceFile({ workspace, path: f.path, mode: "source" })}
                          className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                          title="打开此文件"
                        >
                          <ExternalLink size={10} />
                        </button>
                      </div>
                    );
                  })}
                </div>

                <div className="min-h-0 flex-1 overflow-auto">
                  {fileDiffRes?.diff ? (
                    <DiffViewer
                      key={`${activePath}-${fullScreen}`}
                      diff={fileDiffRes.diff}
                      title={activePath ?? undefined}
                      maxHeight="100%"
                      defaultView={fullScreen ? "split" : "unified"}
                    />
                  ) : (
                    <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                      {activePath ? "加载补丁中..." : "无文本 Diff 可展示。"}
                    </div>
                  )}
                </div>
              </>
            )}
          </div>
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-2 p-3">
          <div className="grid grid-cols-2 gap-1.5">
            <input
              value={fromTurn}
              onChange={(e) => setFromTurn(e.target.value)}
              placeholder="起始 turn_id（必填）"
              className="mono rounded border px-2 py-1 text-xs"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
            />
            <input
              value={toTurn}
              onChange={(e) => setToTurn(e.target.value)}
              placeholder="结束 turn_id（可选）"
              className="mono rounded border px-2 py-1 text-xs"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
            />
          </div>
          <div className="min-h-0 flex-1 overflow-auto">
            {turnDiffRes && typeof (turnDiffRes as Record<string, unknown>).diff === "string" ? (
              <DiffViewer
                diff={String((turnDiffRes as Record<string, unknown>).diff)}
                title={`turn ${fromTurn}${toTurn ? `..${toTurn}` : ""}`}
                maxHeight="100%"
                defaultView={fullScreen ? "split" : "unified"}
              />
            ) : (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                输入会话中的起始 turn_id（可在「回复大纲」查看），即可查看区间净变动。
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
export default DiffPanel;
