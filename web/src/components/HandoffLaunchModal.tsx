import React, { useCallback, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Bot,
  Cpu,
  GitBranch,
  Loader2,
  RefreshCw,
  Rocket,
  Share2,
  X,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import { newClientMsgId } from "../rpc/client";
import { useAppStore } from "../stores/app";

export interface HandoffLaunchModalProps {
  open: boolean;
  onClose: () => void;
  sessionId: string;
  workspace: string;
  onLaunched: (newSessionId: string) => void;
}

interface CatalogModel {
  id?: string;
  key?: string;
  provider?: string;
  usable?: boolean;
}

export const HandoffLaunchModal: React.FC<HandoffLaunchModalProps> = ({
  open,
  onClose,
  sessionId,
  workspace,
  onLaunched,
}) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);

  const [handoffPrompt, setHandoffPrompt] = useState("");
  const [handoffMeta, setHandoffMeta] = useState<{ id: string; throughSeq: number } | null>(null);
  const [loadingHandoff, setLoadingHandoff] = useState(false);
  const [handoffError, setHandoffError] = useState<string | null>(null);

  const [targetKind, setTargetKind] = useState<"native" | "acp">("native");
  const [selectedModel, setSelectedModel] = useState("");
  const [selectedProfile, setSelectedProfile] = useState("");
  const [useWorktree, setUseWorktree] = useState(false);
  const [branchName, setBranchName] = useState("");
  const [launching, setLaunching] = useState(false);

  const generateHandoff = useCallback(async () => {
    if (!sessionId) return;
    setLoadingHandoff(true);
    setHandoffError(null);
    try {
      const res = await rpc.call("session/handoff", {
        session_id: sessionId,
        format: "prompt",
      });
      setHandoffPrompt(res.prompt);
      setHandoffMeta({ id: res.handoff_id, throughSeq: res.through_seq });
    } catch (err) {
      setHandoffError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingHandoff(false);
    }
  }, [sessionId]);

  useEffect(() => {
    if (!open) return;
    void generateHandoff();
  }, [open, generateHandoff]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  const { data: modelsData, isLoading: modelsLoading } = useQuery({
    queryKey: ["models", workspace],
    queryFn: () => rpc.call("models/list", { workspace }),
    enabled: open && Boolean(workspace),
    staleTime: 60_000,
  });

  const { data: profilesData, isLoading: profilesLoading } = useQuery({
    queryKey: ["profiles", workspace],
    queryFn: () => rpc.call("agents/profiles", { workspace: workspace || undefined }),
    enabled: open,
    staleTime: 60_000,
  });

  const models = useMemo(() => {
    const raw = (modelsData as { models?: CatalogModel[] } | undefined)?.models ?? [];
    const list: Array<{ key: string; provider?: string }> = [];
    const seen = new Set<string>();
    for (const m of raw) {
      const key = m.key || m.id || "";
      if (!key || seen.has(key) || m.usable === false) continue;
      seen.add(key);
      list.push({ key, provider: m.provider });
    }
    return list;
  }, [modelsData]);

  const profiles = useMemo(() => profilesData?.profiles ?? [], [profilesData]);

  useEffect(() => {
    if (models.length > 0) {
      setSelectedModel((cur) => (cur && models.some((m) => m.key === cur) ? cur : models[0].key));
    }
  }, [models]);

  useEffect(() => {
    if (profiles.length > 0) {
      setSelectedProfile((cur) =>
        cur && profiles.some((p) => p.id === cur) ? cur : profiles[0].id,
      );
    }
  }, [profiles]);

  const handleLaunch = async (e: React.FormEvent) => {
    e.preventDefault();
    const promptText = handoffPrompt.trim();
    if (!workspace) {
      pushToast("warn", "没有可用工作区");
      return;
    }
    if (!promptText) {
      pushToast("warn", "交接提示词不能为空");
      return;
    }
    if (targetKind === "acp" && !selectedProfile) {
      pushToast("warn", "请选择外部 ACP Agent Profile");
      return;
    }

    setLaunching(true);
    try {
      const worktreeParams = useWorktree
        ? { worktree: true, branch: branchName.trim() || undefined }
        : {};

      const created = await rpc.call(
        "session/create",
        targetKind === "acp"
          ? {
              workspace,
              backend: "acp",
              profile: selectedProfile,
              ...worktreeParams,
            }
          : {
              workspace,
              model: selectedModel || undefined,
              ...worktreeParams,
            },
      );

      const targetWorkspace = created.workspace || workspace;
      useAppStore.getState().setSessionWorkspace(created.session_id, targetWorkspace);
      await rpc.call("turn/start", {
        workspace: targetWorkspace,
        session_id: created.session_id,
        model: targetKind === "native" && selectedModel ? selectedModel : undefined,
        turn: { message: promptText },
        client_msg_id: newClientMsgId(),
      });

      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      if (useWorktree) {
        void queryClient.invalidateQueries({ queryKey: ["workspaces"] });
      }
      pushToast(
        "ok",
        targetKind === "acp"
          ? `已交接并启动 ACP [${selectedProfile}]`
          : `已交接并启动新会话 (${selectedModel || "默认模型"})`,
      );
      onLaunched(created.session_id);
      onClose();
    } catch (err) {
      pushToast("error", `启动失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setLaunching(false);
    }
  };

  if (!open || typeof document === "undefined") {
    return null;
  }

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="一键交接并启动新 Agent"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-5"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex max-h-[90dvh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div
          className="flex shrink-0 items-center justify-between border-b px-4 py-2.5"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <Share2 size={16} style={{ color: "var(--accent)" }} />
            <span className="text-sm font-semibold">一键交接并启动新会话</span>
            {handoffMeta && (
              <span
                className="mono rounded px-1.5 py-0.5 text-[10px]"
                style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
              >
                {handoffMeta.id.slice(0, 8)} · #{handoffMeta.throughSeq}
              </span>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border p-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="关闭 (Esc)"
            aria-label="关闭交接启动弹窗"
          >
            <X size={14} />
          </button>
        </div>

        {/* Body */}
        <form onSubmit={(e) => void handleLaunch(e)} className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-4 text-xs">
          {/* Target Selector */}
          <div
            className="space-y-2.5 rounded-lg border p-3"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
                接棒执行者
              </span>
              <div
                className="inline-flex rounded-md border p-0.5 text-[11px]"
                style={{ borderColor: "var(--border-default)", background: "var(--bg-surface)" }}
              >
                <button
                  type="button"
                  onClick={() => setTargetKind("native")}
                  className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium"
                  style={
                    targetKind === "native"
                      ? { background: "var(--accent-soft)", color: "var(--accent)" }
                      : { color: "var(--text-secondary)" }
                  }
                >
                  <Cpu size={12} />
                  <span>原生模型</span>
                </button>
                <button
                  type="button"
                  onClick={() => setTargetKind("acp")}
                  className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium"
                  style={
                    targetKind === "acp"
                      ? { background: "var(--signal-soft)", color: "var(--signal)" }
                      : { color: "var(--text-secondary)" }
                  }
                >
                  <Bot size={12} />
                  <span>外部 ACP Agent</span>
                </button>
              </div>
            </div>

            {targetKind === "native" ? (
              <select
                value={selectedModel}
                onChange={(e) => setSelectedModel(e.target.value)}
                disabled={modelsLoading || models.length === 0}
                className="mono w-full rounded-md border px-2.5 py-1.5 text-xs"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-input)",
                  color: "var(--text-primary)",
                }}
              >
                {models.length === 0 ? (
                  <option value="">{modelsLoading ? "加载模型中..." : "使用工作区默认模型"}</option>
                ) : (
                  models.map((m) => (
                    <option key={m.key} value={m.key}>
                      {m.key}
                      {m.provider ? ` (${m.provider})` : ""}
                    </option>
                  ))
                )}
              </select>
            ) : profiles.length === 0 ? (
              <div
                className="rounded border px-3 py-2 text-[11px]"
                style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
              >
                {profilesLoading
                  ? "加载 ACP Agent 列表…"
                  : "未在 config.toml 中配置 [agents.profiles.<name>]（如 codex / claude / opencode / kimi）。"}
              </div>
            ) : (
              <select
                value={selectedProfile}
                onChange={(e) => setSelectedProfile(e.target.value)}
                className="mono w-full rounded-md border px-2.5 py-1.5 text-xs"
                style={{
                  borderColor: "var(--border-default)",
                  background: "var(--bg-input)",
                  color: "var(--text-primary)",
                }}
              >
                {profiles.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name ? `${p.name} (${p.id})` : p.id} — {p.command}
                  </option>
                ))}
              </select>
            )}

            {/* Worktree isolation toggle */}
            <div className="flex flex-wrap items-center gap-2 pt-1">
              <label
                className="inline-flex cursor-pointer items-center gap-1.5 text-[11px]"
                style={{ color: "var(--text-secondary)" }}
              >
                <input
                  type="checkbox"
                  checked={useWorktree}
                  onChange={(e) => setUseWorktree(e.target.checked)}
                />
                <GitBranch size={12} style={{ color: useWorktree ? "var(--accent)" : "var(--text-muted)" }} />
                <span>在隔离 Git Worktree 分支中启动</span>
              </label>

              {useWorktree && (
                <input
                  value={branchName}
                  onChange={(e) => setBranchName(e.target.value)}
                  placeholder="分支名（可选，留空自动命名）"
                  className="mono min-w-[200px] flex-1 rounded border px-2 py-1 text-[11px]"
                  style={{
                    borderColor: "var(--border-default)",
                    background: "var(--bg-input)",
                    color: "var(--text-primary)",
                  }}
                />
              )}
            </div>
          </div>

          {/* Handoff Prompt Editor */}
          <div className="flex min-h-0 flex-1 flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
                交接提示词包（可直接编辑补充说明）
              </span>
              <button
                type="button"
                disabled={loadingHandoff}
                onClick={() => void generateHandoff()}
                className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-45"
                style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
              >
                <RefreshCw size={11} className={loadingHandoff ? "animate-spin" : ""} />
                <span>重新生成</span>
              </button>
            </div>

            {handoffError && (
              <div
                className="rounded border px-2.5 py-1.5 text-[11px]"
                style={{
                  borderColor: "var(--danger)",
                  background: "var(--danger-soft)",
                  color: "var(--danger)",
                }}
              >
                生成交接包失败: {handoffError}
              </div>
            )}

            <textarea
              rows={12}
              value={handoffPrompt}
              onChange={(e) => setHandoffPrompt(e.target.value)}
              placeholder={loadingHandoff ? "正在生成会话交接包…" : "输入或编辑交接上下文与任务说明…"}
              className="mono min-h-[200px] w-full flex-1 rounded-md border p-2.5 text-[11px] leading-relaxed"
              style={{
                borderColor: "var(--border-default)",
                background: "var(--bg-input)",
                color: "var(--text-primary)",
              }}
            />
          </div>

          {/* Footer */}
          <div className="flex items-center justify-end gap-2 pt-1">
            <button
              type="button"
              onClick={onClose}
              className="rounded-md border px-3 py-1.5 text-xs hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
            >
              取消
            </button>
            <button
              type="submit"
              disabled={
                launching ||
                loadingHandoff ||
                !handoffPrompt.trim() ||
                (targetKind === "acp" && !selectedProfile)
              }
              className="inline-flex items-center gap-1.5 rounded-md px-4 py-1.5 text-xs font-medium disabled:opacity-45"
              style={{ background: "var(--signal)", color: "var(--text-inverse)" }}
            >
              {launching ? <Loader2 size={13} className="animate-spin" /> : <Rocket size={13} />}
              <span>交接并立即启动</span>
            </button>
          </div>
        </form>
      </div>
    </div>,
    document.body,
  );
};

export default HandoffLaunchModal;
