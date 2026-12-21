import React, { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { GitBranch, RefreshCw } from "lucide-react";
import { rpc } from "../../rpc/client";
import type { DiffScope } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { DiffViewer } from "../../components/DiffViewer";

export const DiffPanel: React.FC<{ workspace: string }> = ({ workspace }) => {
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile);
  const [scope, setScope] = useState<DiffScope>("head");

  const { data: gitInfo } = useQuery({
    queryKey: ["workspace-git", workspace],
    queryFn: () => rpc.call("workspace/git", { workspace }),
    enabled: Boolean(workspace),
  });

  const { data: diffRes, isFetching, refetch } = useQuery({
    queryKey: ["workspace-diff", workspace, scope],
    queryFn: () => rpc.call("workspace/diff", { workspace, scope }),
    enabled: Boolean(workspace),
  });

  return (
    <div className="flex h-full flex-col p-3 text-xs">
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <GitBranch size={13} style={{ color: "var(--accent)" }} />
          <span className="mono font-medium">{gitInfo?.branch || diffRes?.branch || "git"}</span>
          {gitInfo?.commit && (
            <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
              {gitInfo.commit.slice(0, 7)}
            </span>
          )}
        </div>
        <button
          type="button"
          onClick={() => void refetch()}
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

      {diffRes?.files && diffRes.files.length > 0 && (
        <div className="mb-2.5 flex flex-wrap gap-1">
          {diffRes.files.map((f) => (
            <button
              key={f.path}
              type="button"
              onClick={() => openWorkspaceFile({ workspace, path: f.path, mode: "source" })}
              className="mono rounded border px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
            >
              {f.path}
              <span className="ml-1" style={{ color: "var(--ok)" }}>
                +{f.added}
              </span>
              <span className="ml-0.5" style={{ color: "var(--danger)" }}>
                -{f.removed}
              </span>
            </button>
          ))}
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-auto">
        {diffRes?.status === "clean" ? (
          <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
            工作区干净，没有改动。
          </div>
        ) : diffRes?.status === "not_repository" ? (
          <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
            当前目录不是 Git 仓库。
          </div>
        ) : diffRes?.diff ? (
          <DiffViewer diff={diffRes.diff} maxHeight="100%" />
        ) : (
          <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
            暂无可展示 Diff。
          </div>
        )}
      </div>
    </div>
  );
};
