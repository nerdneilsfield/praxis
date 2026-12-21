import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot, Command, GitFork, Loader2, Search, X } from "lucide-react";
import { rpc } from "../../rpc/client";
import type { SearchHit } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";
import { SLASH_COMMANDS } from "../chat/slashCommands";

const ModalShell: React.FC<{
  title: string;
  onClose: () => void;
  wide?: boolean;
  children: React.ReactNode;
}> = ({ title, onClose, wide, children }) => (
  <div
    className="fixed inset-0 z-40 flex items-start justify-center p-4 pt-14 sm:p-6 sm:pt-16"
    style={{ background: "rgba(0,0,0,0.62)" }}
    onClick={onClose}
  >
    <div
      className={`flex max-h-[80vh] w-full flex-col overflow-hidden rounded-lg border ${wide ? "max-w-3xl" : "max-w-xl"}`}
      style={{
        background: "var(--bg-surface)",
        borderColor: "var(--border-strong)",
        boxShadow: "var(--shadow-popover)",
      }}
      onClick={(e) => e.stopPropagation()}
    >
      <div
        className="flex items-center justify-between border-b px-4 py-2.5 text-sm font-semibold"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <span>{title}</span>
        <button
          type="button"
          onClick={onClose}
          className="rounded p-1 hover:bg-[var(--bg-hover)]"
          aria-label="关闭"
        >
          <X size={15} />
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">{children}</div>
    </div>
  </div>
);

export const Modals: React.FC<{
  onJumpToSeq: (sessionId: string, seq: number) => void;
  onRunSlashCommand: (cmdText: string) => void;
}> = ({ onJumpToSeq, onRunSlashCommand }) => {
  const queryClient = useQueryClient();
  const activeModal = useAppStore((s) => s.activeModal);
  const setActiveModal = useAppStore((s) => s.setActiveModal);
  const activeSessionId = useAppStore((s) => s.activeSessionId);
  const selectedWorkspace = useAppStore((s) => s.selectedWorkspace);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const selectSession = useAppStore((s) => s.selectSession);
  const pushToast = useAppStore((s) => s.pushToast);

  const [paletteQuery, setPaletteQuery] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [searchKinds, setSearchKinds] = useState<string[]>([]);
  const [searchHits, setSearchHits] = useState<SearchHit[]>([]);
  const [searching, setSearching] = useState(false);
  const [statusTab, setStatusTab] = useState<"daemon" | "doctor" | "mcp" | "skills" | "logs">("daemon");

  const { data: sessionsData } = useQuery({
    queryKey: ["sessions"],
    queryFn: () => rpc.call("sessions/list", { all: true }),
    enabled: activeModal === "palette",
  });

  const { data: profilesData } = useQuery({
    queryKey: ["profiles"],
    queryFn: () => rpc.call("agents/profiles", {}),
    enabled: activeModal === "new-acp",
  });

  const { data: workspacesData } = useQuery({
    queryKey: ["workspaces"],
    queryFn: () => rpc.call("workspace/list", {}),
    enabled: activeModal === "new-acp",
  });

  const { data: outlineData } = useQuery({
    queryKey: ["outline", activeSessionId],
    queryFn: () =>
      rpc.call("session/historyPage", {
        session_id: activeSessionId!,
        outline: true,
        limit: 100,
      }),
    enabled: activeModal === "outline" && Boolean(activeSessionId),
  });

  const { data: daemonStatus } = useQuery({
    queryKey: ["daemon-status"],
    queryFn: () => rpc.call("daemon/status", {}),
    enabled: activeModal === "status" && statusTab === "daemon",
  });

  const { data: doctorData } = useQuery({
    queryKey: ["doctor", selectedWorkspace ?? defaultWorkspace],
    queryFn: () =>
      rpc.call("doctor/run", {
        workspace: selectedWorkspace ?? defaultWorkspace ?? undefined,
        session_id: activeSessionId ?? undefined,
      }),
    enabled: activeModal === "status" && statusTab === "doctor",
  });

  const { data: mcpData } = useQuery({
    queryKey: ["mcp-list", selectedWorkspace ?? defaultWorkspace],
    queryFn: () =>
      rpc.call("mcp/list", { workspace: selectedWorkspace ?? defaultWorkspace ?? undefined }),
    enabled: activeModal === "status" && statusTab === "mcp",
  });

  const { data: skillsData } = useQuery({
    queryKey: ["skills-list", selectedWorkspace ?? defaultWorkspace],
    queryFn: () =>
      rpc.call("skills/list", { workspace: selectedWorkspace ?? defaultWorkspace ?? undefined }),
    enabled: activeModal === "status" && statusTab === "skills",
  });

  const { data: logsData } = useQuery({
    queryKey: ["daemon-logs"],
    queryFn: () => rpc.call("daemon/logs", { lines: 120 }),
    enabled: activeModal === "status" && statusTab === "logs",
  });

  const paletteFiltered = useMemo(() => {
    const q = paletteQuery.trim().toLowerCase();
    const cmds = SLASH_COMMANDS.filter(
      (c) => !q || c.name.includes(q) || c.desc.toLowerCase().includes(q),
    );
    const sessions = (sessionsData?.sessions ?? []).filter(
      (s) =>
        !q ||
        (s.name || "").toLowerCase().includes(q) ||
        s.title.toLowerCase().includes(q) ||
        s.session_id.toLowerCase().includes(q),
    );
    return { cmds: cmds.slice(0, 12), sessions: sessions.slice(0, 8) };
  }, [paletteQuery, sessionsData]);

  if (!activeModal) return null;

  const close = () => setActiveModal(null);

  if (activeModal === "palette") {
    return (
      <ModalShell title="命令面板 (Cmd+K)" onClose={close}>
        <div className="border-b p-3" style={{ borderColor: "var(--border-subtle)" }}>
          <div className="relative">
            <Command
              size={14}
              className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
              style={{ color: "var(--text-muted)" }}
            />
            <input
              autoFocus
              value={paletteQuery}
              onChange={(e) => setPaletteQuery(e.target.value)}
              placeholder="搜索命令或跳转会话..."
              className="w-full rounded-md border py-1.5 pl-8 pr-3 text-sm"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
            />
          </div>
        </div>
        <div className="p-2 text-xs">
          <div className="px-2 py-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
            斜杠命令
          </div>
          {paletteFiltered.cmds.map((c) => (
            <button
              key={c.name}
              type="button"
              onClick={() => {
                close();
                if (c.needsArg && activeSessionId) {
                  useAppStore.getState().setDraftText(activeSessionId, `${c.name} `);
                } else {
                  onRunSlashCommand(c.name);
                }
              }}
              className="flex w-full items-center justify-between rounded px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
            >
              <span className="mono font-medium" style={{ color: "var(--accent)" }}>
                {c.usage}
              </span>
              <span style={{ color: "var(--text-secondary)" }}>{c.desc}</span>
            </button>
          ))}

          {paletteFiltered.sessions.length > 0 && (
            <>
              <div className="mt-2 px-2 py-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
                切换会话
              </div>
              {paletteFiltered.sessions.map((s) => (
                <button
                  key={s.session_id}
                  type="button"
                  onClick={() => {
                    selectSession(s.session_id);
                    close();
                  }}
                  className="flex w-full items-center justify-between rounded px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <span className="truncate font-medium">
                    {s.name || s.title || s.session_id.slice(0, 8)}
                  </span>
                  <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                    {s.state}
                  </span>
                </button>
              ))}
            </>
          )}
        </div>
      </ModalShell>
    );
  }

  if (activeModal === "search") {
    const runSearch = async () => {
      if (!searchQuery.trim()) return;
      setSearching(true);
      try {
        const res = await rpc.call("session/search", {
          query: searchQuery.trim(),
          kinds: searchKinds.length > 0 ? searchKinds : undefined,
          limit: 40,
        });
        setSearchHits(res.items);
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      } finally {
        setSearching(false);
      }
    };

    return (
      <ModalShell title="全局历史搜索 (FTS5)" onClose={close} wide>
        <div className="space-y-2 border-b p-3" style={{ borderColor: "var(--border-subtle)" }}>
          <div className="flex gap-2">
            <div className="relative flex-1">
              <Search
                size={14}
                className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                autoFocus
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void runSearch();
                }}
                placeholder='支持中文分词、短语 "exact"、排除词 -noise...'
                className="w-full rounded-md border py-1.5 pl-8 pr-3 text-sm"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              />
            </div>
            <button
              type="button"
              disabled={searching}
              onClick={() => void runSearch()}
              className="inline-flex items-center gap-1 rounded-md px-3 py-1.5 text-xs font-medium"
              style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
            >
              {searching && <Loader2 size={12} className="animate-spin" />}
              <span>搜索</span>
            </button>
          </div>
          <div className="flex flex-wrap gap-1.5 text-xs">
            {["question", "answer", "report", "error"].map((k) => {
              const active = searchKinds.includes(k);
              return (
                <button
                  key={k}
                  type="button"
                  onClick={() =>
                    setSearchKinds((prev) =>
                      active ? prev.filter((x) => x !== k) : [...prev, k],
                    )
                  }
                  className="rounded border px-2 py-0.5 text-[11px]"
                  style={{
                    borderColor: active ? "var(--accent)" : "var(--border-subtle)",
                    background: active ? "var(--accent-soft)" : "transparent",
                    color: active ? "var(--accent)" : "var(--text-secondary)",
                  }}
                >
                  {k}
                </button>
              );
            })}
          </div>
        </div>
        <div className="divide-y p-2 text-xs" style={{ borderColor: "var(--border-subtle)" }}>
          {searchHits.length === 0 ? (
            <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
              输入关键词后按 Enter 搜索历史事件，点击命中项按窗口跳转。
            </div>
          ) : (
            searchHits.map((hit) => (
              <button
                key={`${hit.session_id}-${hit.seq}`}
                type="button"
                onClick={() => {
                  close();
                  onJumpToSeq(hit.session_id, hit.seq);
                }}
                className="block w-full rounded p-2.5 text-left hover:bg-[var(--bg-hover)]"
              >
                <div className="mb-1 flex items-center justify-between text-[11px]">
                  <span className="font-semibold" style={{ color: "var(--accent)" }}>
                    {hit.name || hit.session_id.slice(0, 8)} · {hit.kind}
                  </span>
                  <span className="mono tabular" style={{ color: "var(--text-muted)" }}>
                    #{hit.seq} · {hit.at.slice(0, 19).replace("T", " ")}
                  </span>
                </div>
                <div className="line-clamp-3 whitespace-pre-wrap" style={{ color: "var(--text-primary)" }}>
                  {hit.snippet}
                </div>
              </button>
            ))
          )}
        </div>
      </ModalShell>
    );
  }

  if (activeModal === "new-acp") {
    const profiles = profilesData?.profiles ?? [];
    const targetWs =
      selectedWorkspace || defaultWorkspace || workspacesData?.workspaces?.[0] || "";
    const createAcp = async (profileName: string) => {
      if (!targetWs) {
        pushToast("warn", "没有可用工作区");
        return;
      }
      try {
        const res = await rpc.call("session/create", {
          workspace: targetWs,
          backend: "acp",
          profile: profileName,
        });
        selectSession(res.session_id);
        void queryClient.invalidateQueries({ queryKey: ["sessions"] });
        close();
        pushToast("ok", `已创建 ACP 会话 [${profileName}]`);
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      }
    };

    return (
      <ModalShell title="新建外部 ACP Agent 会话" onClose={close}>
        <div className="space-y-2 p-3 text-xs">
          <div style={{ color: "var(--text-secondary)" }}>
            工作区: <span className="mono">{targetWs || "未指定"}</span>
          </div>
          {profiles.length === 0 ? (
            <div className="rounded border p-4 text-center" style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}>
              尚未在 <code className="mono">config.toml</code> 中配置{" "}
              <code className="mono">[agents.profiles.&lt;name&gt;]</code>。
            </div>
          ) : (
            profiles.map((p) => (
              <button
                key={p.id}
                type="button"
                onClick={() => void createAcp(p.id)}
                className="flex w-full items-center justify-between rounded-md border p-3 text-left hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)" }}
              >
                <div className="flex items-center gap-2">
                  <Bot size={16} style={{ color: "var(--accent)" }} />
                  <div>
                    <div className="font-semibold">{p.name || p.id}</div>
                    <div className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {p.id} · {p.command}
                    </div>
                  </div>
                </div>
                <span className="rounded px-2 py-0.5 text-[11px]" style={{ background: "var(--accent-soft)", color: "var(--accent)" }}>
                  启动
                </span>
              </button>
            ))
          )}
        </div>
      </ModalShell>
    );
  }

  if (activeModal === "outline" && activeSessionId) {
    const events = outlineData?.events ?? [];
    const forkAtTurn = async (turnId: string) => {
      try {
        const res = await rpc.call("session/fork", {
          session_id: activeSessionId,
          turn_id: turnId,
          boundary: "after",
        });
        selectSession(res.session_id);
        close();
        pushToast("ok", `已从回合 ${turnId} 分叉新会话`);
      } catch (err) {
        pushToast("error", err instanceof Error ? err.message : String(err));
      }
    };

    return (
      <ModalShell title="会话回复大纲 (/outline)" onClose={close} wide>
        <div className="divide-y p-2 text-xs" style={{ borderColor: "var(--border-subtle)" }}>
          {events.length === 0 ? (
            <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
              本会话暂无已完成回复。
            </div>
          ) : (
            events.map((ev) => {
              const p = (ev.payload ?? {}) as Record<string, unknown>;
              const text = String(p.text ?? "").trim();
              return (
                <div
                  key={ev.seq}
                  className="flex items-start justify-between gap-2 rounded p-2.5 hover:bg-[var(--bg-hover)]"
                >
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onJumpToSeq(activeSessionId, ev.seq);
                    }}
                    className="min-w-0 flex-1 text-left"
                  >
                    <div className="mono mb-0.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
                      #{ev.seq} · turn {ev.turn_id}
                    </div>
                    <div className="line-clamp-2 whitespace-pre-wrap">{text || "(空回复)"}</div>
                  </button>
                  <button
                    type="button"
                    onClick={() => void forkAtTurn(ev.turn_id)}
                    className="inline-flex shrink-0 items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-elevated)]"
                    style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                    title="从此处分叉会话"
                  >
                    <GitFork size={11} />
                    分叉
                  </button>
                </div>
              );
            })
          )}
        </div>
      </ModalShell>
    );
  }

  if (activeModal === "status") {
    return (
      <ModalShell title="系统状态与诊断 (/status · /doctor)" onClose={close} wide>
        <div className="flex gap-1 border-b px-3 py-2 text-xs" style={{ borderColor: "var(--border-subtle)" }}>
          {(
            [
              ["daemon", "Daemon"],
              ["doctor", "Doctor"],
              ["mcp", "MCP"],
              ["skills", "Skills"],
              ["logs", "日志"],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setStatusTab(id)}
              className="rounded px-2.5 py-1"
              style={{
                background: statusTab === id ? "var(--accent-soft)" : "transparent",
                color: statusTab === id ? "var(--accent)" : "var(--text-secondary)",
              }}
            >
              {label}
            </button>
          ))}
        </div>
        <div className="p-3 text-xs">
          {statusTab === "logs" ? (
            <pre
              className="mono m-0 max-h-[55vh] overflow-auto whitespace-pre-wrap rounded border p-3 text-[11px] leading-relaxed"
              style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
            >
              {(logsData?.lines ?? []).join("\n") || "暂无日志"}
            </pre>
          ) : (
            <pre
              className="mono m-0 max-h-[55vh] overflow-auto whitespace-pre-wrap rounded border p-3 text-[11px] leading-relaxed"
              style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
            >
              {JSON.stringify(
                statusTab === "daemon"
                  ? daemonStatus
                  : statusTab === "doctor"
                    ? doctorData
                    : statusTab === "mcp"
                      ? mcpData
                      : skillsData,
                null,
                2,
              ) ?? "加载中..."}
            </pre>
          )}
        </div>
      </ModalShell>
    );
  }

  // Help modal
  return (
    <ModalShell title="快捷键与命令帮助" onClose={close}>
      <div className="space-y-4 p-4 text-xs">
        <div>
          <div className="mb-1.5 font-semibold">全局快捷键</div>
          <div className="grid grid-cols-2 gap-1.5">
            {[
              ["Cmd/Ctrl + K", "命令面板 (/palette)"],
              ["Cmd/Ctrl + Shift + F", "全局历史搜索 (/search)"],
              ["Cmd/Ctrl + B", "收起/展开左侧会话栏"],
              ["Cmd/Ctrl + \\", "收起/展开右侧工作台"],
              ["Ctrl + O", "循环切换详情档位（纯对话/精简/折叠/轻度/全量）"],
              ["Ctrl + G", "切换多会话看板 (/board)"],
              ["Escape", "关闭当前弹窗"],
            ].map(([k, desc]) => (
              <div
                key={k}
                className="flex items-center justify-between rounded border px-2 py-1.5"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <span className="mono font-medium" style={{ color: "var(--accent)" }}>
                  {k}
                </span>
                <span style={{ color: "var(--text-secondary)" }}>{desc}</span>
              </div>
            ))}
          </div>
        </div>
        <div>
          <div className="mb-1.5 font-semibold">常用斜杠命令</div>
          <div className="max-h-72 space-y-1 overflow-y-auto">
            {SLASH_COMMANDS.map((c) => (
              <div key={c.name} className="flex justify-between gap-2 py-0.5">
                <span className="mono" style={{ color: "var(--accent)" }}>
                  {c.usage}
                </span>
                <span style={{ color: "var(--text-secondary)" }}>{c.desc}</span>
              </div>
            ))}
          </div>
        </div>
      </div>
    </ModalShell>
  );
};
