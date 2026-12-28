import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  ExternalLink,
  GitMerge,
  GitPullRequest,
  Loader2,
  MessageSquare,
  RefreshCw,
  Wrench,
} from "lucide-react";
import { rpc, useConnection } from "../../rpc/connection";
import type { PrCheckInfo, PrReviewComment } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { fileWorkspaceKey, hasUnsavedFileEditsForWorkspace } from "../files/fileWorkbenchCache";

export interface PrStatusCardProps {
  sessionId: string;
  workspace: string;
  branch?: string;
  baseBranch?: string;
  ahead?: number;
  isWorktree?: boolean;
  fallbackCompareUrl?: string | null;
  onWorktreeRemoved?: () => void;
}

type CheckBucket = "pass" | "fail" | "pending";

const PASS_CHECK_STATES = new Set(["SUCCESS", "NEUTRAL", "SKIPPED", "PASS"]);
const FAIL_CHECK_STATES = new Set([
  "FAILURE",
  "ERROR",
  "CANCELLED",
  "TIMED_OUT",
  "ACTION_REQUIRED",
  "STARTUP_FAILURE",
  "STALE",
  "FAIL",
]);

function classifyCheck(check: PrCheckInfo): CheckBucket {
  const c = (check.conclusion ?? "").trim().toUpperCase();
  if (PASS_CHECK_STATES.has(c)) return "pass";
  if (FAIL_CHECK_STATES.has(c)) return "fail";

  const s = (check.state ?? "").trim().toUpperCase();
  if (PASS_CHECK_STATES.has(s)) return "pass";
  if (FAIL_CHECK_STATES.has(s)) return "fail";

  return "pending";
}

function formatReviewDecision(decision: string | null | undefined): {
  label: string;
  color: string;
  bg: string;
} | null {
  if (!decision) return null;
  switch (decision.toUpperCase()) {
    case "APPROVED":
      return { label: "已通过 Review", color: "var(--ok)", bg: "var(--ok-soft)" };
    case "CHANGES_REQUESTED":
      return { label: "需要修改", color: "var(--danger)", bg: "var(--danger-soft)" };
    case "REVIEW_REQUIRED":
      return { label: "待 Review", color: "var(--warn)", bg: "var(--warn-soft)" };
    default:
      return { label: decision, color: "var(--text-secondary)", bg: "var(--bg-elevated)" };
  }
}

export const PrStatusCard: React.FC<PrStatusCardProps> = ({
  sessionId,
  workspace,
  branch,
  baseBranch,
  ahead,
  isWorktree = false,
  fallbackCompareUrl,
  onWorktreeRemoved,
}) => {
  const host = useConnection().key;
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);

  const [draftPr, setDraftPr] = useState(false);
  const [checksOpen, setChecksOpen] = useState(false);
  const [commentsOpen, setCommentsOpen] = useState(false);
  const [confirmMerge, setConfirmMerge] = useState(false);
  const [busyAction, setBusyAction] = useState<"create" | "failed_logs" | "merge" | null>(null);

  const {
    data: prStatus,
    isLoading,
    isFetching,
    refetch,
  } = useQuery({
    queryKey: ["workspace-pr-status", workspace, branch ?? ""],
    queryFn: () =>
      rpc.call("workspace/prStatus", {
        workspace,
        branch: branch || undefined,
      }),
    enabled: Boolean(workspace),
    staleTime: 30_000,
    retry: false,
  });

  const pr = prStatus?.pr ?? null;
  const checks = pr?.checks ?? [];
  const reviewComments: PrReviewComment[] = pr?.review_comments ?? [];

  const checkStats = useMemo(() => {
    let pass = 0;
    let pending = 0;
    let fail = 0;
    const failedList: PrCheckInfo[] = [];
    for (const chk of checks) {
      const bucket = classifyCheck(chk);
      if (bucket === "pass") pass += 1;
      else if (bucket === "fail") {
        fail += 1;
        failedList.push(chk);
      } else pending += 1;
    }
    return { pass, pending, fail, failedList };
  }, [checks]);

  const effectiveAhead = ahead ?? 0;

  if (isLoading && !prStatus) {
    return (
      <div
        className="flex items-center gap-1.5 rounded border px-2 py-1.5 text-[11px]"
        style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
      >
        <Loader2 size={11} className="animate-spin" />
        <span>正在检查 PR 与 CI 状态...</span>
      </div>
    );
  }

  // Smooth degradation when `gh` CLI is unavailable
  if (prStatus && prStatus.gh_available === false) {
    if (!fallbackCompareUrl) return null;
    return (
      <a
        href={fallbackCompareUrl}
        target="_blank"
        rel="noreferrer"
        className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
        style={{
          borderColor: "var(--accent-border)",
          background: "var(--accent-soft)",
          color: "var(--accent)",
        }}
      >
        <ExternalLink size={11} />
        <span>在 GitHub 开 PR</span>
      </a>
    );
  }

  if (!prStatus) {
    if (!fallbackCompareUrl) return null;
    return (
      <a
        href={fallbackCompareUrl}
        target="_blank"
        rel="noreferrer"
        className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
        style={{
          borderColor: "var(--accent-border)",
          background: "var(--accent-soft)",
          color: "var(--accent)",
        }}
      >
        <ExternalLink size={11} />
        <span>在 GitHub 开 PR</span>
      </a>
    );
  }

  const handleCreatePr = async () => {
    if (busyAction) return;
    setBusyAction("create");
    try {
      const normalizedBaseBranch = baseBranch?.trim();
      const safeBaseBranch =
        normalizedBaseBranch && !/^[0-9a-f]{40}$/i.test(normalizedBaseBranch)
          ? normalizedBaseBranch
          : undefined;
      const res = await rpc.call("workspace/prAction", {
        workspace,
        session_id: sessionId,
        action: "create",
        draft: draftPr,
        base: safeBaseBranch,
      });
      if (!res.ok) {
        pushToast("error", res.message || "创建 PR 失败");
      } else {
        pushToast("ok", res.message || "已推送并创建 PR");
      }
      await refetch();
      void queryClient.invalidateQueries({ queryKey: ["workspace-git-status", workspace] });
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(null);
    }
  };

  const handleAttachFailedLogs = async () => {
    if (!pr || busyAction) return;
    setBusyAction("failed_logs");
    try {
      const res = await rpc.call("workspace/prAction", {
        workspace,
        session_id: sessionId,
        action: "failed_logs",
      });
      if (!res.ok) {
        pushToast("error", res.message || "获取失败日志失败");
        return;
      }
      const failedNames = checkStats.failedList.map((c) => c.name).join("、");
      const rawLogs = (res.logs ?? "").trim();
      const promptText = [
        `PR #${pr.number}${pr.title ? `（${pr.title}）` : ""} 的 CI 检查失败${failedNames ? `：${failedNames}` : ""}。`,
        "请分析以下失败日志，定位原因并直接修复代码，修复后运行相关检查验证：",
        "",
        "```",
        rawLogs || res.message || "（未能获取到详细日志输出，请检查 CI 状态或复现命令）",
        "```",
      ].join("\n");
      const st = useAppStore.getState();
      st.enqueueComposerAttach({ sessionId, text: promptText });
      st.selectSession(sessionId);
      st.setViewMode("chat");
      pushToast("ok", "已将 CI 失败日志附入输入框");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(null);
    }
  };

  const handleAttachReviewComments = () => {
    if (!pr || reviewComments.length === 0) return;
    const formatted = reviewComments
      .map((c, idx) => {
        const stateTag = c.state ? `[${c.state}] ` : "";
        const author = c.author ? `@${c.author}` : "Reviewer";
        return `${idx + 1}. ${stateTag}(${author}):\n${c.body.trim()}`;
      })
      .join("\n\n");
    const promptText = [
      `请处理 PR #${pr.number}${pr.title ? `（${pr.title}）` : ""} 的以下 Review 意见，逐条评估并修改代码：`,
      "",
      formatted,
    ].join("\n");
    const st = useAppStore.getState();
    st.enqueueComposerAttach({ sessionId, text: promptText });
    st.selectSession(sessionId);
    st.setViewMode("chat");
    pushToast("ok", "已将 Review 意见附入输入框");
  };

  const handleMergePr = async () => {
    if (!pr || busyAction) return;
    let removeWorktreeAfterMerge = isWorktree;
    if (removeWorktreeAfterMerge && hasUnsavedFileEditsForWorkspace(fileWorkspaceKey(host, workspace))) {
      const keepWorktree = window.confirm(
        "该 Worktree 目录下仍有未保存的文件编辑。点「确定」仅合并 PR 并保留 Worktree 目录，点「取消」返回先保存。",
      );
      if (!keepWorktree) {
        return;
      }
      removeWorktreeAfterMerge = false;
    }
    setBusyAction("merge");
    try {
      const res = await rpc.call("workspace/prAction", {
        workspace,
        session_id: sessionId,
        action: "merge",
        merge_method: "squash",
        delete_branch: true,
        remove_worktree: removeWorktreeAfterMerge,
      });
      if (!res.ok) {
        pushToast("error", res.message || "合并 PR 失败");
        return;
      }
      setConfirmMerge(false);
      pushToast(
        "ok",
        res.message ||
          (removeWorktreeAfterMerge && res.worktree_removed
            ? `PR #${pr.number} 已合并并清理 Worktree`
            : `PR #${pr.number} 已合并`),
      );
      await Promise.all([
        refetch(),
        queryClient.invalidateQueries({ queryKey: ["worktree", sessionId] }),
        queryClient.invalidateQueries({ queryKey: ["session-show", sessionId] }),
        queryClient.invalidateQueries({ queryKey: ["sessions"] }),
        queryClient.invalidateQueries({ queryKey: ["workspaces"] }),
        queryClient.invalidateQueries({ queryKey: ["workspace-git-status", workspace] }),
      ]);
      if (res.worktree_removed) {
        onWorktreeRemoved?.();
      }
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(null);
    }
  };

  // No PR yet
  if (!pr) {
    const prError = prStatus.error?.trim();
    return (
      <div
        className="space-y-2 rounded-md border p-2"
        style={{
          borderColor: prError ? "var(--danger)" : "var(--border-subtle)",
          background: "var(--bg-surface)",
        }}
      >
        <div className="flex items-center justify-between gap-2">
          <span className="inline-flex items-center gap-1.5 text-[11px] font-medium">
            <GitPullRequest size={12} style={{ color: "var(--text-secondary)" }} />
            <span>GitHub PR</span>
          </span>
          <button
            type="button"
            disabled={isFetching}
            onClick={() => void refetch()}
            className="rounded p-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-50"
            style={{ color: "var(--text-muted)" }}
            title="刷新 PR 状态"
          >
            <RefreshCw size={11} className={isFetching ? "animate-spin" : ""} />
          </button>
        </div>

        {prError ? (
          <div
            className="flex items-start justify-between gap-2 rounded border p-1.5 text-[11px]"
            style={{
              borderColor: "var(--danger)",
              background: "var(--danger-soft)",
              color: "var(--danger)",
            }}
          >
            <div className="flex min-w-0 items-start gap-1.5">
              <AlertCircle size={12} className="mt-0.5 shrink-0" />
              <div className="min-w-0 break-words">
                <div className="font-medium">查询 PR 状态失败</div>
                <div className="mt-0.5 text-[10px] opacity-90">{prError}</div>
              </div>
            </div>
            <button
              type="button"
              disabled={isFetching}
              onClick={() => void refetch()}
              className="inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{
                borderColor: "var(--danger)",
                background: "var(--bg-surface)",
                color: "var(--danger)",
              }}
            >
              <RefreshCw size={10} className={isFetching ? "animate-spin" : ""} />
              <span>刷新</span>
            </button>
          </div>
        ) : effectiveAhead > 0 ? (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <label className="inline-flex cursor-pointer items-center gap-1.5 text-[11px]">
              <input
                type="checkbox"
                checked={draftPr}
                onChange={(e) => setDraftPr(e.target.checked)}
                className="h-3.5 w-3.5 accent-[var(--accent)]"
              />
              <span style={{ color: "var(--text-secondary)" }}>Draft 草稿</span>
            </label>
            <button
              type="button"
              disabled={busyAction !== null}
              onClick={() => void handleCreatePr()}
              className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{
                borderColor: "var(--accent-border)",
                background: "var(--accent-soft)",
                color: "var(--accent)",
              }}
            >
              {busyAction === "create" ? (
                <Loader2 size={11} className="animate-spin" />
              ) : (
                <GitPullRequest size={11} />
              )}
              <span>推送并创建 PR</span>
            </button>
          </div>
        ) : (
          <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
            当前分支暂无关联 PR（{branch || "HEAD"}）
          </div>
        )}
      </div>
    );
  }

  const rawState = (pr.state || "OPEN").toUpperCase();
  const displayState = pr.is_draft && rawState === "OPEN" ? "DRAFT" : rawState;
  const stateStyle =
    displayState === "MERGED"
      ? { color: "var(--accent)", bg: "var(--accent-soft)" }
      : displayState === "OPEN"
        ? { color: "var(--ok)", bg: "var(--ok-soft)" }
        : displayState === "DRAFT"
          ? { color: "var(--text-secondary)", bg: "var(--bg-elevated)" }
          : { color: "var(--danger)", bg: "var(--danger-soft)" };
  const reviewBadge = formatReviewDecision(pr.review_decision);
  const canMerge = rawState === "OPEN" && !pr.is_draft;

  return (
    <div
      className="space-y-2 rounded-md border p-2"
      style={{
        borderColor: checkStats.fail > 0 ? "var(--danger)" : "var(--border-subtle)",
        background: "var(--bg-surface)",
      }}
    >
      {/* Header row */}
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0 flex-1 space-y-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <a
              href={pr.url}
              target="_blank"
              rel="noreferrer"
              className="mono inline-flex items-center gap-1 font-semibold hover:underline"
              style={{ color: "var(--accent)" }}
            >
              <GitPullRequest size={12} />
              <span>#{pr.number}</span>
              <ExternalLink size={10} />
            </a>
            <span
              className="rounded px-1.5 py-0.2 text-[10px] font-semibold"
              style={{ background: stateStyle.bg, color: stateStyle.color }}
            >
              {displayState}
            </span>
            {reviewBadge && (
              <span
                className="rounded px-1.5 py-0.2 text-[10px]"
                style={{ background: reviewBadge.bg, color: reviewBadge.color }}
              >
                {reviewBadge.label}
              </span>
            )}
          </div>
          {pr.title && (
            <div className="break-words text-[11px] font-medium" style={{ color: "var(--text-primary)" }}>
              {pr.title}
            </div>
          )}
        </div>
        <button
          type="button"
          disabled={isFetching}
          onClick={() => void refetch()}
          className="shrink-0 rounded p-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-50"
          style={{ color: "var(--text-muted)" }}
          title="刷新 PR 状态"
        >
          <RefreshCw size={11} className={isFetching ? "animate-spin" : ""} />
        </button>
      </div>

      {/* CI Checks summary & expandable list */}
      {checks.length > 0 && (
        <div className="space-y-1.5 border-t pt-1.5" style={{ borderColor: "var(--border-subtle)" }}>
          <button
            type="button"
            onClick={() => setChecksOpen((v) => !v)}
            className="flex w-full items-center justify-between gap-2 text-left text-[11px] hover:opacity-85"
          >
            <span className="inline-flex items-center gap-1 font-medium">
              {checksOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
              <span>CI Checks ({checks.length})</span>
            </span>
            <span className="tabular flex items-center gap-1.5 text-[10px]">
              {checkStats.pass > 0 && (
                <span className="inline-flex items-center gap-0.5" style={{ color: "var(--ok)" }}>
                  <CheckCircle2 size={10} />
                  {checkStats.pass}
                </span>
              )}
              {checkStats.pending > 0 && (
                <span className="inline-flex items-center gap-0.5" style={{ color: "var(--warn)" }}>
                  <Clock size={10} />
                  {checkStats.pending}
                </span>
              )}
              {checkStats.fail > 0 && (
                <span className="inline-flex items-center gap-0.5 font-semibold" style={{ color: "var(--danger)" }}>
                  <AlertCircle size={10} />
                  {checkStats.fail}
                </span>
              )}
            </span>
          </button>

          {checksOpen && (
            <div className="max-h-36 space-y-1 overflow-y-auto pl-1">
              {checks.map((chk, idx) => {
                const bucket = classifyCheck(chk);
                const color =
                  bucket === "pass"
                    ? "var(--ok)"
                    : bucket === "fail"
                      ? "var(--danger)"
                      : "var(--warn)";
                return (
                  <div
                    key={`${chk.name}-${idx}`}
                    className="flex items-center justify-between gap-2 rounded px-1.5 py-0.5 text-[10px]"
                    style={{ background: "var(--bg-canvas)" }}
                  >
                    <span className="flex min-w-0 items-center gap-1.5">
                      {bucket === "pass" ? (
                        <CheckCircle2 size={10} className="shrink-0" style={{ color }} />
                      ) : bucket === "fail" ? (
                        <AlertCircle size={10} className="shrink-0" style={{ color }} />
                      ) : (
                        <Clock size={10} className="shrink-0" style={{ color }} />
                      )}
                      <span
                        className="truncate"
                        title={chk.workflow ? `${chk.workflow} / ${chk.name}` : chk.name}
                      >
                        {chk.workflow ? `${chk.workflow} · ${chk.name}` : chk.name}
                      </span>
                    </span>
                    <span className="flex shrink-0 items-center gap-1">
                      <span className="mono" style={{ color }}>
                        {chk.conclusion || chk.state}
                      </span>
                      {chk.url && (
                        <a
                          href={chk.url}
                          target="_blank"
                          rel="noreferrer"
                          className="hover:opacity-80"
                          style={{ color: "var(--text-muted)" }}
                          title="查看详情"
                        >
                          <ExternalLink size={9} />
                        </a>
                      )}
                    </span>
                  </div>
                );
              })}
            </div>
          )}

          {checkStats.fail > 0 && (
            <button
              type="button"
              disabled={busyAction !== null}
              onClick={() => void handleAttachFailedLogs()}
              className="flex w-full items-center justify-center gap-1.5 rounded border px-2 py-1 text-[11px] font-medium hover:opacity-90 disabled:opacity-50"
              style={{
                borderColor: "var(--danger)",
                background: "var(--danger-soft)",
                color: "var(--danger)",
              }}
            >
              {busyAction === "failed_logs" ? (
                <Loader2 size={12} className="animate-spin" />
              ) : (
                <Wrench size={12} />
              )}
              <span>拉取失败日志让 Agent 修</span>
            </button>
          )}
        </div>
      )}

      {/* Review comments */}
      {reviewComments.length > 0 && (
        <div className="space-y-1.5 border-t pt-1.5" style={{ borderColor: "var(--border-subtle)" }}>
          <div className="flex items-center justify-between gap-2">
            <button
              type="button"
              onClick={() => setCommentsOpen((v) => !v)}
              className="inline-flex items-center gap-1 text-[11px] font-medium hover:opacity-85"
            >
              {commentsOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
              <MessageSquare size={11} style={{ color: "var(--accent)" }} />
              <span>Review 评论 ({reviewComments.length})</span>
            </button>
            <button
              type="button"
              onClick={handleAttachReviewComments}
              className="rounded border px-1.5 py-0.5 text-[10px] font-medium hover:bg-[var(--bg-hover)]"
              style={{
                borderColor: "var(--accent-border)",
                background: "var(--accent-soft)",
                color: "var(--accent)",
              }}
            >
              发给 Agent 处理 Review
            </button>
          </div>
          {commentsOpen && (
            <div className="max-h-40 space-y-1.5 overflow-y-auto pl-1">
              {reviewComments.map((c, idx) => (
                <div
                  key={`${c.author}-${c.created_at ?? idx}-${idx}`}
                  className="space-y-0.5 rounded border p-1.5 text-[10px]"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                >
                  <div className="flex items-center justify-between gap-2" style={{ color: "var(--text-muted)" }}>
                    <span className="font-medium" style={{ color: "var(--text-secondary)" }}>
                      {c.author || "Reviewer"}
                    </span>
                    {(c.state || c.created_at) && (
                      <span className="mono truncate">
                        {c.state ?? ""}
                        {c.state && c.created_at ? " · " : ""}
                        {c.created_at ?? ""}
                      </span>
                    )}
                  </div>
                  <div className="whitespace-pre-wrap break-words" style={{ color: "var(--text-primary)" }}>
                    {c.body}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* Merge PR (+ optional worktree cleanup) */}
      {canMerge && (
        <div className="flex flex-wrap items-center gap-1.5 border-t pt-1.5" style={{ borderColor: "var(--border-subtle)" }}>
          {confirmMerge ? (
            <>
              <button
                type="button"
                disabled={busyAction !== null}
                onClick={() => void handleMergePr()}
                className="inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] font-medium disabled:opacity-50"
                style={{ background: "var(--ok)", color: "var(--text-inverse)" }}
              >
                {busyAction === "merge" ? (
                  <Loader2 size={11} className="animate-spin" />
                ) : (
                  <GitMerge size={11} />
                )}
                <span>{isWorktree ? "确认 Squash 合并并清理？" : "确认 Squash 合并？"}</span>
              </button>
              <button
                type="button"
                disabled={busyAction !== null}
                onClick={() => setConfirmMerge(false)}
                className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
              >
                取消
              </button>
            </>
          ) : (
            <button
              type="button"
              disabled={busyAction !== null}
              onClick={() => setConfirmMerge(true)}
              className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)] disabled:opacity-50"
              style={{
                borderColor: "var(--ok)",
                background: "var(--ok-soft)",
                color: "var(--ok)",
              }}
            >
              <GitMerge size={11} />
              <span>{isWorktree ? "合并并清理 Worktree" : "合并 PR"}</span>
            </button>
          )}
        </div>
      )}
    </div>
  );
};
