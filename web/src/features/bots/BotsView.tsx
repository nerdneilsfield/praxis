import { BotDelivery } from "./BotDelivery";
import { BotTasks } from "./BotTasks";
import { BotHistory } from "./BotHistory";
import { BotSchedules } from "./BotSchedules";
import { botName, needsAttention, roles, status } from "./botModel";
import { createPortal } from "react-dom";
import { usePopoverAnchor } from "../../components/HeaderTools";
import { useAppStore, useSuspendNativeBrowser } from "../../stores/app";
import {
  ArrowLeftRight,
  CalendarClock,
  Ellipsis,
  Copy,
  History,
  Network,
  Pin,
  PinOff,
  Search,
  Sunrise,
  Telescope,
  ListChecks,
  Waypoints,
} from "lucide-react";
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Archive, ArchiveRestore, Bot, ChevronLeft, Pencil, Plus, Shield, X } from "lucide-react";
import { rpc } from "../../rpc/connection";
import { PermissionControls, WorkspaceTrust } from "../overview/Permissions";
import type { BotScope, ControlOp, SessionSummary } from "../../rpc/types.generated";

interface BotsViewProps {
  bots: SessionSummary[];
  chats: SessionSummary[];
  onJump: (id: string, seq: number) => void;
  active?: SessionSummary;
  workspace: string;
  children: (openPermissions: () => void) => ReactNode;
}

interface BotEditor {
  firstTask?: string;
  sessionId?: string;
  name: string;
  instructions: string;
  workspace?: string;
}

function botHref(sessionId: string) {
  return `#/bots/${encodeURIComponent(sessionId)}`;
}

export function BotsView({ bots, chats, onJump, active, workspace, children }: BotsViewProps) {
  const queryClient = useQueryClient();
  const [panel, setPanel] = useState<
    "permissions" | "history" | "tasks" | "schedules" | "receive" | "deliver" | null
  >(null);
  const [query, setQuery] = useState("");
  const [attentionOnly, setAttentionOnly] = useState(false);
  const remoteHost = useAppStore((s) => s.remoteHost);
  const pins = useAppStore((s) => s.pinnedSessions);
  const togglePin = useAppStore((s) => s.togglePinnedSession);
  const [editor, setEditor] = useState<BotEditor | null>(null);
  const [showArchived, setShowArchived] = useState(false);
  const [scope, setScope] = useState<BotScope>("global");

  const [toolsOpen, setToolsOpen] = useState(false);
  const toolsButton = useRef<HTMLButtonElement>(null);
  const toolsMenu = useRef<HTMLDivElement>(null);
  const toolsStyle = usePopoverAnchor(toolsOpen, toolsButton, toolsMenu, 232, () => setToolsOpen(false));
  useSuspendNativeBrowser(toolsOpen);
  const activeScope = active?.bot_scope;

  useEffect(() => {
    setPanel(null);
    setToolsOpen(false);
    if (activeScope) setScope(activeScope);
  }, [active?.session_id, activeScope]);

  const visibleBots = bots.filter((bot) =>
    scope === "global"
      ? bot.bot_scope !== "workspace"
      : Boolean(workspace) && bot.bot_scope === "workspace" && bot.workspace === workspace,
  );

  const available = visibleBots
    .filter((bot) => !bot.archived_at)
    .sort(
      (a, b) =>
        Number(pins.includes(b.session_id)) - Number(pins.includes(a.session_id)) ||
        Number(b.waiting) - Number(a.waiting),
    );
  const attention = available.filter(needsAttention);
  const matches = (bot: SessionSummary) =>
    [botName(bot), bot.bot_instructions, bot.session_id].some((v) =>
      v?.toLowerCase().includes(query.toLowerCase().trim()),
    );
  const listed = (attentionOnly ? attention : available).filter(matches);
  const archived = visibleBots.filter((bot) => bot.archived_at).filter(matches);

  function selectScope(next: BotScope) {
    if (next === scope) return;
    setScope(next);
    setQuery("");
    setAttentionOnly(false);
    setShowArchived(false);
    if (active) window.location.hash = "#/bots";
  }

  const save = useMutation({
    mutationFn: async (draft: BotEditor) => {
      const name = draft.name.trim();
      const instructions = draft.instructions;

      if (draft.sessionId) {
        await rpc.call("bot/update", {
          session_id: draft.sessionId,
          name,
          instructions,
        });
        return draft.sessionId;
      }

      const params = {
        name,
        instructions,
        ...(draft.workspace ? { workspace: draft.workspace } : {}),
      };
      const result = await rpc.call("bot/create", params);
      return result.session_id;
    },
    onSuccess: async (sessionId, draft) => {
      if (!draft.sessionId && draft.firstTask?.trim()) {
        useAppStore.getState().appendToDraft(sessionId, draft.firstTask.trim());
      }
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      setEditor(null);
      setQuery("");
      setAttentionOnly(false);
      window.location.hash = botHref(sessionId);
    },
  });

  const archive = useMutation({
    mutationFn: async ({ sessionId, archived }: { sessionId: string; archived: boolean }) => {
      await rpc.call("session/archive", {
        session_id: sessionId,
        archived,
      });
    },
    onSuccess: async (_, { sessionId, archived }) => {
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });

      if (window.location.hash !== botHref(sessionId)) return;

      if (archived) {
        window.location.hash = "#/bots";
      }
    },
  });

  function createBot(role?: Pick<BotEditor, "name" | "instructions">, source?: SessionSummary) {
    save.reset();
    setEditor({
      name: role?.name ?? "",
      instructions: role?.instructions ?? "",
      workspace: source
        ? source.bot_scope === "workspace"
          ? source.workspace
          : undefined
        : scope === "workspace"
          ? workspace
          : undefined,
    });
  }

  function editBot(bot: SessionSummary) {
    save.reset();
    setEditor({
      sessionId: bot.session_id,
      name: botName(bot),
      instructions: bot.bot_instructions ?? "",
    });
  }

  function submitEditor(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!editor?.name.trim() || save.isPending) return;
    save.mutate(editor);
  }

  function templates() {
    return (
      <div className="grid gap-2 sm:grid-cols-2">
        {roles.map((role, i) => {
          const Icon = [Sunrise, Telescope, Waypoints, ListChecks][i];
          return (
            <button
              key={role.name}
              onClick={() => createBot(role)}
              className="group flex items-start gap-3 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3 text-left hover:border-[var(--signal)] sm:p-4"
            >
              <Icon size={18} className="mt-0.5 shrink-0 text-[var(--signal)]" />
              <span>
                <strong className="text-sm font-medium">{role.name}</strong>
                <span className="mt-1 block text-xs leading-5 text-[var(--text-muted)]">{role.summary}</span>
              </span>
            </button>
          );
        })}
      </div>
    );
  }

  function renderBot(bot: SessionSummary) {
    const selected = active?.session_id === bot.session_id;

    return (
      <a
        key={bot.session_id}
        href={botHref(bot.session_id)}
        aria-current={selected ? "page" : undefined}
        className="flex min-w-0 items-start gap-2.5 rounded-lg px-2.5 py-2.5 transition-colors hover:bg-black/5 dark:hover:bg-white/5"
        style={{
          backgroundColor: selected ? "color-mix(in srgb, var(--signal) 12%, transparent)" : undefined,
          color: selected ? "var(--signal)" : "inherit",
        }}
      >
        <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-[var(--signal-soft)] text-sm font-semibold text-[var(--signal)]">
          {Array.from(botName(bot))[0]}
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5 text-sm font-medium">
            <span className="truncate">{botName(bot)}</span>
            {pins.includes(bot.session_id) && <Pin size={12} aria-label="已置顶" />}
            {bot.unread_count > 0 && (
              <span className="ml-auto rounded-full bg-[var(--signal-soft)] px-1.5 text-xs text-[var(--signal)]">
                {bot.unread_count} 未读
              </span>
            )}
          </div>
          <span
            className={`text-xs ${bot.waiting ? "text-[var(--warn)]" : bot.failed || bot.blocked ? "text-[var(--danger)]" : bot.state === "running" ? "text-[var(--signal)]" : "text-[var(--text-muted)]"}`}
          >
            {status(bot)}
            {bot.pending > 0 && ` · ${bot.pending} 排队`}
          </span>
          <div className="mt-0.5 truncate text-xs leading-5" style={{ color: "var(--text-muted)" }}>
            {bot.bot_instructions?.trim() || "暂无长期指令"}
          </div>
        </div>
      </a>
    );
  }

  return (
    <div
      className="flex h-full min-h-0 w-full min-w-0 overflow-hidden bg-[var(--bg-shell)]"
    >
      <aside
        className={`${active ? "hidden md:flex" : "flex"} bot-library min-h-0 w-full shrink-0 flex-col border-r bg-[var(--bg-shell)] md:w-64 lg:w-[272px]`}
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div className="shrink-0 px-3 pb-3 pt-3">
          <div className="flex items-center justify-between gap-2 px-1">
            <h1 className="flex items-center gap-2 text-base font-semibold">
              <Bot size={19} style={{ color: "var(--signal)" }} />
              Bots
            </h1>
            <button
              type="button"
              onClick={() => createBot()}
              className="inline-flex min-h-9 items-center gap-1 rounded-lg bg-[var(--text-primary)] px-3 text-xs font-medium text-[var(--bg-shell)]"
            >
              <Plus size={15} />
              新建 Bot
            </button>
          </div>

          <button
            type="button"
            onClick={() => setPanel("receive")}
            className="mt-1 flex min-h-9 items-center gap-1.5 px-1 text-xs text-[var(--text-secondary)] hover:text-[var(--signal)]"
          >
            <ArrowLeftRight size={14} /> 跨机接收
          </button>
          {remoteHost && (
            <p className="mt-1 truncate px-1 text-xs text-[var(--text-muted)]" title={remoteHost}>
              {remoteHost}
            </p>
          )}
          <div
            role="group"
            aria-label="Bot 范围"
            className="mt-3 flex gap-1 rounded-lg bg-[var(--bg-elevated)] p-1"
          >
            {(["global", "workspace"] as const).map((value) => (
              <button
                key={value}
                type="button"
                aria-pressed={scope === value}
                disabled={value === "workspace" && !workspace}
                onClick={() => selectScope(value)}
                className="min-h-9 min-w-0 flex-1 rounded-md px-2 text-xs font-medium transition-colors disabled:opacity-40"
                style={{
                  color: scope === value ? "var(--signal)" : "var(--text-muted)",
                  backgroundColor:
                    scope === value ? "color-mix(in srgb, var(--signal) 12%, transparent)" : undefined,
                }}
              >
                {value === "global" ? "全局" : "当前工作区"}
              </button>
            ))}
          </div>

          <p className="mt-2 px-1 text-xs leading-5" style={{ color: "var(--text-muted)" }}>
            {scope === "global" ? (
              "全局 Bot 可跨项目使用。"
            ) : (
              <>
                在当前工作区运行
                <span className="block break-all font-mono" title={workspace}>
                  {workspace}
                </span>
              </>
            )}
          </p>

          <label className="mt-3 flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 text-[var(--text-muted)]">
            <Search size={15} />
            <input
              type="search"
              aria-label="搜索 Bot"
              placeholder="搜索名称、职责或 ID"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              className="min-w-0 flex-1 py-2 text-base outline-none sm:text-sm"
            />
          </label>
          <div className="mt-2 flex gap-4 px-1 text-xs">
            {[false, true].map((v) => (
              <button
                key={String(v)}
                aria-pressed={v === attentionOnly}
                className="min-h-8 text-[var(--text-muted)] aria-pressed:font-semibold aria-pressed:text-[var(--signal)]"
                onClick={() => setAttentionOnly(v)}
              >
                {v ? `待关注 ${attention.length}` : `全部 ${available.length}`}
              </button>
            ))}
          </div>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-4">
          {listed.length ? (
            listed.map(renderBot)
          ) : (
            <p className="py-6 text-center text-sm text-[var(--text-muted)]">
              {query ? "没有匹配的 Bot" : attentionOnly ? "没有待关注事项" : "还没有活跃的 Bot"}
            </p>
          )}
          <details className="px-2 md:hidden" open={!available.length}>
            <summary className="cursor-pointer py-3 text-sm font-medium">从模板创建</summary>
            {templates()}
          </details>
          {archived.length > 0 && (
            <div className="mt-4">
              <button
                type="button"
                aria-expanded={showArchived || Boolean(active?.archived_at) || !!query}
                onClick={() => setShowArchived((value) => !value)}
                className="flex min-h-9 w-full items-center gap-1.5 rounded-md px-2 text-xs font-medium hover:bg-black/5 dark:hover:bg-white/5"
                style={{ color: "var(--text-muted)" }}
              >
                <Archive size={13} />
                已归档
                <span className="tabular ml-auto text-[11px]">{archived.length}</span>
              </button>
              {(showArchived || active?.archived_at || query) && (
                <div className="mt-1 space-y-0.5">{archived.map(renderBot)}</div>
              )}
            </div>
          )}
        </div>
      </aside>

      {active ? (
        <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          <header
            className="bots-toolbar flex min-h-12 shrink-0 flex-wrap items-center gap-2 border-b px-2 py-1.5 md:px-4"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <a
              href="#/bots"
              aria-label="返回 Bot 列表"
              title="返回 Bot 列表"
              className="inline-flex size-9 shrink-0 items-center justify-center rounded-md hover:bg-black/5 md:hidden dark:hover:bg-white/5"
            >
              <ChevronLeft size={19} />
            </a>

            <Bot size={17} className="hidden shrink-0 md:block" style={{ color: "var(--signal)" }} />
            <div className="min-w-0 flex-1">
              <h2 className="truncate text-sm font-semibold">{botName(active)}</h2>
              <div
                className="truncate text-xs"
                style={{ color: "var(--text-muted)" }}
                title={active.bot_scope === "workspace" ? active.workspace : undefined}
              >
                {status(active)} ·{" "}
                {active.bot_scope !== "workspace"
                  ? "全局"
                  : `${active.workspace === workspace ? "当前工作区" : "工作区"} · ${active.workspace}`}
              </div>
            </div>

            {active.archived_at && (
              <span className="shrink-0 text-xs" style={{ color: "var(--text-muted)" }}>
                已归档
              </span>
            )}

            <button
              type="button"
              aria-haspopup="dialog"
              onClick={() => setPanel("permissions")}
              className="inline-flex min-h-9 shrink-0 items-center gap-1 rounded-md px-2 text-xs hover:bg-black/5 dark:hover:bg-white/5"
            >
              <Shield size={15} /> 权限
            </button>
            <button ref={toolsButton} type="button" className="panel-shortcut" title="Bot 工具" aria-label="Bot 工具"
              aria-expanded={toolsOpen} onClick={() => setToolsOpen(v => !v)}><Ellipsis size={18} /></button>
          </header>
          {toolsOpen && toolsStyle && createPortal(
            <div ref={toolsMenu} role="group" aria-label="Bot 操作" className="bot-actions"
              style={toolsStyle} onClick={event => {
                if ((event.target as Element).closest("button")) setToolsOpen(false);
              }}>
              {!active.archived_at && (
                <button onClick={() => setPanel("tasks")}>
                  <Network size={14} />
                  生成协调草稿
                </button>
              )}
              {!active.archived_at && active.bot_scope === "global" && (
                <button onClick={() => setPanel("deliver")}>
                  <ArrowLeftRight size={14} /> 直接派发与审阅
                </button>
              )}
              <button onClick={() => setPanel("history")}>
                <History size={14} />
                历史
              </button>
              <button onClick={() => setPanel("schedules")}>
                <CalendarClock size={14} />
                定时任务
              </button>
              <button onClick={() => togglePin(active.session_id)}>
                {pins.includes(active.session_id) ? (
                  <>
                    <PinOff size={14} />
                    取消置顶
                  </>
                ) : (
                  <>
                    <Pin size={14} />
                    置顶
                  </>
                )}
              </button>
              <button
                onClick={() =>
                  createBot(
                    {
                      name: `${botName(active)} 副本`,
                      instructions: active.bot_instructions ?? "",
                    },
                    active,
                  )
                }
              >
                <Copy size={14} />
                复制职责
              </button>
              <button
                type="button"
                title="修改名称和职责"
                aria-label="修改名称和职责"
                disabled={archive.isPending}
                onClick={() => editBot(active)}
                className="inline-flex min-h-9 min-w-9 shrink-0 items-center justify-center gap-1.5 rounded-md px-2 text-xs hover:bg-black/5 disabled:opacity-50 dark:hover:bg-white/5"
              >
                <Pencil size={15} />
                <span className="inline">修改职责</span>
              </button>

              <button
                type="button"
                title={active.archived_at ? "恢复 Bot" : "归档 Bot"}
                aria-label={active.archived_at ? "恢复 Bot" : "归档 Bot"}
                disabled={archive.isPending}
                onClick={() => {
                  if (
                    !active.archived_at &&
                    !window.confirm(
                      `归档“${botName(active)}”？对话会保留，已安排的定时任务和在途工作不会因此停止。`,
                    )
                  )
                    return;
                  archive.mutate({
                    sessionId: active.session_id,
                    archived: !active.archived_at,
                  });
                }}
                className="inline-flex min-h-9 min-w-9 shrink-0 items-center justify-center gap-1.5 rounded-md px-2 text-xs hover:bg-black/5 disabled:opacity-50 dark:hover:bg-white/5"
              >
                {active.archived_at ? <ArchiveRestore size={16} /> : <Archive size={16} />}
                <span className="inline">{active.archived_at ? "恢复" : "归档"}</span>
              </button>
            </div>, document.body,
          )}
          {archive.isError && archive.variables?.sessionId === active.session_id && (
            <div role="alert" className="shrink-0 px-4 py-2 text-xs text-red-500">
              {archive.error.message}
            </div>
          )}

          <div key={active.session_id} className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
            {children(() => setPanel("permissions"))}
            {panel === "tasks" && !active.archived_at && (
              <BotTasks bot={active} chats={chats} onClose={() => setPanel(null)} />
            )}
            {panel === "history" && (
              <BotHistory
                bot={active}
                onClose={() => setPanel(null)}
                onJump={(seq) => onJump(active.session_id, seq)}
              />
            )}
            {panel === "schedules" && <BotSchedules bot={active} onClose={() => setPanel(null)} />}
            {panel === "permissions" && <BotPermissions bot={active} onClose={() => setPanel(null)} />}
          </div>
        </main>
      ) : (
        <main className="hidden min-w-0 flex-1 overflow-y-auto bg-[var(--bg-canvas)] px-8 md:block">
          <div className="bot-home mx-auto max-w-2xl py-12 lg:py-20">
            <h2 className="text-2xl font-semibold">{scope === "global" ? "全局助手" : "工作区助手"}</h2>
            <p className="mt-2 text-sm text-[var(--text-secondary)]">
              {available.length} 个活跃 Bot · {available.filter((s) => s.state === "running").length} 个运行中
              · {attention.length} 个待关注
            </p>
            {!available.length && (
              <button
                className="mt-5 rounded-lg bg-[var(--signal-soft)] px-4 py-3 text-sm text-[var(--signal)]"
                onClick={() => createBot()}
              >
                创建 Bot 并开始第一项任务
              </button>
            )}
            {attention.length > 0 && (
              <section className="mt-8">
                <h3 className="mb-2 font-medium">待关注</h3>
                {attention.slice(0, 4).map(renderBot)}
                {attention.length > 4 && (
                  <button
                    className="p-2 text-xs text-[var(--signal)]"
                    onClick={() => {
                      setQuery("");
                      setAttentionOnly(true);
                    }}
                  >
                    在左侧查看全部
                  </button>
                )}
              </section>
            )}
            <div className="mb-3 mt-9 flex items-center justify-between">
              <h3 className="font-medium">从模板创建</h3>
              <button
                onClick={() => createBot()}
                className="flex items-center gap-1 text-sm text-[var(--signal)]"
              >
                <Plus size={15} />
                空白 Bot
              </button>
            </div>
            {templates()}
            <p className="mt-3 text-xs text-[var(--text-muted)]">
              创建前可以修改名称和职责。需要自动运行时，在对话中添加定时任务。
            </p>
          </div>
        </main>
      )}

      {panel === "receive" && <BotDelivery chats={chats} onClose={() => setPanel(null)} />}
      {panel === "deliver" && active?.bot_scope === "global" && !active.archived_at && (
        <BotDelivery bot={active} chats={chats} onClose={() => setPanel(null)} />
      )}
      {editor && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center overflow-y-auto bg-black/40 p-4"
          onKeyDown={(event) => {
            if (event.key === "Escape" && !save.isPending) {
              setEditor(null);
            }
          }}
          onClick={(event) => {
            if (event.target === event.currentTarget && !save.isPending) {
              setEditor(null);
            }
          }}
        >
          <form
            role="dialog"
            aria-modal="true"
            aria-labelledby="bot-editor-title"
            onSubmit={submitEditor}
            className="my-auto flex max-h-[90dvh] w-full max-w-lg flex-col overflow-y-auto rounded-xl border p-5 shadow-xl"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-subtle)",
            }}
          >
            <div className="mb-5 flex items-center justify-between gap-3">
              <h2 id="bot-editor-title" className="flex items-center gap-2 text-base font-semibold">
                <Bot size={19} style={{ color: "var(--signal)" }} />
                {editor.sessionId ? "修改 Bot 职责" : "新建 Bot"}
              </h2>
              <button
                type="button"
                aria-label="关闭"
                disabled={save.isPending}
                onClick={() => setEditor(null)}
                className="inline-flex size-8 items-center justify-center rounded-md hover:bg-black/5 dark:hover:bg-white/5"
              >
                <X size={17} />
              </button>
            </div>

            {!editor.sessionId && (
              <fieldset className="mb-4 min-w-0" disabled={save.isPending}>
                <legend className="mb-1.5 text-sm font-medium">运行范围</legend>

                <div className="flex flex-wrap gap-x-5 gap-y-2 text-sm">
                  <label className="inline-flex min-h-9 items-center gap-2">
                    <input
                      type="radio"
                      name="bot-scope"
                      checked={!editor.workspace}
                      onChange={() => setEditor({ ...editor, workspace: undefined })}
                    />
                    全局
                  </label>

                  <label className="inline-flex min-h-9 items-center gap-2">
                    <input
                      type="radio"
                      name="bot-scope"
                      disabled={!workspace}
                      checked={Boolean(editor.workspace)}
                      onChange={() => setEditor({ ...editor, workspace })}
                    />
                    {editor.workspace && editor.workspace !== workspace ? "原工作区" : "当前工作区"}
                  </label>
                </div>

                <p className="mt-1 break-all text-xs leading-5" style={{ color: "var(--text-muted)" }}>
                  {editor.workspace ? <span className="font-mono">{editor.workspace}</span> : "可跨项目使用"}
                </p>
              </fieldset>
            )}

            <label htmlFor="bot-name" className="mb-1.5 text-sm font-medium">
              名称
            </label>
            <input
              id="bot-name"
              autoFocus
              required
              disabled={save.isPending}
              value={editor.name}
              onChange={(event) => setEditor({ ...editor, name: event.target.value })}
              placeholder="例如，项目协调员"
              className="w-full rounded-lg border bg-transparent px-3 py-2 text-base outline-none focus:ring-1 sm:text-sm"
              style={{ borderColor: "var(--border-subtle)" }}
            />

            <label htmlFor="bot-instructions" className="mb-1.5 mt-4 text-sm font-medium">
              长期指令
            </label>
            <textarea
              id="bot-instructions"
              rows={7}
              disabled={save.isPending}
              value={editor.instructions}
              onChange={(event) => setEditor({ ...editor, instructions: event.target.value })}
              placeholder="例如，查阅各项目最近的对话，整理未完成事项，按优先级分派任务并跟踪进展。"
              className="min-h-32 w-full resize-y rounded-lg border bg-transparent px-3 py-2 text-base leading-6 outline-none focus:ring-1 sm:text-sm"
              style={{ borderColor: "var(--border-subtle)" }}
            />
            <p className="mt-1.5 text-xs leading-5" style={{ color: "var(--text-muted)" }}>
              描述 Bot 的职责、工作方式和需要遵守的约定。可以留空，之后随时修改。
            </p>

            {!editor.sessionId && (
              <label className="mt-4 text-sm font-medium">
                第一项任务（可选）
                <textarea
                  rows={2}
                  disabled={save.isPending}
                  value={editor.firstTask ?? ""}
                  onChange={(event) => setEditor({ ...editor, firstTask: event.target.value })}
                  className="mt-1 block w-full rounded-lg border border-[var(--border-default)] p-2 font-normal"
                  placeholder="创建后填入 Bot 对话，核对后手动发送，无需已有 Chat"
                />
              </label>
            )}
            {save.isError && (
              <p role="alert" className="mt-3 text-sm text-red-500">
                {save.error.message}
              </p>
            )}

            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                disabled={save.isPending}
                onClick={() => setEditor(null)}
                className="rounded-lg px-4 py-2 text-sm hover:bg-black/5 disabled:opacity-50 dark:hover:bg-white/5"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={!editor.name.trim() || save.isPending}
                className="rounded-lg px-4 py-2 text-sm font-medium disabled:cursor-not-allowed disabled:opacity-40"
                style={{
                  color: "var(--signal)",
                  backgroundColor: "color-mix(in srgb, var(--signal) 15%, transparent)",
                }}
              >
                {save.isPending ? "保存中…" : editor.sessionId ? "保存" : "创建并进入对话"}
              </button>
            </div>
          </form>
        </div>
      )}
    </div>
  );
}

function BotPermissions({ bot, onClose }: { bot: SessionSummary; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
  }, []);
  const client = useQueryClient();
  const { session_id, workspace } = bot;
  const show = useQuery({
    queryKey: ["session-show", session_id],
    queryFn: () => rpc.call("session/show", { session_id }),
  });
  const change = useMutation({
    mutationFn: (control: ControlOp) => rpc.call("control/apply", { session_id, workspace, control }),
    onSuccess: async () => {
      void client.invalidateQueries({ queryKey: ["sessions"] });
      await show.refetch();
    },
  });
  const details = show.data as { permissions?: unknown; mode?: string } | undefined;
  return (
    <dialog
      ref={dialog}
      aria-label="Bot 权限"
      className="m-auto w-[min(26rem,92vw)] rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-primary)] shadow-xl backdrop:bg-black/40"
      onCancel={onClose}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="space-y-4 p-4 text-xs">
        <div className="flex items-center justify-between gap-2">
          <h2 className="truncate text-sm font-semibold">{botName(bot)} · 权限</h2>
          <button type="button" aria-label="关闭" className="p-2" onClick={onClose}>
            <X size={16} />
          </button>
        </div>
        {details?.mode === "plan" ? (
          <div className="flex items-center justify-between gap-2">
            <span>Plan 模式下工作区只读。</span>
            <button
              type="button"
              disabled={change.isPending}
              onClick={() => change.mutate({ set_mode: "build" })}
              className="rounded border border-[var(--border-default)] px-2 py-1"
            >
              切换到 Build
            </button>
          </div>
        ) : (
          <PermissionControls
            permissions={details?.permissions}
            busy={change.isPending}
            applyControl={change.mutate}
          />
        )}
        {(show.error || change.error) && <p role="alert">{(show.error ?? change.error)?.message}</p>}
        {change.data?.report && <p role="status">{change.data.report}</p>}
        <hr className="border-[var(--border-subtle)]" />
        <WorkspaceTrust workspace={workspace} scope={bot.bot_scope ?? "global"} />
      </div>
    </dialog>
  );
}
