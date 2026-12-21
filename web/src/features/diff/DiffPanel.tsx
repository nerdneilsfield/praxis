import React, { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ExternalLink, GitBranch, RefreshCw } from "lucide-react";
import { rpc } from "../../rpc/client";
import type { DiffScope } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { DiffViewer } from "../../components/DiffViewer";

export const DiffPanel: React.FC<{ workspace: string }> = ({ workspace }) => {
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile);
  const [scope, setScope] = useState<DiffScope>("head");
  const [selectedPath, setSelectedPath] = useState<string | null>(null);

  const { data: gitInfo } = useQuery({
    queryKey: ["workspace-git", workspace],
    queryFn: () => rpc.call("workspace/git", { workspace }),
    enabled: Boolean(workspace),
  });

  const { data: summaryRes, isFetching, refetch } = useQuery({
    queryKey: ["workspace-diff", workspace, scope],
    queryFn: () => rpc.call("workspace/diff", { workspace, scope }),
    enabled: Boolean(workspace),
  });

  const files = summaryRes?.files ?? [];
  const activePath =
    selectedPath && files.some((f) => f.path === selectedPath)
      ? selectedPath
      : (files[0]?.path ?? null);

  useEffect(() => {
    setSelectedPath(null);
  }, [workspace, scope]);

  const { data: fileDiffRes, refetch: refetchPatch } = useQuery({
    queryKey: ["workspace-diff-file", workspace, scope, activePath],
    queryFn: () =>
      rpc.call("workspace/diff", { workspace, scope, path: activePath ?? undefined }),
    enabled: Boolean(workspace) && Boolean(activePath),
  });

  return (
    <div className="flex h-full flex-col p-3 text-xs">
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <GitBranch size={13} style={{ color: "var(--accent)" }} />
          <span className="mono font-medium">{gitInfo?.branch || summaryRes?.branch || "git"}</span>
          {gitInfo?.commit && (
            <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
              {gitInfo.commit.slice(0, 7)}
            </span>
          )}
        </div>
        <button
          type="button"
          onClick={() => {
            void refetch();
            void refetchPatch();
          }}
          className="rounded p-1 hover:bg-[var(--bg-hover)]"
          title="刷新 Diff"
        >
          <RefreshCw size={12} className={isFetching ? "animate-spin" : ""} />
        </button>
      </div>

      <div className="mb-2.5 flex gap-1">
        {(["head", "staged", "unstaged", "untracked"] as DiffScope[]).map((s) => (
          <button
            key={s}
            type="button"
            onClick={() => setScope(s)}
            className="rounded border px-2 py-0.5 text-[11px]"
            style={{
              borderColor: scope === s ? "var(--accent)" : "var(--border-subtle)",
              background: scope === s ? "var(--accent-soft)" : "transparent",
              color: scope === s ? "var(--accent)" : "var(--text-secondary)",
            }}
          >
            {s}
          </button>
        ))}
      </div>

      {files.length > 0 && (
        <div className="mb-2.5 flex flex-wrap gap-1">
          {files.map((f) => {
            const active = f.path === activePath;
            return (
              <div
                key={f.path}
                className="inline-flex items-center rounded border text-[11px]"
                style={{
                  borderColor: active ? "var(--accent)" : "var(--border-subtle)",
                  background: active ? "var(--accent-soft)" : "transparent",
                }}
              >
                <button
                  type="button"
                  onClick={() => setSelectedPath(f.path)}
                  className="mono px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ color: active ? "var(--text-primary)" : "var(--text-secondary)" }}
                >
                  {f.path}
                  <span className="ml-1" style={{ color: "var(--ok)" }}>
                    +{f.added}
                  </span>
                  <span className="ml-0.5" style={{ color: "var(--danger)" }}>
                    -{f.removed}
                  </span>
                </button>
                <button
                  type="button"
                  onClick={() => openWorkspaceFile({ workspace, path: f.path, mode: "source" })}
                  className="border-l px-1 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                  title="在文件工作台打开"
                >
                  <ExternalLink size={10} />
                </button>
              </div>
            );
          })}
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-auto">
        {summaryRes?.status === "clean" ? (
          <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
            工作区干净，没有改动。
          </div>
        ) : summaryRes?.status === "not_repository" ? (
          <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
            当前目录不是 Git 仓库。
          </div>
        ) : fileDiffRes?.diff ? (
          <DiffViewer diff={fileDiffRes.diff} title={activePath ?? undefined} maxHeight="100%" />
        ) : (
          <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
            {activePath ? "正在加载文件 Diff..." : "暂无可展示 Diff。"}
          </div>
        )}
      </div>
    </div>
  );
};
