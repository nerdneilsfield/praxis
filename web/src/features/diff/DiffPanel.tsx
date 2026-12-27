import React, { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Archive,
  ArchiveRestore,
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
  MoreHorizontal,
  Plus,
  RefreshCw,
  RotateCcw,
  Sparkles,
  X,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import { newClientMsgId } from "../../rpc/client";
import type { DiffScope, WorkspaceGitActionParams1 } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { DiffViewer } from "../../components/DiffViewer";
import { SelectionCommentBar } from "../../components/SelectionCommentBar";

export interface TurnDiffFile {
  path: string;
  kind?: string;
  added?: number;
  removed?: number;
  binary?: boolean;
  diff?: string | null;
  truncated?: boolean;
}

interface TurnDiffResult {
  review_version?: number | null;
  reviews?: Array<{ note: string; actor: { bot_id?: string; role: string; device?: string; user?: string; session?: string } }>;
  turns?: string[];
  complete?: boolean;
  missing?: string[];
  files?: TurnDiffFile[];
}

function decodeBase64Utf8(b64: string): { text: string; binary: boolean } {
  try {
    const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    return { text, binary: false };
  } catch {
    return { text: "", binary: true };
  }
}

function buildAddedUnifiedDiff(path: string, text: string): string {
  const rawLines = text.split("\n");
  const lines =
    rawLines.length > 0 && rawLines[rawLines.length - 1] === ""
      ? rawLines.slice(0, -1)
      : rawLines;
  const header = [
    `diff --git a/${path} b/${path}`,
    "--- /dev/null",
    `+++ b/${path}`,
    `@@ -0,0 +1,${lines.length} @@`,
  ];
  return [...header, ...lines.map((l) => `+${l}`)].join("\n");
}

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
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const appendToDraft = useAppStore((s) => s.appendToDraft);
  const addDraftComment = useAppStore((s) => s.addDraftComment);
  const diffTurnTarget = useAppStore((s) => s.diffTurnTarget);
  const clearDiffTurnTarget = useAppStore((s) => s.clearDiffTurnTarget);
  const diffContainerRef = useRef<HTMLDivElement | null>(null);
  const gitMoreRef = useRef<HTMLDivElement | null>(null);
  const commentTargetSessionId = sessionId || activeSessionId;

  const [mode, setMode] = useState<"git" | "turn">("git");
  const [scope, setScope] = useState<DiffScope>("head");
  const [commitRev, setCommitRev] = useState("");
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [untrackedPreviewPath, setUntrackedPreviewPath] = useState<string | null>(null);
  const [fromTurn, setFromTurn] = useState("");
  const [toTurn, setToTurn] = useState("");
  const [manualTurnInput, setManualTurnInput] = useState(false);
  const [selectedTurnFile, setSelectedTurnFile] = useState<string | null>(null);

  // Git action UI state
  const [commitMsg, setCommitMsg] = useState("");
  const [commitAmend, setCommitAmend] = useState(false);
  const [pullRebase, setPullRebase] = useState(false);
  const [gitBusy, setGitBusy] = useState<string | null>(null);
  const [creatingBranch, setCreatingBranch] = useState(false);
  const [newBranchName, setNewBranchName] = useState("");
  const [confirmDiscardPath, setConfirmDiscardPath] = useState<string | null>(null);
  const [gitMoreOpen, setGitMoreOpen] = useState(false);
  const [outsideStagedExpanded, setOutsideStagedExpanded] = useState(false);

  const liveEvents = useAppStore((s) => (sessionId ? s.sessions[sessionId]?.events : undefined));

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
    setUntrackedPreviewPath(null);
    setConfirmDiscardPath(null);
    setCommitRev("");
    setScope((prev) => (prev === "commit" ? "head" : prev));
    setCommitMsg("");
    setCommitAmend(false);
    setCreatingBranch(false);
    setNewBranchName("");
    setOutsideStagedExpanded(false);
  }, [workspace]);

  const { data: fileDiffRes, refetch: refetchPatch } = useQuery({
    queryKey: ["workspace-diff-file", workspace, scope, commitRev, activePath],
    queryFn: () =>
      rpc.call("workspace/diff", {
        workspace,
        scope,
        revision: scope === "commit" && commitRev.trim() ? commitRev.trim() : undefined,
        path: activePath ?? undefined,
      }),
    enabled: mode === "git" && Boolean(workspace) && Boolean(activePath) && !untrackedPreviewPath,
  });

  const { data: untrackedFileRes, isFetching: untrackedFetching } = useQuery({
    queryKey: ["workspace-untracked-preview", workspace, untrackedPreviewPath],
    queryFn: () =>
      rpc.call("workspace/fileRead", {
        workspace,
        path: untrackedPreviewPath!,
      }),
    enabled: mode === "git" && Boolean(workspace) && Boolean(untrackedPreviewPath),
  });

  const untrackedPreview = useMemo(() => {
    if (!untrackedPreviewPath || !untrackedFileRes?.bytes_base64) return null;
    const decoded = decodeBase64Utf8(untrackedFileRes.bytes_base64);
    if (decoded.binary) return { binary: true, diff: "" };
    return { binary: false, diff: buildAddedUnifiedDiff(untrackedPreviewPath, decoded.text) };
  }, [untrackedPreviewPath, untrackedFileRes]);

  const { data: turnOutlineData } = useQuery({
    queryKey: ["outline", sessionId],
    queryFn: () =>
      rpc.call("session/historyPage", {
        session_id: sessionId!,
        outline: true,
        limit: 200,
      }),
    enabled: mode === "turn" && Boolean(sessionId),
  });

  const availableTurns = useMemo(() => {
    const map = new Map<string, { turn_id: string; seq: number; label: string }>();
    for (const ev of turnOutlineData?.events ?? []) {
      if (!ev.turn_id || ev.turn_id.startsWith("compact-")) continue;
      const p = (ev.payload ?? {}) as Record<string, unknown>;
      const snippet = String(p.text ?? "").replace(/\s+/g, " ").trim().slice(0, 48);
      map.set(ev.turn_id, {
        turn_id: ev.turn_id,
        seq: ev.seq,
        label: `#${ev.seq} ${ev.turn_id.slice(0, 8)}${snippet ? ` · ${snippet}` : ""}`,
      });
    }
    for (const ev of liveEvents ?? []) {
      if (!ev.turn_id || ev.turn_id.startsWith("compact-") || map.has(ev.turn_id)) continue;
      if (ev.kind === "turn_finished" || ev.kind === "workspace_changed" || ev.kind === "user_message") {
        const p = (ev.payload ?? {}) as Record<string, unknown>;
        const snippet = String(p.text ?? p.content ?? "").replace(/\s+/g, " ").trim().slice(0, 48);
        map.set(ev.turn_id, {
          turn_id: ev.turn_id,
          seq: ev.seq,
          label: `#${ev.seq} ${ev.turn_id.slice(0, 8)}${snippet ? ` · ${snippet}` : ""}`,
        });
      }
    }
    return Array.from(map.values()).sort((a, b) => a.seq - b.seq);
  }, [turnOutlineData, liveEvents]);

  useEffect(() => {
    if (mode === "turn" && !fromTurn && availableTurns.length > 0) {
      setFromTurn(availableTurns[availableTurns.length - 1].turn_id);
    }
  }, [mode, fromTurn, availableTurns]);

  useEffect(() => {
    setFromTurn("");
    setToTurn("");
    setSelectedTurnFile(null);
    setManualTurnInput(false);
  }, [sessionId]);

  useEffect(() => {
    if (!diffTurnTarget) return;
    if (diffTurnTarget.sessionId && diffTurnTarget.sessionId !== sessionId) return;
    setMode("turn");
    setFromTurn(diffTurnTarget.turnId);
    setToTurn("");
    setManualTurnInput(false);
    setSelectedTurnFile(null);
    clearDiffTurnTarget();
  }, [diffTurnTarget, sessionId, clearDiffTurnTarget]);

  useEffect(() => {
    if (!gitMoreOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (gitMoreRef.current && !gitMoreRef.current.contains(e.target as Node)) {
        setGitMoreOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        setGitMoreOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [gitMoreOpen]);

  useEffect(() => {
    setSelectedTurnFile(null);
  }, [fromTurn, toTurn, sessionId]);

  const { data: turnDiffRaw, isFetching: turnFetching, refetch: refetchTurn } = useQuery({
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

  const turnDiff = (turnDiffRaw ?? null) as TurnDiffResult | null;
  const turnFiles = turnDiff?.files ?? [];
  const [sendingReview, setSendingReview] = useState(false);

  const renderedTurnDiff = useMemo(() => {
    if (turnFiles.length === 0) return "";
    const targetFiles = selectedTurnFile
      ? turnFiles.filter((f) => f.path === selectedTurnFile)
      : turnFiles;
    return targetFiles
      .map((f) => {
        if (typeof f.diff === "string" && f.diff.length > 0) return f.diff;
        if (f.binary) return `diff --git a/${f.path} b/${f.path}\n--- Binary file (${f.kind ?? "changed"})`;
        if (f.truncated) return `diff --git a/${f.path} b/${f.path}\n--- Diff truncated (+${f.added ?? 0} -${f.removed ?? 0})`;
        return `diff --git a/${f.path} b/${f.path}\n--- (${f.kind ?? "changed"})`;
      })
      .join("\n");
  }, [turnFiles, selectedTurnFile]);

  const refreshAll = () => {
    void refetchStatus();
    void refetch();
    if (activePath && !untrackedPreviewPath) void refetchPatch();
    if (mode === "turn" && fromTurn.trim()) void refetchTurn();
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
    if (gitBusy) return;
    const commitLabel = commitAmend ? "修正提交 Amend" : "提交 Commit";
    setGitBusy(commitLabel);
    let scopeVerified = false;
    try {
      const fresh = await rpc.call("workspace/gitStatus", { workspace });
      const getStagedSignature = (statusObj: typeof gitStatus | undefined): string => {
        if (!statusObj) return "";
        const inside = (statusObj.staged ?? []).map((f) => `in:${f.path}`);
        const outside = (
          (
            statusObj as typeof statusObj & {
              staged_outside_workspace?: string[] | null;
            }
          ).staged_outside_workspace ?? []
        ).map((p) => `out:${p}`);
        return [...inside, ...outside].sort().join("\n");
      };
      if (getStagedSignature(gitStatus) !== getStagedSignature(fresh)) {
        queryClient.setQueryData(["workspace-git-status", workspace], fresh);
        void refetch();
        if (activePath && !untrackedPreviewPath) void refetchPatch();
        pushToast("warn", "暂存区文件范围已更新，请确认后再点击提交");
        return;
      }
      scopeVerified = true;
    } catch (err) {
      pushToast("error", `核对暂存区状态失败: ${err instanceof Error ? err.message : String(err)}`);
      return;
    } finally {
      if (!scopeVerified) {
        setGitBusy(null);
      }
    }
    const ok = await runGit(commitLabel, {
      action: "commit",
      message: msg,
      amend: commitAmend,
    });
    if (ok) {
      setCommitMsg("");
      setCommitAmend(false);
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
  const stagedOutsideWorkspace =
    (
      gitStatus as
        | (typeof gitStatus & { staged_outside_workspace?: string[] | null })
        | undefined
    )?.staged_outside_workspace ?? [];
  const totalStagedCount = staged.length + stagedOutsideWorkspace.length;
  const unstaged = gitStatus?.unstaged ?? [];
  const untracked = gitStatus?.untracked ?? [];
  const commits = gitStatus?.commits ?? [];
  const branches = gitStatus?.branches ?? [];
  const defaultDiffView: "unified" | "split" =
    fullScreen && (typeof window === "undefined" || window.innerWidth >= 1024)
      ? "split"
      : "unified";

  return (
    <div ref={diffContainerRef} className="flex h-full flex-col text-xs">
      <SelectionCommentBar
        containerRef={diffContainerRef}
        resetKey={`${commentTargetSessionId ?? ""}:${mode}:${scope}:${untrackedPreviewPath || activePath || ""}:${fromTurn}:${toTurn}:${selectedTurnFile ?? ""}`}
        onQuote={(q) => {
          if (!commentTargetSessionId) {
            pushToast("warn", "请先选择一个会话后再引用 Diff 片段");
            return;
          }
          appendToDraft(commentTargetSessionId, `> ${q.replace(/\n/g, "\n> ")}\n\n`);
          pushToast("ok", "已引用到当前会话草稿");
        }}
        onAddComment={(quote, comment, _seq, context) => {
          if (!commentTargetSessionId) {
            pushToast("warn", "请先选择一个会话后再添加 Diff 评论");
            return;
          }
          addDraftComment(commentTargetSessionId, {
            id: newClientMsgId(),
            context,
            quote,
            comment,
            createdAt: Date.now(),
          });
          pushToast("ok", "Diff 评论已添加到当前会话草稿");
        }}
      />
      {/* Top Git Control Bar */}
      <div
        className="stage-toolbar flex flex-wrap items-center justify-between gap-2 border-b px-3 py-2"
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
                className="mono max-w-[150px] truncate rounded border px-1.5 py-0.5 text-xs font-medium sm:max-w-[220px]"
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

              {fullScreen && (
                <button
                  type="button"
                  onClick={() => setCreatingBranch((v) => !v)}
                  className="rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)" }}
                  title="新建并切换分支"
                >
                  <Plus size={11} />
                </button>
              )}

              {(gitStatus.ahead > 0 || gitStatus.behind > 0) && (
                <span
                  className="mono tabular rounded px-1.5 py-0.5 text-[10px]"
                  style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                  title={`领先远端 ${gitStatus.ahead} 个提交，落后 ${gitStatus.behind} 个提交`}
                >
                  ↑{gitStatus.ahead} ↓{gitStatus.behind}
                </span>
              )}

              <div className="inline-flex items-center overflow-hidden rounded border" style={{ borderColor: "var(--border-default)" }}>
                <button
                  type="button"
                  disabled={Boolean(gitBusy)}
                  onClick={() => void runGit("拉取 Pull", { action: "pull", rebase: pullRebase })}
                  className="inline-flex items-center gap-1 px-2 py-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  title={pullRebase ? "执行 git pull --rebase" : "执行 git pull --ff-only"}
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
                  onClick={() => setPullRebase((v) => !v)}
                  className="border-l px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  style={{
                    borderColor: "var(--border-subtle)",
                    background: pullRebase ? "var(--accent-soft)" : "transparent",
                    color: pullRebase ? "var(--accent)" : "var(--text-muted)",
                  }}
                  title="切换拉取策略：开启使用 --rebase，关闭使用 --ff-only"
                >
                  rebase
                </button>
              </div>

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

              {fullScreen ? (
                <>
                  <button
                    type="button"
                    disabled={Boolean(gitBusy)}
                    onClick={() =>
                      void runGit("暂存工作区 Stash", {
                        action: "stash",
                        pop: false,
                      } as unknown as WorkspaceGitActionParams1)
                    }
                    className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                    style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                    title="暂存当前未提交改动 (git stash)"
                  >
                    <Archive size={11} />
                    <span>Stash</span>
                  </button>

                  <button
                    type="button"
                    disabled={Boolean(gitBusy)}
                    onClick={() =>
                      void runGit("恢复暂存 Pop Stash", {
                        action: "stash",
                        pop: true,
                      } as unknown as WorkspaceGitActionParams1)
                    }
                    className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                    style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                    title="恢复最近一次暂存 (git stash pop)"
                  >
                    <ArchiveRestore size={11} />
                    <span>Pop</span>
                  </button>
                </>
              ) : (
                <div ref={gitMoreRef} className="relative inline-flex items-center">
                  <button
                    type="button"
                    onClick={() => setGitMoreOpen((v) => !v)}
                    className="inline-flex items-center justify-center rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: gitMoreOpen ? "var(--accent)" : "var(--border-subtle)",
                      background: gitMoreOpen ? "var(--accent-soft)" : "transparent",
                      color: gitMoreOpen ? "var(--accent)" : "var(--text-secondary)",
                    }}
                    title="更多 Git 操作（新建分支 / Stash / Pop）"
                    aria-label="更多 Git 操作"
                    aria-expanded={gitMoreOpen}
                  >
                    <MoreHorizontal size={12} />
                  </button>
                  {gitMoreOpen && (
                    <div
                      className="praxis-animate-in absolute right-0 top-full z-40 mt-1 w-36 rounded-lg border p-1 text-xs shadow-lg"
                      style={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-default)",
                        boxShadow: "var(--shadow-popover)",
                      }}
                    >
                      <button
                        type="button"
                        onClick={() => {
                          setGitMoreOpen(false);
                          setCreatingBranch((v) => !v);
                        }}
                        className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                      >
                        <Plus size={12} />
                        <span>新建分支</span>
                      </button>
                      <button
                        type="button"
                        disabled={Boolean(gitBusy)}
                        onClick={() => {
                          setGitMoreOpen(false);
                          void runGit("暂存工作区 Stash", {
                            action: "stash",
                            pop: false,
                          } as unknown as WorkspaceGitActionParams1);
                        }}
                        className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-40"
                      >
                        <Archive size={12} />
                        <span>暂存 (Stash)</span>
                      </button>
                      <button
                        type="button"
                        disabled={Boolean(gitBusy)}
                        onClick={() => {
                          setGitMoreOpen(false);
                          void runGit("恢复暂存 Pop Stash", {
                            action: "stash",
                            pop: true,
                          } as unknown as WorkspaceGitActionParams1);
                        }}
                        className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-[var(--bg-hover)] disabled:opacity-40"
                      >
                        <ArchiveRestore size={12} />
                        <span>恢复 (Pop)</span>
                      </button>
                    </div>
                  )}
                </div>
              )}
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
          className="flex flex-wrap items-center gap-1.5 border-b px-3 py-1.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <span style={{ color: "var(--text-muted)" }}>新分支名:</span>
          <input
            autoFocus
            value={newBranchName}
            onChange={(e) => setNewBranchName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing && newBranchName.trim()) {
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
            className="mono min-w-0 flex-1 rounded border px-2 py-0.5 text-xs"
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
          className={`min-h-0 flex-1 overflow-hidden ${fullScreen ? "flex flex-col lg:grid lg:grid-cols-[340px_minmax(0,1fr)]" : "flex flex-col"}`}
        >
          {/* Left column: Stage / Unstage / Commit / Log */}
          <div
            className={`min-h-0 space-y-3 overflow-y-auto p-3 ${fullScreen ? "max-h-[42%] border-b lg:max-h-none lg:border-b-0 lg:border-r" : "max-h-[46%] border-b"}`}
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
          >
            {/* Commit composer */}
            {gitStatus?.is_repo && (
              <div className="space-y-1.5">
                {stagedOutsideWorkspace.length > 0 && (
                  <div
                    className="space-y-1 rounded-md border p-2 text-[11px]"
                    style={{
                      borderColor: "var(--warn)",
                      background: "var(--warn-soft)",
                      color: "var(--text-primary)",
                    }}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex min-w-0 items-start gap-1.5">
                        <AlertTriangle
                          size={13}
                          className="mt-0.5 shrink-0"
                          style={{ color: "var(--warn)" }}
                        />
                        <span className="font-medium">
                          当前工作区外另有 {stagedOutsideWorkspace.length} 个已暂存文件将随本次 Commit 一并提交
                        </span>
                      </div>
                      {stagedOutsideWorkspace.length > 3 && (
                        <button
                          type="button"
                          onClick={() => setOutsideStagedExpanded((v) => !v)}
                          className="shrink-0 text-[10px] hover:underline"
                          style={{ color: "var(--accent)" }}
                        >
                          {outsideStagedExpanded
                            ? "收起"
                            : `展开全部 (${stagedOutsideWorkspace.length})`}
                        </button>
                      )}
                    </div>
                    <ul
                      className="mono space-y-0.5 pl-5 text-[10px]"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      {(outsideStagedExpanded
                        ? stagedOutsideWorkspace
                        : stagedOutsideWorkspace.slice(0, 3)
                      ).map((p) => (
                        <li key={p} className="truncate" title={p}>
                          {p}
                        </li>
                      ))}
                      {!outsideStagedExpanded && stagedOutsideWorkspace.length > 3 && (
                        <li style={{ color: "var(--text-muted)" }}>
                          … 其余 {stagedOutsideWorkspace.length - 3} 个文件
                        </li>
                      )}
                    </ul>
                  </div>
                )}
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
                    disabled={
                      Boolean(gitBusy) ||
                      !commitMsg.trim() ||
                      (!commitAmend && totalStagedCount === 0)
                    }
                    onClick={() => void handleCommit(false)}
                    className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium disabled:opacity-40"
                    style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                    title={
                      !commitAmend && totalStagedCount === 0
                        ? "请先暂存至少一个文件或勾选 Amend"
                        : commitAmend
                          ? "修正最近一次提交 (git commit --amend)"
                          : stagedOutsideWorkspace.length > 0
                            ? `提交全部 ${totalStagedCount} 个已暂存文件（含工作区外 ${stagedOutsideWorkspace.length} 个）`
                            : "提交已暂存更改"
                    }
                  >
                    <GitCommitHorizontal size={12} />
                    <span>{commitAmend ? "Amend" : `Commit (${totalStagedCount})`}</span>
                  </button>
                  <button
                    type="button"
                    disabled={
                      Boolean(gitBusy) ||
                      !commitMsg.trim() ||
                      (!commitAmend && totalStagedCount === 0)
                    }
                    onClick={() => void handleCommit(true)}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                    style={{ borderColor: "var(--signal)", color: "var(--signal)" }}
                    title={
                      !commitAmend && totalStagedCount === 0
                        ? "请先暂存至少一个文件或勾选 Amend"
                        : commitAmend
                          ? "修正最近一次提交并推送"
                          : stagedOutsideWorkspace.length > 0
                            ? `提交全部 ${totalStagedCount} 个已暂存文件（含工作区外 ${stagedOutsideWorkspace.length} 个）并推送`
                            : "提交已暂存更改并推送"
                    }
                  >
                    <ArrowUpFromLine size={11} />
                    <span>
                      {commitAmend
                        ? "Amend & Push"
                        : stagedOutsideWorkspace.length > 0
                          ? `Commit (${totalStagedCount}) & Push`
                          : "Commit & Push"}
                    </span>
                  </button>
                  <label
                    className="inline-flex cursor-pointer select-none items-center gap-1 text-[11px]"
                    style={{ color: commitAmend ? "var(--accent)" : "var(--text-secondary)" }}
                    title="修正最近一次提交 (--amend)"
                  >
                    <input
                      type="checkbox"
                      checked={commitAmend}
                      onChange={(e) => setCommitAmend(e.target.checked)}
                    />
                    <span>Amend</span>
                  </label>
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
                        setUntrackedPreviewPath(null);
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
                      className="rounded p-1.5 hover:bg-[var(--bg-elevated)] sm:p-0.5"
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
                        setUntrackedPreviewPath(null);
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
                      className="rounded p-1.5 hover:bg-[var(--bg-elevated)] sm:p-0.5"
                      title="暂存此文件 (Stage)"
                    >
                      <Plus size={11} />
                    </button>
                    {confirmDiscardPath === entry.path ? (
                      <span className="inline-flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          disabled={Boolean(gitBusy)}
                          onClick={() => {
                            setConfirmDiscardPath(null);
                            void runGit(`放弃改动 ${entry.path}`, {
                              action: "discard",
                              path: entry.path,
                            });
                          }}
                          className="rounded px-2 py-1 text-[10px] font-medium sm:px-1.5 sm:py-0.5"
                          style={{ background: "var(--danger)", color: "var(--text-inverse)" }}
                        >
                          确认丢弃?
                        </button>
                        <button
                          type="button"
                          onClick={() => setConfirmDiscardPath(null)}
                          className="rounded px-1.5 py-1 text-[10px] hover:bg-[var(--bg-elevated)] sm:px-1 sm:py-0.5"
                          style={{ color: "var(--text-muted)" }}
                        >
                          取消
                        </button>
                      </span>
                    ) : (
                      <button
                        type="button"
                        disabled={Boolean(gitBusy)}
                        onClick={() => setConfirmDiscardPath(entry.path)}
                        className="rounded p-1.5 hover:bg-[var(--danger-soft)] sm:p-0.5"
                        style={{ color: "var(--danger)" }}
                        title="放弃未暂存更改 (git checkout --)"
                      >
                        <RotateCcw size={11} />
                      </button>
                    )}
                  </div>
                ))}
                {untracked.map((path) => (
                  <div
                    key={`untracked-${path}`}
                    className="group flex items-center gap-1.5 rounded px-1.5 py-1 hover:bg-[var(--bg-hover)]"
                    style={{
                      background:
                        untrackedPreviewPath === path ? "var(--bg-active)" : "transparent",
                    }}
                  >
                    <span className="mono w-3 text-center font-semibold" style={{ color: "var(--accent)" }}>
                      ?
                    </span>
                    <button
                      type="button"
                      onClick={() => setUntrackedPreviewPath(path)}
                      className="mono min-w-0 flex-1 truncate text-left text-[11px]"
                      title="点击在右侧预览此未跟踪文件内容"
                    >
                      {path}
                    </button>
                    <button
                      type="button"
                      onClick={() => openWorkspaceFile({ workspace, path, mode: "source" })}
                      className="rounded p-0.5 opacity-70 hover:bg-[var(--bg-elevated)] hover:opacity-100"
                      title="在文件工作台打开"
                    >
                      <ExternalLink size={10} />
                    </button>
                    <button
                      type="button"
                      disabled={Boolean(gitBusy)}
                      onClick={() =>
                        void runGit(`暂存 ${path}`, { action: "stage", paths: [path], all: false })
                      }
                      className="rounded p-1.5 hover:bg-[var(--bg-elevated)] sm:p-0.5"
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
                        setUntrackedPreviewPath(null);
                        setSelectedPath(null);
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
                  onClick={() => {
                    setUntrackedPreviewPath(null);
                    setScope(id);
                  }}
                  className="rounded border px-2 py-0.5"
                  style={{
                    borderColor: !untrackedPreviewPath && scope === id ? "var(--accent)" : "var(--border-subtle)",
                    background: !untrackedPreviewPath && scope === id ? "var(--accent-soft)" : "transparent",
                    color: !untrackedPreviewPath && scope === id ? "var(--accent)" : "var(--text-secondary)",
                  }}
                >
                  {label}
                </button>
              ))}
              {scope === "commit" && (
                <input
                  value={commitRev}
                  onChange={(e) => {
                    setUntrackedPreviewPath(null);
                    setCommitRev(e.target.value);
                  }}
                  placeholder="commit SHA 或 HEAD~1..."
                  className="mono flex-1 rounded border px-2 py-0.5 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
              )}
            </div>

            {untrackedPreviewPath ? (
              <>
                <div
                  className="flex flex-wrap items-center justify-between gap-2 rounded border px-2.5 py-1.5 text-[11px]"
                  style={{ borderColor: "var(--accent)", background: "var(--accent-soft)" }}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span className="mono font-semibold" style={{ color: "var(--accent)" }}>
                      ? 未跟踪新文件
                    </span>
                    <span className="mono truncate font-medium">{untrackedPreviewPath}</span>
                  </div>
                  <div className="flex shrink-0 items-center gap-1.5">
                    <button
                      type="button"
                      disabled={Boolean(gitBusy)}
                      onClick={() => {
                        const target = untrackedPreviewPath;
                        void runGit(`暂存 ${target}`, {
                          action: "stage",
                          paths: [target],
                          all: false,
                        }).then((ok) => {
                          if (ok) {
                            setUntrackedPreviewPath(null);
                            setScope("staged");
                            setSelectedPath(target);
                          }
                        });
                      }}
                      className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-default)", background: "var(--bg-surface)" }}
                    >
                      <Plus size={11} />
                      <span>暂存</span>
                    </button>
                    <button
                      type="button"
                      onClick={() =>
                        openWorkspaceFile({
                          workspace,
                          path: untrackedPreviewPath,
                          mode: "source",
                        })
                      }
                      className="inline-flex items-center gap-1 rounded border px-2 py-0.5 hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-default)", background: "var(--bg-surface)" }}
                    >
                      <ExternalLink size={11} />
                      <span>打开文件工作台</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setUntrackedPreviewPath(null)}
                      className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                      title="关闭预览"
                    >
                      <X size={12} />
                    </button>
                  </div>
                </div>
                <div
                  className="min-h-0 flex-1 overflow-hidden"
                  data-commentable-message="diff"
                  data-comment-context={untrackedPreviewPath || "diff"}
                >
                  {untrackedFetching ? (
                    <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                      读取新文件内容中...
                    </div>
                  ) : untrackedPreview?.binary ? (
                    <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                      二进制文件，无法以文本 Diff 预览，请点击右上角「打开文件工作台」查看。
                    </div>
                  ) : untrackedPreview ? (
                    <DiffViewer
                      key={`untracked-${untrackedPreviewPath}`}
                      diff={untrackedPreview.diff}
                      title={untrackedPreviewPath}
                      maxHeight="100%"
                      defaultView="unified"
                    />
                  ) : (
                    <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                      无法读取文件内容。
                    </div>
                  )}
                </div>
              </>
            ) : files.length === 0 ? (
              <div className="flex flex-1 items-center justify-center text-center" style={{ color: "var(--text-muted)" }}>
                {scope === "commit" && !commitRev.trim()
                  ? "选择左侧历史提交或输入 commit SHA 查看补丁。"
                  : "当前范围内没有文本改动。"}
              </div>
            ) : (
              <>
                <div className="flex max-h-24 flex-wrap gap-1 overflow-y-auto">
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

                <div
                  className="min-h-0 flex-1 overflow-hidden"
                  data-commentable-message="diff"
                  data-comment-context={activePath || "diff"}
                >
                  {fileDiffRes?.diff ? (
                    <DiffViewer
                      key={`${activePath}-${defaultDiffView}`}
                      diff={fileDiffRes.diff}
                      title={activePath ?? undefined}
                      maxHeight="100%"
                      defaultView={defaultDiffView}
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
        <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-hidden p-3">
          <div className="flex flex-wrap items-center gap-1.5">
            {!manualTurnInput && availableTurns.length > 0 ? (
              <>
                <select
                  value={fromTurn}
                  onChange={(e) => setFromTurn(e.target.value)}
                  className="mono min-w-[160px] flex-1 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                  title="选择起始回合 (from_turn)"
                >
                  <option value="">选择起始回合...</option>
                  {availableTurns.map((t) => (
                    <option key={t.turn_id} value={t.turn_id}>
                      {t.label}
                    </option>
                  ))}
                </select>
                <select
                  value={toTurn}
                  onChange={(e) => setToTurn(e.target.value)}
                  className="mono min-w-[160px] flex-1 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                  title="选择结束回合 (to_turn，留空表示单回合)"
                >
                  <option value="">结束回合（同起始）</option>
                  {availableTurns.map((t) => (
                    <option key={t.turn_id} value={t.turn_id}>
                      {t.label}
                    </option>
                  ))}
                </select>
                {availableTurns.length > 1 && (
                  <button
                    type="button"
                    onClick={() => {
                      setFromTurn(availableTurns[0].turn_id);
                      setToTurn(availableTurns[availableTurns.length - 1].turn_id);
                    }}
                    className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                    title="选中会话从首个回合到最新回合的全部净变动"
                  >
                    全部回合
                  </button>
                )}
              </>
            ) : (
              <>
                <input
                  value={fromTurn}
                  onChange={(e) => setFromTurn(e.target.value)}
                  placeholder="起始 turn_id（必填）"
                  className="mono min-w-[140px] flex-1 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
                <input
                  value={toTurn}
                  onChange={(e) => setToTurn(e.target.value)}
                  placeholder="结束 turn_id（可选）"
                  className="mono min-w-[140px] flex-1 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
              </>
            )}
            {availableTurns.length > 0 && (
              <button
                type="button"
                onClick={() => setManualTurnInput((v) => !v)}
                className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
              >
                {manualTurnInput ? "下拉选择" : "手动输入"}
              </button>
            )}
          </div>

          {turnFiles.length > 0 && (
            <div className="flex max-h-24 flex-wrap items-center gap-1 overflow-y-auto">
              <button
                type="button"
                onClick={() => setSelectedTurnFile(null)}
                className="rounded border px-2 py-0.5 text-[11px]"
                style={{
                  borderColor: selectedTurnFile === null ? "var(--signal)" : "var(--border-subtle)",
                  background: selectedTurnFile === null ? "var(--signal-soft)" : "var(--bg-surface)",
                  color: selectedTurnFile === null ? "var(--signal)" : "var(--text-secondary)",
                }}
              >
                全部文件 ({turnFiles.length})
              </button>
              {turnFiles.map((f) => {
                const act = selectedTurnFile === f.path;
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
                      onClick={() => setSelectedTurnFile(f.path)}
                      className="mono max-w-[200px] truncate"
                    >
                      {f.path}
                    </button>
                    {f.binary ? (
                      <span className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                        bin
                      </span>
                    ) : (
                      <span className="mono tabular text-[10px]">
                        <span style={{ color: "var(--ok)" }}>+{f.added ?? 0}</span>{" "}
                        <span style={{ color: "var(--danger)" }}>-{f.removed ?? 0}</span>
                      </span>
                    )}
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
          )}

          {sessionId && turnDiff?.review_version != null && (
            <section className="border-b border-[var(--border)] px-3 py-2 text-xs">
              <div className="max-h-32 overflow-auto">
                {turnDiff.reviews?.map(({ note, actor }, index) => (
                  <p key={index} className="whitespace-pre-wrap break-words pb-1">
                    <strong>{actor.bot_id ? `Bot ${actor.bot_id}` : actor.user ?? actor.device ?? actor.session ?? actor.role}</strong> · {note}
                  </p>
                ))}
              </div>
              <form
                key={`${sessionId}/${turnDiff.review_version}`}
                className="flex items-center gap-2"
                onSubmit={async (event) => {
                  event.preventDefault();
                  const form = event.currentTarget;
                  const note = String(new FormData(form).get("note") ?? "").trim();
                  if (!note || sendingReview || turnDiff.review_version == null) return;
                  setSendingReview(true);
                  try {
                    await rpc.call("session/review", {
                      session_id: sessionId, turn_id: fromTurn.trim(), version: turnDiff.review_version, note,
                    });
                    form.reset();
                    await refetchTurn();
                  } catch (error) {
                    pushToast("warn", error instanceof Error ? error.message : String(error));
                  } finally {
                    setSendingReview(false);
                  }
                }}
              >
                <input name="note" aria-label="回合审阅意见" placeholder="对这个回合的改动留下意见" required
                  disabled={sendingReview} className="min-w-0 flex-1 rounded border border-[var(--border)] bg-transparent p-2" />
                <button type="submit" disabled={sendingReview} className="btn btn-sm">提交审阅</button>
              </form>
            </section>
          )}

          <div
            className="min-h-0 flex-1 overflow-hidden"
            data-commentable-message="diff"
            data-comment-context={
              selectedTurnFile || (fromTurn ? `turn:${fromTurn.slice(0, 8)}` : "diff")
            }
          >
            {turnFetching ? (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                加载回合 Diff 中...
              </div>
            ) : turnDiff && turnFiles.length > 0 ? (
              <DiffViewer
                key={`turn-${fromTurn}-${toTurn}-${selectedTurnFile ?? "all"}-${defaultDiffView}`}
                diff={renderedTurnDiff}
                title={
                  selectedTurnFile ??
                  `turn ${fromTurn.slice(0, 8)}${toTurn ? `..${toTurn.slice(0, 8)}` : ""} (${turnFiles.length} 文件)`
                }
                maxHeight="100%"
                defaultView={defaultDiffView}
              />
            ) : turnDiff ? (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                所选回合范围内没有记录到文件变动。
              </div>
            ) : (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                {availableTurns.length > 0
                  ? "请选择起始回合查看区间净变动。"
                  : "当前会话暂无可选回合，也可手动输入 turn_id 查询。"}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
export default DiffPanel;
