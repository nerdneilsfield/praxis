import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  Copy,
  Download,
  ExternalLink,
  Eye,
  GitBranch,
  Play,
  Plus,
  RefreshCw,
  Shield,
  Sparkles,
  Square,
  Target,
  Terminal,
  Trash2,
} from "lucide-react";
import { rpc, newClientMsgId } from "../../rpc/client";
import type {
  Approval,
  ControlOp,
  GoalBlockInfo as GoalBlock,
  SandboxMode,
} from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { copyText } from "@/utils/clipboard";
import { permissionsPresetControl } from "../chat/slashCommands";
import {
  clearWorkspaceTabCache,
  hasUnsavedFileEditsForWorkspace,
} from "../files/fileWorkbenchCache";
import { PrStatusCard } from "./PrStatusCard";
import {
  applyAcpConfigOption,
  findAcpChoiceName,
  parseAcpConfigOptions,
  type AcpConfigOption,
} from "../chat/acpConfig";

interface ShowPermissions {
  mode?: SandboxMode;
  approval?: Approval;
  network?: boolean | null;
  gpu?: boolean | null;
  writable_roots?: string[] | null;
}

interface ShowAutoState {
  budget?: {
    overnight?: boolean;
    turns?: number | null;
    time_ms?: number | null;
    cost_usd?: number | null;
  } | null;
  started_at?: number;
  turns_used?: number;
  spent_usd?: number;
}

interface UsageContextStats {
  estimated_tokens?: number | null;
  measured_input_tokens?: number | null;
  context_window?: number | null;
  effective_context_window?: number | null;
  input_budget?: number | null;
}

function derivePermissionsPreset(p: ShowPermissions | null | undefined): string | null {
  if (!p?.mode || !p?.approval) return null;
  if (p.mode === "read-only" && p.approval === "on-request") return "read-only";
  if (p.mode === "workspace-write" && p.approval === "on-request") return "default";
  if (p.mode === "workspace-write" && p.approval === "never") return "auto";
  if (p.mode === "off" && p.approval === "on-request") return "full-access";
  return null;
}

function parseGithubRepoUrl(rawUrl: string): { owner: string; repo: string } | null {
  const url = rawUrl.trim();
  if (!url) return null;
  // Matches https://github.com/owner/repo(.git), ssh://git@github.com/owner/repo(.git), git@github.com:owner/repo(.git)
  const m = /(?:github\.com[:/])([^/\s]+)\/([^/\s#?]+?)(?:\.git)?(?:[/?#]|$)/i.exec(url);
  if (!m) return null;
  return { owner: m[1], repo: m[2] };
}

function parseGithubRepoFromGitConfig(configText: string): { owner: string; repo: string } | null {
  let currentRemote: string | null = null;
  let originRepo: { owner: string; repo: string } | null = null;
  let fallbackRepo: { owner: string; repo: string } | null = null;
  for (const rawLine of configText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#") || line.startsWith(";")) continue;
    const sec = /^\[remote\s+"([^"]+)"\]$/i.exec(line);
    if (sec) {
      currentRemote = sec[1];
      continue;
    }
    if (line.startsWith("[")) {
      currentRemote = null;
      continue;
    }
    if (currentRemote && /^url\s*=/i.test(line)) {
      const urlVal = line.slice(line.indexOf("=") + 1).trim();
      const parsed = parseGithubRepoUrl(urlVal);
      if (parsed) {
        if (currentRemote === "origin") {
          originRepo = parsed;
          break;
        }
        if (!fallbackRepo) fallbackRepo = parsed;
      }
    }
  }
  return originRepo ?? fallbackRepo;
}

function decodeBase64Text(b64: string): string {
  try {
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
    return new TextDecoder("utf-8").decode(bytes);
  } catch {
    return "";
  }
}

function formatRecapEntries(res: unknown): string {
  if (Array.isArray(res)) {
    const parts = res
      .map((entry) => {
        if (typeof entry === "string") return entry;
        if (entry && typeof entry === "object" && typeof (entry as Record<string, unknown>).text === "string") {
          return String((entry as Record<string, unknown>).text);
        }
        return "";
      })
      .filter(Boolean);
    if (parts.length > 0) return parts.join("\n\n");
  }
  if (res && typeof res === "object" && typeof (res as Record<string, unknown>).summary === "string") {
    return String((res as Record<string, unknown>).summary);
  }
  return JSON.stringify(res, null, 2);
}

interface TodoEntry {
  id?: number | string;
  text: string;
  status: string;
  phase?: string | null;
  notes?: string;
}

interface CatalogModel {
  key?: string;
  id?: string;
  provider?: string;
  context_window?: number;
  usable?: boolean;
}

export const OverviewPanel: React.FC<{
  sessionId: string;
  workspace: string;
}> = ({ sessionId, workspace }) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);
  const setTerminalDockOpen = useAppStore((s) => s.setTerminalDockOpen);
  const liveTodos = useAppStore((s) => s.sessions[sessionId]?.todos);
  const liveBlocked = useAppStore((s) => s.sessions[sessionId]?.blocked);

  const [goalInput, setGoalInput] = useState("");
  const [goalCheckInput, setGoalCheckInput] = useState("");
  const [autoTurns, setAutoTurns] = useState("20");
  const [autoCost, setAutoCost] = useState("");
  const [modelFilter, setModelFilter] = useState("");
  const [acpFilters, setAcpFilters] = useState<Record<string, string>>({});
  const [newTodoText, setNewTodoText] = useState("");
  const [newTodoPhase, setNewTodoPhase] = useState("");
  const [newTodoNotes, setNewTodoNotes] = useState("");
  const [collapsedPhases, setCollapsedPhases] = useState<Record<string, boolean>>({});
  const [busyOp, setBusyOp] = useState(false);
  const [confirmRemoveWorktree, setConfirmRemoveWorktree] = useState(false);
  const [confirmForceWorktree, setConfirmForceWorktree] = useState(false);
  const [recapText, setRecapText] = useState<string | null>(null);

  const { data: showRaw, refetch: refetchShow } = useQuery({
    queryKey: ["session-show", sessionId],
    queryFn: () => rpc.call("session/show", { session_id: sessionId }),
  });

  const show = (showRaw ?? {}) as Record<string, unknown>;
  const backend = String(show.backend ?? "native");
  const isAcp = backend === "acp";

  const { data: usageRaw } = useQuery({
    queryKey: ["session-usage", sessionId],
    queryFn: () => rpc.call("session/usage", { session_id: sessionId }),
  });

  const { data: modelsData } = useQuery({
    queryKey: ["models", workspace],
    queryFn: () => rpc.call("models/list", { workspace }),
    enabled: Boolean(showRaw) && !isAcp,
  });

  const { data: trustData } = useQuery({
    queryKey: ["trust", workspace],
    queryFn: () => rpc.call("workspace/trust", { workspace }),
  });

  const { data: worktreeRaw } = useQuery({
    queryKey: ["worktree", sessionId],
    queryFn: () => rpc.call("session/worktree", { session_id: sessionId }),
  });

  const { data: watchesData, refetch: refetchWatches } = useQuery({
    queryKey: ["watches", sessionId],
    queryFn: () => rpc.call("session/watches", { session_id: sessionId }),
  });

  const { data: gitStatus } = useQuery({
    queryKey: ["workspace-git-status", workspace],
    queryFn: () => rpc.call("workspace/gitStatus", { workspace }),
    enabled: Boolean(workspace),
  });

  const usage = (usageRaw ?? {}) as Record<string, unknown>;
  const worktree = (worktreeRaw ?? null) as Record<string, unknown> | null;
  const worktreeWorkspace = worktree?.workspace ? String(worktree.workspace) : "";
  const worktreeProject = worktree?.project ? String(worktree.project) : workspace;
  const directRemoteUrl =
    typeof worktree?.remote_url === "string"
      ? worktree.remote_url
      : typeof worktree?.remote === "string"
        ? worktree.remote
        : "";

  const { data: gitConfigFile } = useQuery({
    queryKey: ["worktree-git-config", worktreeProject],
    queryFn: () =>
      rpc.call("workspace/fileRead", {
        workspace: worktreeProject,
        path: ".git/config",
      }),
    enabled: Boolean(worktreeWorkspace) && Boolean(worktreeProject) && !directRemoteUrl,
    retry: false,
  });

  const githubRepo = useMemo(() => {
    if (directRemoteUrl) {
      return parseGithubRepoUrl(directRemoteUrl);
    }
    if (gitConfigFile?.bytes_base64) {
      return parseGithubRepoFromGitConfig(decodeBase64Text(gitConfigFile.bytes_base64));
    }
    return null;
  }, [directRemoteUrl, gitConfigFile]);

  const blockedInfo = useMemo(() => {
    if (show.blocked && typeof show.blocked === "object") {
      const b = show.blocked as Record<string, unknown>;
      return {
        reason: String(b.reason ?? "目标已阻塞"),
        category: typeof b.category === "string" && b.category ? b.category : null,
      } satisfies GoalBlock;
    }
    if (liveBlocked !== undefined) return liveBlocked;
    return null;
  }, [show.blocked, liveBlocked]);

  const currentModel = String(show.model ?? "");
  const currentEffort = String(show.effort ?? "medium");
  const currentMode = String(show.mode ?? "build");
  const backendProfile = show.backend_profile ? String(show.backend_profile) : null;
  const acpConfig = useMemo(
    () => (isAcp ? parseAcpConfigOptions(show) : null),
    [isAcp, show],
  );
  const goalObj = show.goal as { text?: string; check?: string; done?: boolean } | null | undefined;
  const autoObj = (show.auto ?? null) as ShowAutoState | null;
  const autoActive = autoObj != null;
  const permObj = (show.permissions ?? null) as ShowPermissions | null;
  const activePreset = derivePermissionsPreset(permObj);
  const ctxObj = (usage.context ?? show.context ?? {}) as UsageContextStats;
  const ctxWindow = Number(
    ctxObj.effective_context_window ?? ctxObj.context_window ?? show.context_window ?? 0,
  );
  const ctxUsed = Number(ctxObj.measured_input_tokens ?? ctxObj.estimated_tokens ?? 0);
  const ctxPct = ctxWindow > 0 ? Math.min(100, Math.round((ctxUsed / ctxWindow) * 100)) : 0;

  const todos: TodoEntry[] = useMemo(() => {
    if (liveTodos && liveTodos.length > 0) return liveTodos;
    return Array.isArray(show.todos) ? (show.todos as TodoEntry[]) : [];
  }, [liveTodos, show.todos]);

  const catalogModels = useMemo(() => {
    const raw = (modelsData as { models?: CatalogModel[] } | undefined)?.models ?? [];
    const q = modelFilter.trim().toLowerCase();
    const list = raw
      .filter((m) => m.usable !== false)
      .map((m) => ({
        key: m.key || m.id || "",
        context_window: m.context_window,
      }))
      .filter((m) => m.key && m.key !== currentModel && (!q || m.key.toLowerCase().includes(q)));
    return list.slice(0, 120);
  }, [modelsData, modelFilter, currentModel]);

  const todoByPhase = useMemo(() => {
    const map = new Map<string, Array<{ item: TodoEntry; index: number }>>();
    todos.forEach((item, index) => {
      const phase = item.phase || "默认阶段";
      const list = map.get(phase) ?? [];
      list.push({ item, index });
      map.set(phase, list);
    });
    return Array.from(map.entries());
  }, [todos]);

  const applyControl = async (control: ControlOp) => {
    setBusyOp(true);
    try {
      const res = await rpc.call("control/apply", {
        session_id: sessionId,
        workspace,
        control,
      });
      if (res.report) pushToast("ok", res.report);
      void refetchShow();
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyOp(false);
    }
  };

  const applyAcpConfig = async (opt: AcpConfigOption, nextVal: string) => {
    setBusyOp(true);
    try {
      const res = await applyAcpConfigOption(sessionId, opt.id, nextVal);
      const label = findAcpChoiceName(opt, nextVal);
      pushToast("ok", res.report || `已更新 ${opt.name || opt.id}: ${label}`);
      void queryClient.invalidateQueries({ queryKey: ["session-show", sessionId] });
      void queryClient.invalidateQueries({ queryKey: ["session-usage", sessionId] });
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyOp(false);
    }
  };

  const todoWrites = React.useRef(Promise.resolve());
  const saveTodos = (next: TodoEntry[]) => {
    const changed = new Map(todos.map(t => [t.id, t.notes]));
    todoWrites.current = todoWrites.current.then(() => applyControl({
      set_todo: next.map((t) => ({
        id: t.id == null ? undefined : Number(t.id),
        text: t.text,
        notes: t.id != null && changed.get(t.id) === t.notes ? undefined : t.notes,
        status: t.status,
        phase: t.phase ?? null,
      })),
    }));
  };

  const cycleTodoStatus = (index: number) => {
    const order = ["pending", "in_progress", "done"];
    const next = todos.slice();
    const cur = next[index].status === "completed" ? "done" : next[index].status;
    const nextStatus = order[(order.indexOf(cur) + 1) % order.length];
    next[index] = { ...next[index], status: nextStatus };
    void saveTodos(next);
  };

  const addTodo = () => {
    if (!newTodoText.trim()) return;
    const next: TodoEntry[] = [
      ...todos,
      {
        text: newTodoText.trim(),
        status: "pending",
        phase: newTodoPhase.trim() || null,
        notes: newTodoNotes.trim(),
      },
    ];
    setNewTodoText("");
    setNewTodoNotes("");
    void saveTodos(next);
  };

  const deleteTodo = (index: number) => {
    const next = todos.filter((_, i) => i !== index);
    void saveTodos(next);
  };

  const triggerCompact = async () => {
    setBusyOp(true);
    try {
      await rpc.call("turn/start", {
        workspace,
        session_id: sessionId,
        turn: { compact: {} },
        client_msg_id: newClientMsgId(),
      });
      pushToast("ok", "已发起上下文压缩");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyOp(false);
    }
  };

  const toggleTrust = async (trusted: boolean) => {
    try {
      await rpc.call("workspace/trust", { workspace, set: trusted });
      void queryClient.invalidateQueries({ queryKey: ["trust"] });
      void queryClient.invalidateQueries({ queryKey: ["workspaces"] });
      pushToast("ok", trusted ? "已信任工作区" : "已取消工作区信任");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const syncWorktreeRemovedState = () => {
    queryClient.setQueryData(["worktree", sessionId], null);
    queryClient.setQueryData<Record<string, unknown> | undefined>(
      ["session-show", sessionId],
      (prev) => (prev && "worktree" in prev ? { ...prev, worktree: null } : prev),
    );
    void queryClient.invalidateQueries({ queryKey: ["session-show", sessionId] });
    if (worktreeWorkspace) {
      useAppStore.getState().replaceSessionWorkspacePath(worktreeWorkspace, worktreeProject);
      clearWorkspaceTabCache(worktreeWorkspace);
      const st = useAppStore.getState();
      const matchingTerminals = st.openTerminalTabs.filter(
        (t) => t.workspace === worktreeWorkspace,
      );
      if (matchingTerminals.length > 0) {
        for (const term of matchingTerminals) {
          st.closeTerminalTab(term.id);
          void rpc.call("terminal/close", { terminal_id: term.id }).catch(() => {});
        }
        pushToast("info", "已关闭原 Worktree 目录的终端");
      }
    }
    void queryClient.invalidateQueries({ queryKey: ["sessions"] });
    void queryClient.invalidateQueries({ queryKey: ["workspaces"] });
    void queryClient.invalidateQueries({ queryKey: ["workspace-git"] });
    void queryClient.invalidateQueries({ queryKey: ["workspace-git-status"] });
    void queryClient.invalidateQueries({ queryKey: ["workspace-diff"] });
    void queryClient.invalidateQueries({ queryKey: ["workspace-diff-file"] });
    void queryClient.invalidateQueries({ queryKey: ["workspace-files"] });
  };

  const removeWorktree = async (force: boolean) => {
    const targetWorktreeWorkspace =
      worktreeWorkspace ||
      (show.worktree && typeof show.worktree === "object"
        ? String((show.worktree as Record<string, unknown>).workspace ?? "")
        : typeof show.worktree === "string"
          ? show.worktree
          : "");
    if (
      targetWorktreeWorkspace &&
      hasUnsavedFileEditsForWorkspace(targetWorktreeWorkspace) &&
      !window.confirm(
        "该 Worktree 目录下仍有未保存的文件编辑，移除后将丢失内存中的修改，确定要继续移除吗？",
      )
    ) {
      return;
    }
    setBusyOp(true);
    try {
      await rpc.call("session/worktreeRemove", { session_id: sessionId, force });
      setConfirmRemoveWorktree(false);
      setConfirmForceWorktree(false);
      syncWorktreeRemovedState();
      pushToast("ok", "已移除 Worktree");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyOp(false);
    }
  };

  const exportSessionJson = async () => {
    try {
      const [meta, hist] = await Promise.all([
        rpc.call("session/show", { session_id: sessionId }),
        rpc.call("session/history", { session_id: sessionId, after: 0 }),
      ]);
      const blob = new Blob(
        [JSON.stringify({ session: meta, events: hist.events }, null, 2)],
        { type: "application/json" },
      );
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `praxis-session-${sessionId.slice(0, 8)}.json`;
      a.click();
      URL.revokeObjectURL(url);
      pushToast("ok", `已导出会话历史 JSON (${hist.events.length} 条事件)`);
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const runRecap = async () => {
    setBusyOp(true);
    try {
      const res = await rpc.call("session/recap", { session_id: sessionId });
      const text = formatRecapEntries(res);
      setRecapText(text);
      if (await copyText(text)) {
        pushToast("ok", "已生成阶段回顾并复制到剪贴板");
      } else {
        pushToast("warn", "已生成阶段回顾，但无法写入剪贴板");
      }
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyOp(false);
    }
  };

  const removeWatch = async (watchId: string) => {
    try {
      await rpc.call("session/unwatch", { session_id: sessionId, watch: watchId });
      void refetchWatches();
      pushToast("ok", "已移除持久回调");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const totalCost = Number(usage.cost_usd ?? show.own_cost_usd ?? 0);
  const inputTokens = Number(usage.input_tokens ?? 0);
  const outputTokens = Number(usage.output_tokens ?? 0);
  const cachedTokens = Number(usage.cached_input_tokens ?? 0);
  const cacheRate = inputTokens > 0 ? Math.round((cachedTokens / inputTokens) * 100) : 0;

  return (
    <div className="space-y-4 p-3 text-xs">
      {/* Blocked Goal Alert (M7) */}
      {blockedInfo && (
        <section
          className="space-y-1 rounded-md border p-2.5"
          style={{
            borderColor: "var(--danger)",
            background: "var(--danger-soft)",
          }}
        >
          <div className="flex items-center justify-between gap-2">
            <span
              className="inline-flex items-center gap-1 font-semibold"
              style={{ color: "var(--danger)" }}
            >
              <AlertTriangle size={12} />
              <span>目标已阻塞</span>
            </span>
            {blockedInfo.category && (
              <span
                className="mono rounded px-1.5 py-0.5 text-[10px]"
                style={{ background: "var(--bg-surface)", color: "var(--danger)" }}
              >
                {blockedInfo.category}
              </span>
            )}
          </div>
          <div className="break-words text-[11px] leading-relaxed" style={{ color: "var(--text-primary)" }}>
            {blockedInfo.reason}
          </div>
          <div className="text-[10px]" style={{ color: "var(--text-secondary)" }}>
            发送消息、重设或清除目标后自动解除阻塞。
          </div>
        </section>
      )}

      {/* Backend / Model / Effort (Native) or External ACP Config */}
      {isAcp ? (
        <section
          className="space-y-2.5 rounded-md border p-2.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="flex items-center justify-between">
            <span className="font-semibold">外部 ACP 配置</span>
            <span
              className="mono rounded px-1.5 py-0.5 text-[10px]"
              style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
            >
              acp:{backendProfile || "agent"}
            </span>
          </div>

          {acpConfig && acpConfig.all.length > 0 ? (
            <div className="space-y-2.5">
              {acpConfig.all.map((opt) => {
                const isLarge = opt.options.length > 20;
                const query = (acpFilters[opt.id] ?? "").trim().toLowerCase();
                const filtered =
                  isLarge && query
                    ? opt.options.filter(
                        (c) =>
                          c.name.toLowerCase().includes(query) ||
                          c.value.toLowerCase().includes(query) ||
                          (c.description || "").toLowerCase().includes(query),
                      )
                    : opt.options;
                const visible = isLarge ? filtered.slice(0, 150) : filtered;
                const hasCurrentInVisible = visible.some((c) => c.value === opt.current_value);
                const currentChoice = opt.options.find((c) => c.value === opt.current_value);

                return (
                  <div key={opt.id}>
                    <label
                      className="mb-1 flex items-center justify-between text-[11px]"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      <span>{opt.name || opt.id}</span>
                      {isLarge && (
                        <span className="mono tabular text-[10px]" style={{ color: "var(--text-muted)" }}>
                          {filtered.length} / {opt.options.length}
                        </span>
                      )}
                    </label>
                    {isLarge && (
                      <input
                        value={acpFilters[opt.id] ?? ""}
                        onChange={(e) =>
                          setAcpFilters((prev) => ({ ...prev, [opt.id]: e.target.value }))
                        }
                        disabled={busyOp}
                        placeholder={`筛选 ${opt.name || opt.id}...`}
                        className="mb-1 w-full min-w-0 rounded border px-2 py-1 text-[11px]"
                        style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)" }}
                      />
                    )}
                    <select
                      disabled={busyOp || opt.options.length === 0}
                      value={opt.current_value}
                      onChange={(e) => void applyAcpConfig(opt, e.target.value)}
                      className="w-full rounded border px-2 py-1 text-xs"
                      style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                    >
                      {!hasCurrentInVisible && opt.current_value && (
                        <option value={opt.current_value}>
                          {currentChoice?.name || opt.current_value}
                        </option>
                      )}
                      {visible.map((choice) => (
                        <option key={choice.value} value={choice.value}>
                          {choice.name}
                          {choice.name !== choice.value && isLarge ? ` (${choice.value})` : ""}
                        </option>
                      ))}
                    </select>
                    {currentChoice?.description && (
                      <div
                        className="mt-0.5 text-[10px] leading-snug"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {currentChoice.description}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          ) : (
            <div className="space-y-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
              {currentModel ? (
                <div className="mono truncate" style={{ color: "var(--text-secondary)" }}>
                  模型: {currentModel}
                </div>
              ) : (
                <div>当前 ACP 代理未公布可调配置项。</div>
              )}
            </div>
          )}
        </section>
      ) : (
        <section
          className="space-y-2.5 rounded-md border p-2.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="flex items-center justify-between">
            <span className="font-semibold">模型与运行参数</span>
          </div>

          <div className="space-y-2">
            <div>
              <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                模型
              </label>
              <input
                value={modelFilter}
                onChange={(e) => setModelFilter(e.target.value)}
                disabled={busyOp}
                placeholder="筛选模型（如 claude / gpt / deepseek）..."
                className="mb-1 w-full min-w-0 rounded border px-2 py-1 text-[11px]"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)" }}
              />
              <select
                disabled={busyOp}
                value={currentModel}
                onChange={(e) => void applyControl({ set_model: e.target.value })}
                className="w-full rounded border px-2 py-1 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              >
                {currentModel && <option value={currentModel}>{currentModel}</option>}
                {catalogModels.map((m) => (
                  <option key={m.key} value={m.key}>
                    {m.key}
                    {m.context_window ? ` (${Math.round(m.context_window / 1000)}K)` : ""}
                  </option>
                ))}
              </select>
            </div>

            <div className="grid grid-cols-2 gap-2">
              <div>
                <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                  推理强度
                </label>
                <select
                  disabled={busyOp}
                  value={currentEffort}
                  onChange={(e) => void applyControl({ set_effort: e.target.value })}
                  className="w-full rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                >
                  {["low", "medium", "high", "xhigh", "max"].map((lvl) => (
                    <option key={lvl} value={lvl}>
                      {lvl}
                    </option>
                  ))}
                </select>
              </div>
              <div>
                <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                  工作模式
                </label>
                <button
                  type="button"
                  disabled={busyOp}
                  onClick={() =>
                    void applyControl({ set_mode: currentMode === "plan" ? "build" : "plan" })
                  }
                  className="w-full rounded border px-2 py-1 text-xs font-medium hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: currentMode === "plan" ? "var(--accent)" : "var(--border-default)",
                    color: currentMode === "plan" ? "var(--accent)" : "var(--text-primary)",
                  }}
                >
                  {currentMode === "plan" ? "Plan 模式" : "Build 模式"}
                </button>
              </div>
            </div>

            {/* Permissions preset */}
            <div>
              <label className="mb-1 flex items-center gap-1 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                <Shield size={11} />
                <span>权限预设</span>
                {permObj?.mode && !activePreset && (
                  <span className="mono ml-auto text-[10px]" style={{ color: "var(--text-muted)" }}>
                    {permObj.mode} · {permObj.approval}
                  </span>
                )}
              </label>
              <div className="grid grid-cols-4 gap-1">
                {[
                  { id: "read-only", label: "只读" },
                  { id: "default", label: "默认" },
                  { id: "auto", label: "自动" },
                  { id: "full-access", label: "完全" },
                ].map((p) => {
                  const active = activePreset === p.id;
                  return (
                    <button
                      key={p.id}
                      type="button"
                      disabled={busyOp}
                      onClick={() => {
                        const ctrl = permissionsPresetControl(p.id, {
                          network: permObj?.network ?? null,
                          gpu: permObj?.gpu ?? null,
                          writable_roots: permObj?.writable_roots ?? null,
                        });
                        if (ctrl) void applyControl(ctrl);
                      }}
                      className="rounded border py-1 text-[11px]"
                      style={{
                        borderColor: active ? "var(--accent)" : "var(--border-subtle)",
                        background: active ? "var(--accent-soft)" : "transparent",
                        color: active ? "var(--accent)" : "var(--text-secondary)",
                      }}
                    >
                      {p.label}
                    </button>
                  );
                })}
              </div>
              <div className="mt-1.5 flex items-center gap-2 text-[11px]">
                <button
                  type="button"
                  disabled={busyOp || !permObj?.mode || !permObj?.approval}
                  onClick={() => {
                    if (!permObj?.mode || !permObj?.approval) return;
                    void applyControl({
                      set_permissions: {
                        sandbox: permObj.mode,
                        approval: permObj.approval,
                        network: !permObj.network,
                        gpu: permObj.gpu ?? null,
                        writable_roots: permObj.writable_roots ?? null,
                      },
                    });
                  }}
                  className="rounded border px-2 py-0.5 disabled:opacity-40"
                  style={{
                    borderColor: permObj?.network ? "var(--ok)" : "var(--border-subtle)",
                    background: permObj?.network ? "var(--ok-soft)" : "transparent",
                    color: permObj?.network ? "var(--ok)" : "var(--text-secondary)",
                  }}
                >
                  网络: {permObj?.network ? "开" : "关"}
                </button>
                <button
                  type="button"
                  disabled={busyOp || !permObj?.mode || !permObj?.approval}
                  onClick={() => {
                    if (!permObj?.mode || !permObj?.approval) return;
                    void applyControl({
                      set_permissions: {
                        sandbox: permObj.mode,
                        approval: permObj.approval,
                        network: permObj.network ?? null,
                        gpu: !permObj.gpu,
                        writable_roots: permObj.writable_roots ?? null,
                      },
                    });
                  }}
                  className="rounded border px-2 py-0.5 disabled:opacity-40"
                  style={{
                    borderColor: permObj?.gpu ? "var(--ok)" : "var(--border-subtle)",
                    background: permObj?.gpu ? "var(--ok-soft)" : "transparent",
                    color: permObj?.gpu ? "var(--ok)" : "var(--text-secondary)",
                  }}
                >
                  GPU: {permObj?.gpu ? "开" : "关"}
                </button>
              </div>
            </div>
          </div>
        </section>
      )}

      {/* Context & Usage */}
      <section
        className="space-y-2 rounded-md border p-2.5"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
      >
        <div className="flex items-center justify-between">
          <span className="font-semibold">上下文与用量</span>
          <span className="tabular mono text-[11px]" style={{ color: "var(--text-secondary)" }}>
            ${totalCost.toFixed(4)}
          </span>
        </div>
        {ctxWindow > 0 && (
          <div>
            <div className="mb-1 flex justify-between text-[11px]" style={{ color: "var(--text-secondary)" }}>
              <span className="tabular">{ctxUsed.toLocaleString()} / {ctxWindow.toLocaleString()}</span>
              <span className="tabular">{ctxPct}%</span>
            </div>
            <div className="h-1.5 overflow-hidden rounded-full" style={{ background: "var(--bg-elevated)" }}>
              <div
                className="h-full"
                style={{
                  width: `${ctxPct}%`,
                  background: ctxPct >= 85 ? "var(--danger)" : ctxPct >= 65 ? "var(--warn)" : "var(--accent)",
                }}
              />
            </div>
          </div>
        )}
        <div className="grid grid-cols-3 gap-1.5 text-[11px]">
          <div className="rounded p-1.5" style={{ background: "var(--bg-surface)" }}>
            <div style={{ color: "var(--text-muted)" }}>输入</div>
            <div className="tabular font-medium">{inputTokens.toLocaleString()}</div>
          </div>
          <div className="rounded p-1.5" style={{ background: "var(--bg-surface)" }}>
            <div style={{ color: "var(--text-muted)" }}>输出</div>
            <div className="tabular font-medium">{outputTokens.toLocaleString()}</div>
          </div>
          <div className="rounded p-1.5" style={{ background: "var(--bg-surface)" }}>
            <div style={{ color: "var(--text-muted)" }}>缓存命中</div>
            <div className="tabular font-medium">{cacheRate}%</div>
          </div>
        </div>
        <div className="flex flex-wrap gap-1.5 pt-1">
          {!isAcp && (
            <>
              <button
                type="button"
                disabled={busyOp}
                onClick={() => void triggerCompact()}
                className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)" }}
              >
                压缩上下文
              </button>
              <button
                type="button"
                disabled={busyOp}
                onClick={() => void applyControl({ unfold: {} })}
                className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)" }}
              >
                展开折叠
              </button>
              <button
                type="button"
                disabled={busyOp}
                onClick={() => void applyControl({ reload: {} })}
                className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)" }}
              >
                <RefreshCw size={11} />
                重载配置
              </button>
            </>
          )}
          <button
            type="button"
            disabled={busyOp}
            onClick={() => void runRecap()}
            className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="生成阶段性回顾摘要 (/recap)"
          >
            <Sparkles size={11} />
            回顾
          </button>
          <button
            type="button"
            onClick={() => void exportSessionJson()}
            className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="导出会话归档 JSON (session/export)"
          >
            <Download size={11} />
            导出
          </button>
        </div>
        {recapText && (
          <div
            className="space-y-1 rounded border p-2 text-[11px]"
            style={{ background: "var(--bg-surface)", borderColor: "var(--border-subtle)" }}
          >
            <div className="flex items-center justify-between">
              <span className="font-medium" style={{ color: "var(--accent)" }}>
                阶段回顾
              </span>
              <button
                type="button"
                onClick={() => setRecapText(null)}
                className="text-[10px] hover:underline"
                style={{ color: "var(--text-muted)" }}
              >
                收起
              </button>
            </div>
            <div className="max-h-48 overflow-y-auto whitespace-pre-wrap break-words leading-relaxed">
              {recapText}
            </div>
          </div>
        )}
      </section>

      {/* Goal & Autonomous mode (Native only) */}
      {!isAcp && (
      <section
        className="space-y-2 rounded-md border p-2.5"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
      >
        <div className="flex items-center justify-between">
          <span className="inline-flex items-center gap-1 font-semibold">
            <Target size={12} />
            <span>目标与自主模式</span>
          </span>
          <button
            type="button"
            disabled={busyOp}
            onClick={() =>
              void applyControl(
                autoActive
                  ? { stop_auto: {} }
                  : {
                      start_auto: {
                        turns: Number(autoTurns) > 0 ? Number(autoTurns) : 20,
                        cost_usd: Number(autoCost) > 0 ? Number(autoCost) : null,
                      },
                    },
              )
            }
            className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px]"
            style={{
              background: autoActive ? "var(--warn-soft)" : "var(--bg-elevated)",
              color: autoActive ? "var(--warn)" : "var(--text-secondary)",
            }}
          >
            {autoActive ? <Square size={10} /> : <Play size={10} />}
            <span>
              {autoActive
                ? `停止${autoObj.budget?.overnight ? "夜间迭代" : "自主"} (${autoObj.turns_used ?? 0}/${autoObj.budget?.turns ?? "∞"})`
                : "开启自主"}
            </span>
          </button>
        </div>
        {autoActive && (
          <div
            className="mono tabular flex flex-wrap items-center gap-x-3 gap-y-0.5 rounded px-2 py-1 text-[10px]"
            style={{ background: "var(--bg-surface)", color: "var(--text-secondary)" }}
          >
            <span>
              {autoObj.budget?.overnight && autoObj.started_at && autoObj.budget.time_ms && (
                <>截止 {new Date(autoObj.started_at + autoObj.budget.time_ms).toLocaleString()} · </>
              )}
              轮次: {autoObj.turns_used ?? 0}/{autoObj.budget?.turns ?? "∞"}
            </span>
            <span>
              花费: ${(autoObj.spent_usd ?? 0).toFixed(4)}
              {autoObj.budget?.cost_usd != null ? ` / $${autoObj.budget.cost_usd}` : ""}
            </span>
          </div>
        )}
        {!autoActive && (
          <div className="grid grid-cols-2 gap-1.5 text-[11px]">
            <input
              value={autoTurns}
              onChange={(e) => setAutoTurns(e.target.value)}
              placeholder="自主轮次 (如 20)"
              className="tabular min-w-0 rounded border px-2 py-0.5"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)" }}
            />
            <input
              value={autoCost}
              onChange={(e) => setAutoCost(e.target.value)}
              placeholder="预算上限 USD（可选）"
              className="tabular min-w-0 rounded border px-2 py-0.5"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)" }}
            />
          </div>
        )}
        {goalObj?.text ? (
          <div className="space-y-1 rounded p-2" style={{ background: "var(--bg-surface)" }}>
            <div className="flex items-start justify-between gap-2">
              <div className="break-words font-medium">{goalObj.text}</div>
              <button
                type="button"
                onClick={() => void applyControl({ clear_goal: {} })}
                className="shrink-0 text-[11px] hover:underline"
                style={{ color: "var(--danger)" }}
              >
                清除
              </button>
            </div>
            {goalObj.check && (
              <div className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
                check: {goalObj.check}
              </div>
            )}
          </div>
        ) : (
          <div className="space-y-1">
            <div className="flex gap-1.5">
              <input
                value={goalInput}
                onChange={(e) => setGoalInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.nativeEvent.isComposing && goalInput.trim()) {
                    void applyControl({
                      set_goal: {
                        text: goalInput.trim(),
                        check: goalCheckInput.trim() || null,
                      },
                    });
                    setGoalInput("");
                    setGoalCheckInput("");
                  }
                }}
                placeholder="设定本会话目标..."
                className="min-w-0 flex-1 rounded border px-2 py-1 text-xs"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
              <button
                type="button"
                disabled={!goalInput.trim()}
                onClick={() => {
                  if (!goalInput.trim()) return;
                  void applyControl({
                    set_goal: {
                      text: goalInput.trim(),
                      check: goalCheckInput.trim() || null,
                    },
                  });
                  setGoalInput("");
                  setGoalCheckInput("");
                }}
                className="shrink-0 rounded border px-2 py-1 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-default)" }}
              >
                设定
              </button>
            </div>
            <input
              value={goalCheckInput}
              onChange={(e) => setGoalCheckInput(e.target.value)}
              placeholder="可选 --check 验证命令（如 cargo test）"
              className="mono w-full min-w-0 rounded border px-2 py-0.5 text-[11px]"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)" }}
            />
          </div>
        )}
      </section>
      )}

      {/* Phased Todo List */}
      <section
        className="space-y-2 rounded-md border p-2.5"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
      >
        <div className="flex items-center justify-between">
          <span className="inline-flex items-center gap-1 font-semibold">
            <CheckSquare size={12} />
            <span>待办清单</span>
          </span>
          <span className="tabular text-[11px]" style={{ color: "var(--text-muted)" }}>
            {todos.filter((t) => t.status === "done" || t.status === "completed").length}/{todos.length}
          </span>
        </div>

        {todoByPhase.map(([phase, list]) => {
          const collapsed = Boolean(collapsedPhases[phase]);
          const done = list.filter(
            (x) => x.item.status === "done" || x.item.status === "completed",
          ).length;
          return (
            <div key={phase} className="space-y-1">
              <button
                type="button"
                onClick={() => setCollapsedPhases((m) => ({ ...m, [phase]: !collapsed }))}
                className="flex w-full items-center gap-1 text-left text-[11px] font-medium"
                style={{ color: "var(--text-secondary)" }}
              >
                {collapsed ? <ChevronRight size={12} /> : <ChevronDown size={12} />}
                <span className="truncate">{phase}</span>
                <span className="tabular ml-auto" style={{ color: "var(--text-muted)" }}>
                  {done}/{list.length}
                </span>
              </button>
              {!collapsed &&
                list.map(({ item, index }) => {
                  const isDone = item.status === "done" || item.status === "completed";
                  return (
                  <div
                    key={`todo-${sessionId}-${item.id ?? index}`}
                    className="group flex items-start gap-1.5 rounded px-1.5 py-1 hover:bg-[var(--bg-hover)]"
                  >
                    <button
                      type="button"
                      onClick={() => cycleTodoStatus(index)}
                      className="mt-0.5 inline-flex min-h-6 min-w-6 shrink-0 items-center justify-center rounded border px-1.5 py-0.5 text-[11px] sm:min-h-0 sm:min-w-0 sm:px-1 sm:py-0 sm:text-[10px]"
                      style={{
                        borderColor: isDone
                          ? "var(--ok)"
                          : item.status === "in_progress"
                            ? "var(--accent)"
                            : "var(--border-strong)",
                        color: isDone
                          ? "var(--ok)"
                          : item.status === "in_progress"
                            ? "var(--accent)"
                            : "var(--text-muted)",
                      }}
                      title="点击切换状态"
                    >
                      {isDone ? "✓" : item.status === "in_progress" ? "…" : "○"}
                    </button>
                    <div className="min-w-0 flex-1 break-words">
                      <span className={isDone ? "line-through opacity-60" : ""}>{item.text}</span>
                      <textarea
                        key={item.notes}
                        rows={1}
                        aria-label="验收备注"
                        placeholder="验收备注"
                        defaultValue={item.notes}
                        onBlur={(e) => {
                          const notes = e.target.value.trim();
                          if (notes !== (item.notes ?? "")) {
                            void saveTodos(todos.map((t, i) => (i === index ? { ...t, notes } : t)));
                          }
                        }}
                        className="block w-full resize-y bg-transparent text-[11px]"
                        style={{ color: "var(--text-secondary)" }}
                      />
                    </div>
                    <button
                      type="button"
                      onClick={() => deleteTodo(index)}
                      className="hidden shrink-0 rounded p-1 hover:bg-[var(--bg-active)] group-hover:inline-flex [@media(hover:none)]:inline-flex sm:p-0.5"
                      style={{ color: "var(--danger)" }}
                      title="删除"
                    >
                      <Trash2 size={11} />
                    </button>
                  </div>
                  );
                })}
            </div>
          );
        })}

        <div className="space-y-1 pt-1">
          <div className="flex gap-1">
            <input
              value={newTodoText}
              onChange={(e) => setNewTodoText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing) addTodo();
              }}
              placeholder="新增待办..."
              className="min-w-0 flex-1 rounded border px-2 py-1 text-xs"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
            />
            <button
              type="button"
              onClick={addTodo}
              disabled={!newTodoText.trim()}
              className="inline-flex shrink-0 items-center rounded border px-2 py-1 hover:bg-[var(--bg-hover)] disabled:opacity-40"
              style={{ borderColor: "var(--border-default)" }}
              title="添加"
            >
              <Plus size={12} />
            </button>
          </div>
          <input
            value={newTodoPhase}
            onChange={(e) => setNewTodoPhase(e.target.value)}
            placeholder="阶段名（可选）"
            className="w-full min-w-0 rounded border px-2 py-1 text-[11px]"
            style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)" }}
          />
          <input
            value={newTodoNotes}
            onChange={(e) => setNewTodoNotes(e.target.value)}
            placeholder="验收备注（可选）"
            className="w-full min-w-0 rounded border px-2 py-1 text-[11px]"
            style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)" }}
          />
        </div>
      </section>

      {/* Workspace Trust & Worktree */}
      <section
        className="space-y-2 rounded-md border p-2.5"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
      >
        <div className="flex items-center justify-between">
          <span className="font-semibold">工作区信任</span>
          <span
            className="rounded px-1.5 py-0.5 text-[10px]"
            style={{
              background:
                trustData?.trust === "trusted" ? "var(--ok-soft)" : "var(--warn-soft)",
              color: trustData?.trust === "trusted" ? "var(--ok)" : "var(--warn)",
            }}
          >
            {trustData?.trust ?? "checking"}
          </span>
        </div>
        <div className="mono break-all text-[11px]" style={{ color: "var(--text-secondary)" }}>
          {workspace}
        </div>
        <div className="flex gap-1.5">
          {trustData?.trust !== "trusted" ? (
            <button
              type="button"
              onClick={() => void toggleTrust(true)}
              className="rounded border px-2 py-1 text-[11px]"
              style={{ borderColor: "var(--ok)", color: "var(--ok)" }}
            >
              信任此项目
            </button>
          ) : (
            <button
              type="button"
              onClick={() => void toggleTrust(false)}
              className="rounded border px-2 py-1 text-[11px]"
              style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
            >
              取消信任
            </button>
          )}
        </div>

        {(() => {
          const showWorktreeObj =
            show.worktree && typeof show.worktree === "object"
              ? (show.worktree as Record<string, unknown>)
              : null;
          const activeWorktree =
            worktree && Boolean(worktree.workspace)
              ? worktree
              : showWorktreeObj
                ? showWorktreeObj
                : show.worktree
                  ? { workspace: String(show.worktree) }
                  : null;
          if (!activeWorktree) {
            const branch = gitStatus?.branch ?? "";
            const isFeatureBranch =
              Boolean(gitStatus?.is_repo) &&
              Boolean(branch) &&
              !["main", "master", "HEAD"].includes(branch) &&
              ((gitStatus?.ahead ?? 0) > 0 || (gitStatus?.commits?.length ?? 0) > 0);
            if (!isFeatureBranch) return null;
            return (
              <div className="mt-2 border-t pt-2" style={{ borderColor: "var(--border-subtle)" }}>
                <PrStatusCard
                  sessionId={sessionId}
                  workspace={workspace}
                  branch={branch}
                  ahead={gitStatus?.ahead ?? 0}
                  isWorktree={false}
                />
              </div>
            );
          }
          const wtBranch = String(activeWorktree.branch ?? "");
          const wtBaseBranch = String(activeWorktree.base_branch ?? "").trim();
          const wtBase = wtBaseBranch || String(activeWorktree.base ?? "").trim();
          const wtAhead =
            typeof activeWorktree.ahead === "number"
              ? activeWorktree.ahead
              : Array.isArray(activeWorktree.unmerged)
                ? activeWorktree.unmerged.filter(Boolean).length
                : 0;
          const wtDirty = Boolean(activeWorktree.dirty);
          const prUrl =
            githubRepo && wtAhead > 0 && wtBranch
              ? `https://github.com/${githubRepo.owner}/${githubRepo.repo}/compare/${encodeURIComponent(wtBase || "main")}...${encodeURIComponent(wtBranch)}?expand=1`
              : null;

          return (
            <div className="mt-2 space-y-2 border-t pt-2" style={{ borderColor: "var(--border-subtle)" }}>
              <div className="flex flex-wrap items-center justify-between gap-1 font-semibold">
                <span className="inline-flex items-center gap-1">
                  <GitBranch size={12} />
                  <span>隔离 Worktree</span>
                </span>
                <div className="flex flex-wrap items-center gap-1 font-normal">
                  <span
                    className="tabular rounded px-1.5 py-0.5 text-[10px]"
                    style={{
                      background: wtAhead > 0 ? "var(--accent-soft)" : "var(--bg-elevated)",
                      color: wtAhead > 0 ? "var(--accent)" : "var(--text-muted)",
                    }}
                  >
                    {wtAhead} commits ahead
                  </span>
                  {wtDirty && (
                    <span
                      className="rounded px-1.5 py-0.5 text-[10px]"
                      style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
                    >
                      有未提交改动
                    </span>
                  )}
                </div>
              </div>
              <div className="space-y-0.5">
                {wtBranch && (
                  <div className="flex items-center justify-between gap-1.5">
                    <span
                      className="mono truncate font-medium"
                      style={{ color: "var(--text-primary)" }}
                      title={wtBranch}
                    >
                      {wtBranch}
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        void copyText(wtBranch).then((ok) => {
                          if (ok) pushToast("ok", `已复制分支名: ${wtBranch}`);
                          else pushToast("warn", "无法写入剪贴板");
                        });
                      }}
                      className="inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
                      title="复制分支名"
                    >
                      <Copy size={10} />
                      <span>复制分支名</span>
                    </button>
                  </div>
                )}
                {Boolean(activeWorktree.workspace) && (
                  <div className="mono break-all text-[10px]" style={{ color: "var(--text-muted)" }}>
                    {String(activeWorktree.workspace)}
                  </div>
                )}
              </div>
              <PrStatusCard
                sessionId={sessionId}
                workspace={String(activeWorktree.workspace || workspace)}
                branch={wtBranch || undefined}
                baseBranch={wtBaseBranch || undefined}
                ahead={wtAhead}
                isWorktree
                fallbackCompareUrl={prUrl}
                onWorktreeRemoved={() => {
                  syncWorktreeRemovedState();
                }}
              />
              <div className="flex flex-wrap items-center gap-1.5">
                {!prUrl && (
                  <button
                    type="button"
                    onClick={() => {
                      setTerminalDockOpen(true);
                      if (wtBranch) {
                        pushToast("info", `已打开终端，可执行 git merge ${wtBranch}`);
                      }
                    }}
                    className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
                  >
                    <Terminal size={11} />
                    <span>在终端中合并</span>
                  </button>
                )}
                {confirmRemoveWorktree ? (
                  <>
                    <button
                      type="button"
                      disabled={busyOp}
                      onClick={() => void removeWorktree(false)}
                      className="rounded px-2 py-0.5 text-[11px] font-medium disabled:opacity-50"
                      style={{ background: "var(--warn)", color: "var(--text-inverse)" }}
                    >
                      确认移除?
                    </button>
                    <button
                      type="button"
                      onClick={() => setConfirmRemoveWorktree(false)}
                      className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                    >
                      取消
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    disabled={busyOp}
                    onClick={() => {
                      setConfirmForceWorktree(false);
                      setConfirmRemoveWorktree(true);
                    }}
                    className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    移除 Worktree
                  </button>
                )}
                {confirmForceWorktree ? (
                  <>
                    <button
                      type="button"
                      disabled={busyOp}
                      onClick={() => {
                        setConfirmForceWorktree(false);
                        void removeWorktree(true);
                      }}
                      className="rounded px-2 py-0.5 text-[11px] font-medium disabled:opacity-50"
                      style={{ background: "var(--danger)", color: "var(--text-inverse)" }}
                    >
                      确认强制删除?
                    </button>
                    <button
                      type="button"
                      onClick={() => setConfirmForceWorktree(false)}
                      className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                    >
                      取消
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    disabled={busyOp}
                    onClick={() => {
                      setConfirmRemoveWorktree(false);
                      setConfirmForceWorktree(true);
                    }}
                    className="rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--danger-soft)] disabled:opacity-50"
                    style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
                  >
                    强制删除
                  </button>
                )}
              </div>
            </div>
          );
        })()}
      </section>

      {/* Active Persistent Watches */}
      {(watchesData?.watches?.length ?? 0) > 0 && (
        <section
          className="space-y-2 rounded-md border p-2.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="flex items-center justify-between">
            <span className="inline-flex items-center gap-1 font-semibold">
              <Eye size={12} />
              <span>持久回调 (Watches)</span>
            </span>
            <span className="tabular text-[11px]" style={{ color: "var(--text-muted)" }}>
              {watchesData!.watches.length}
            </span>
          </div>
          <div className="space-y-1">
            {watchesData!.watches.map((w) => (
              <div
                key={w.id}
                className="flex items-start justify-between gap-2 rounded p-1.5"
                style={{ background: "var(--bg-surface)" }}
              >
                <div className="min-w-0">
                  <div className="mono truncate font-medium" style={{ color: "var(--accent)" }}>
                    {w.target} · {w.on_kinds}
                  </div>
                  {w.prompt && (
                    <div className="line-clamp-2 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      {w.prompt}
                    </div>
                  )}
                </div>
                <button
                  type="button"
                  onClick={() => void removeWatch(w.id)}
                  className="shrink-0 rounded p-1 hover:bg-[var(--danger-soft)]"
                  style={{ color: "var(--danger)" }}
                  title="取消回调"
                >
                  <Trash2 size={11} />
                </button>
              </div>
            ))}
          </div>
        </section>
      )}
    </div>
  );
};
