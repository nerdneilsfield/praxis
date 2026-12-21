import React, { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ExternalLink, GitBranch, RefreshCw } from "lucide-react";
import { rpc } from "../../rpc/client";
import type { DiffScope } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { DiffViewer } from "../../components/DiffViewer";

export const DiffPanel: React.FC<{ workspace: string; sessionId?: string | null }> = ({
  workspace,
  sessionId,
}) => {
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile);
  const [mode, setMode] = useState<"git" | "turn">("git");
  const [scope, setScope] = useState<DiffScope>("head");
  const [commitRev, setCommitRev] = useState("");
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [fromTurn, setFromTurn] = useState("");
  const [toTurn, setToTurn] = useState("");

  const { data: gitInfo } = useQuery({
    queryKey: ["workspace-git", workspace],
    queryFn: () => rpc.call("workspace/git", { workspace }),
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

  return (
    <div className="flex h-full flex-col p-3 text-xs">
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <GitBranch size={13} style={{ color: "var(--accent)" }} />
          <span className="mono font-medium">{gitInfo?.branch || "无 Git 分支"}</span>
          {gitInfo?.commit && (
            <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
              {gitInfo.commit.slice(0, 7)}
            </span>
          )}
        </div>
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => setMode("git")}
            className="rounded border px-2 py-0.5"
            style={{
              borderColor: mode === "git" ? "var(--signal)" : "var(--border-subtle)",
              background: mode === "git" ? "var(--signal-soft)" : "transparent",
              color: mode === "git" ? "var(--signal)" : "var(--text-secondary)",
            }}
          >
            工作区 Git
          </button>
          {sessionId && (
            <button
              type="button"
              onClick={() => setMode("turn")}
              className="rounded border px-2 py-0.5"
              style={{
                borderColor: mode === "turn" ? "var(--signal)" : "var(--border-subtle)",
                background: mode === "turn" ? "var(--signal-soft)" : "transparent",
                color: mode === "turn" ? "var(--signal)" : "var(--text-secondary)",
              }}
            >
              回合净变动
            </button>
          )}
          <button
            type="button"
            onClick={() => {
              if (mode === "git") {
                void refetch();
                if (activePath) void refetchPatch();
              } else {
                void refetchTurn();
              }
            }}
            className="rounded p-1 hover:bg-[var(--bg-hover)]"
            title="刷新 Diff"
          >
            <RefreshCw size={12} className={isFetching || turnFetching ? "animate-spin" : ""} />
          </button>
        </div>
      </div>

      {mode === "git" ? (
        <>
          <div className="mb-2 flex flex-wrap items-center gap-1">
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
                placeholder="输入 commit SHA 或 HEAD~1..."
                className="mono flex-1 rounded border px-2 py-0.5 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
            )}
          </div>

          {files.length === 0 ? (
            <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
              {scope === "commit" && !commitRev.trim()
                ? "请输入 commit SHA 或引用名（如 HEAD~1）查看改动。"
                : "当前范围内没有文件改动。"}
            </div>
          ) : (
            <div className="flex min-h-0 flex-1 flex-col gap-2">
              <div
                className="max-h-40 space-y-0.5 overflow-y-auto rounded border p-1.5"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
              >
                {files.map((f) => {
                  const active = f.path === activePath;
                  return (
                    <div
                      key={f.path}
                      className="flex items-center justify-between gap-2 rounded px-2 py-1"
                      style={{ background: active ? "var(--bg-active)" : "transparent" }}
                    >
                      <button
                        type="button"
                        onClick={() => setSelectedPath(f.path)}
                        className="mono min-w-0 flex-1 truncate text-left text-[11px]"
                      >
                        {f.path}
                      </button>
                      <span className="mono tabular shrink-0 text-[11px]">
                        <span style={{ color: "var(--ok)" }}>+{f.added ?? 0}</span>{" "}
                        <span style={{ color: "var(--danger)" }}>-{f.removed ?? 0}</span>
                      </span>
                      <button
                        type="button"
                        onClick={() =>
                          openWorkspaceFile({ workspace, path: f.path, mode: "source" })
                        }
                        className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                        title="在文件工作台打开"
                      >
                        <ExternalLink size={11} />
                      </button>
                    </div>
                  );
                })}
              </div>

              <div className="min-h-0 flex-1 overflow-auto">
                {fileDiffRes?.diff ? (
                  <DiffViewer diff={fileDiffRes.diff} title={activePath ?? undefined} maxHeight="100%" />
                ) : (
                  <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                    {activePath ? "加载该文件补丁中..." : "无文本 Diff 可展示（可能是二进制文件）。"}
                  </div>
                )}
              </div>
            </div>
          )}
        </>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-2">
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
