import { BotActions, BotTabs, botHref } from "./BotTabs";
import { TabMenu, type MenuAnchor } from "../../components/TabInteractions";
import { BotDelivery } from "./BotDelivery";
import { BotTasks } from "./BotTasks";
import { BotHistory } from "./BotHistory";
import { BotSchedules } from "./BotSchedules";
import {
  botName,
  needsAttention,
  status,
  defaultSetup,
  targetsFor,
  scheduleSpec,
  taskPrompt,
  type BotTemplate,
  type TaskSetup,
} from "./botModel";
import { BotLibrary, BotTaskFields } from "./BotLibrary";
import { BotResults } from "./BotResults";
import { botSchedulesApi } from "./BotSchedulesApi";
import { sendWithReceipt } from "../../rpc/send";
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
  Bookmark,
} from "lucide-react";
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Archive, ArchiveRestore, Bot, ChevronLeft, Pencil, Plus, Shield, X } from "lucide-react";
import { rpc, useConnection } from "../../rpc/connection";
import { PermissionControls, WorkspaceTrust } from "../overview/Permissions";
import type { BotScope, ControlOp, SessionSummary } from "../../rpc/types.generated";

interface BotsViewProps {
  mobile: boolean;
  bots: SessionSummary[];
  chats: SessionSummary[];
  onJump: (id: string, seq: number) => void;
  active?: SessionSummary;
  workspace: string;
  children: (openPermissions: () => void) => ReactNode;
}

interface BotEditor {
  task: TaskSetup;
  created?: { session_id: string; workspace?: string | null };
  sessionId?: string;
  name: string;
  instructions: string;
  workspace?: string;
}

export function BotsView({ mobile, bots, chats, onJump, active, workspace, children }: BotsViewProps) {
  const queryClient = useQueryClient();
  const [panel, setPanel] = useState<
    "permissions" | "history" | "tasks" | "schedules" | "receive" | "deliver" | null
  >(null);
  const [query, setQuery] = useState("");
  const tags = useAppStore((s) => s.sessionTags);
  const setTags = useAppStore((s) => s.setSessionTagsFor);
  const [tagEditor, setTagEditor] = useState<SessionSummary>();
  const [botMenu, setBotMenu] = useState<MenuAnchor & { bot: SessionSummary }>();
  const [attentionOnly, setAttentionOnly] = useState(false);
  const remoteHost = useAppStore((s) => s.remoteHost);
  const pins = useAppStore((s) => s.pinnedSessions);
  const togglePin = useAppStore((s) => s.togglePinnedSession);
  const [editor, setEditor] = useState<BotEditor | null>(null);
  const { storage } = useConnection();
  const [personal, setPersonal] = useState<BotTemplate[]>(() =>
    JSON.parse(storage.getItem("praxis-bot-templates") ?? "[]"),
  );
  const [libraryOpen, setLibraryOpen] = useState(false);
  const [savedTemplate, setSavedTemplate] = useState("");
  const [scheduled, setScheduled] = useState<{ id: string; time: number }>();
  const pushToast = useAppStore((s) => s.pushToast);
  function storeTemplates(next: BotTemplate[]) {
    try {
      storage.setItem("praxis-bot-templates", JSON.stringify(next));
      setPersonal(next);
      setSavedTemplate(next.length < personal.length ? "" : next[0].name);
    } catch {
      pushToast("error", "浏览器无法保存模板，请检查本地存储空间。");
    }
  }
  function saveTemplate(draft: BotEditor) {
    const name = draft.name.trim();
    const setup = { ...draft.task, sources: [], date: "" };
    storeTemplates([
      {
        name,
        category: "我的模板",
        summary: setup.firstTask || draft.instructions || "自定义职责",
        instructions: draft.instructions,
        firstTask: setup.firstTask,
        output: setup.output,
        setup,
      },
      ...personal.filter((r) => r.name !== name),
    ]);
  }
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
  const search = query.trim().toLowerCase();
  const matches = (bot: SessionSummary) => {
    const labels = tags[bot.session_id] ?? [];
    if (search.startsWith("#")) return labels.some((tag) => tag.toLowerCase().includes(search.slice(1)));
    return [botName(bot), bot.bot_instructions, bot.session_id, ...labels].some((v) =>
      v?.toLowerCase().includes(search),
    );
  };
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
      const schedule = scheduleSpec(draft.task);
      const result = draft.created ?? (await rpc.call("bot/create", params));
      const { session_id } = result;
      if (draft.task.firstTask.trim()) {
        const prompt = taskPrompt(draft.task);
        try {
          if (schedule) {
            const api = botSchedulesApi(rpc, {
              session_id,
              bot_scope: draft.workspace ? "workspace" : "global",
            });
            if (!api) throw new Error("未找到 Bot");
            const row = await api.add({ ...schedule, prompt });
            setScheduled({ id: session_id, time: row.next_at });
            void queryClient.invalidateQueries({ queryKey: ["schedules"] });
          } else if (draft.task.cadence === "now") {
            // The daemon starts idle sessions and queues busy ones under the same lock.
            await sendWithReceipt(rpc, "inbox/queue", {
              session_id,
              workspace: result.workspace,
              text: prompt,
            });
          } else {
            useAppStore.getState().appendToDraft(session_id, prompt);
          }
        } catch (error) {
          setEditor({ ...draft, created: result });
          void queryClient.invalidateQueries({ queryKey: ["sessions"] });
          throw new Error(
            `Bot 已保留，任务未确认成功。${error instanceof Error ? error.message : String(error)}`,
          );
        }
      }
      return session_id;
    },
    onSuccess: async (sessionId) => {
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

  function createBot(role?: Partial<BotTemplate>, source?: SessionSummary) {
    setLibraryOpen(false);
    setSavedTemplate("");
    save.reset();
    setEditor({
      task: role?.setup ?? { ...defaultSetup, firstTask: role?.firstTask ?? "", output: role?.output ?? "" },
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

  function duplicateBot(bot: SessionSummary) {
    createBot({ name: `${botName(bot)} 副本`, instructions: bot.bot_instructions ?? "" }, bot);
  }

  function editBot(bot: SessionSummary) {
    save.reset();
    setEditor({
      task: defaultSetup,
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

  const library = (
    <BotLibrary
      personal={personal}
      create={createBot}
      remove={(name) => storeTemplates(personal.filter((r) => r.name !== name))}
    />
  );
  const sources = editor
    ? targetsFor(
        {
          session_id: "",
          workspace: editor.workspace ?? "",
          bot_scope: editor.workspace ? "workspace" : "global",
        },
        chats,
      )
    : [];
  const results = available.length > 0 && <BotResults bots={available} />;

  function renderBot(bot: SessionSummary) {
    const selected = active?.session_id === bot.session_id;

    return (
      <div
        key={bot.session_id}
        className="group flex min-w-0 items-center"
        onContextMenu={(e) => {
          if (bot.archived_at) return;
          e.preventDefault();
          setBotMenu({ bot, x: e.clientX, y: e.clientY, trigger: e.currentTarget.querySelector("a")! });
        }}
      >
        <a
          href={botHref(bot.session_id)}
          aria-current={selected ? "page" : undefined}
          className="flex min-w-0 flex-1 items-start gap-2.5 rounded-lg px-2.5 py-2.5 transition-colors hover:bg-black/5 dark:hover:bg-white/5"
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
            {tags[bot.session_id]?.length > 0 && (
              <div className="mt-1 truncate text-xs text-[var(--signal)]">
                {tags[bot.session_id].map((t) => `#${t}`).join(" ")}
              </div>
            )}
          </div>
        </a>
        {!bot.archived_at && (
          <button
            type="button"
            aria-label={`管理 ${botName(bot)}`}
            aria-haspopup="menu"
            className="shrink-0 rounded-md p-2 text-[var(--text-muted)] hover:bg-[var(--bg-hover)]"
            onClick={(e) => {
              const rect = e.currentTarget.getBoundingClientRect();
              setBotMenu({ bot, x: rect.left, y: rect.bottom, trigger: e.currentTarget });
            }}
          >
            <Ellipsis size={15} />
          </button>
        )}
      </div>
    );
  }

  return (
    <div className="flex h-full min-h-0 w-full min-w-0 overflow-hidden bg-[var(--bg-shell)]">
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
              onClick={() => setLibraryOpen(true)}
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
              "全局 Bot 共享工作目录和文件，可跨项目使用。"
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
              placeholder="搜索名称、标签、职责或 ID"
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
          {mobile && !active && (
            <>
              {results}
              <details className="px-2" open={!available.length}>
                <summary className="cursor-pointer py-3 text-sm font-medium">从模板创建</summary>
                {library}
              </details>
            </>
          )}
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
          <BotTabs bots={bots} active={active} edit={editBot} tag={setTagEditor} duplicate={duplicateBot} />
          <header
            className="bots-toolbar flex min-h-12 shrink-0 flex-wrap items-center gap-2 border-b px-2 py-1.5 md:px-4"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <a
              href="#/bots"
              aria-label="返回 Bot 列表"
              title="返回 Bot 列表"
              className="inline-flex size-9 shrink-0 items-center justify-center rounded-md hover:bg-[var(--bg-hover)]"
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
            <button
              ref={toolsButton}
              type="button"
              className="panel-shortcut"
              title="Bot 工具"
              aria-label="Bot 工具"
              aria-expanded={toolsOpen}
              onClick={() => setToolsOpen((v) => !v)}
            >
              <Ellipsis size={18} />
            </button>
          </header>
          {toolsOpen &&
            toolsStyle &&
            createPortal(
              <div
                ref={toolsMenu}
                role="group"
                aria-label="Bot 操作"
                className="bot-actions"
                style={toolsStyle}
                onClick={(event) => {
                  if ((event.target as Element).closest("button")) setToolsOpen(false);
                }}
              >
                {!active.archived_at && (
                  <button
                    onClick={() => {
                      save.reset();
                      setSavedTemplate("");
                      setEditor({
                        created: active,
                        name: botName(active),
                        instructions: active.bot_instructions ?? "",
                        workspace: active.bot_scope === "workspace" ? active.workspace : undefined,
                        task: defaultSetup,
                      });
                    }}
                  >
                    <Plus size={14} />
                    新建任务
                  </button>
                )}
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
                <button
                  onClick={() => {
                    setScheduled(undefined);
                    setPanel("schedules");
                  }}
                >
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
                <button onClick={() => setTagEditor(active)}>编辑分类标签</button>
                <button onClick={() => duplicateBot(active)}>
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
                  title={active.archived_at ? "恢复 Bot" : "归档会保留对话，定时任务和在途工作仍会继续"}
                  aria-label={active.archived_at ? "恢复 Bot" : "归档 Bot"}
                  disabled={archive.isPending}
                  onClick={() => {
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
              </div>,
              document.body,
            )}
          {archive.isError && archive.variables?.sessionId === active.session_id && (
            <div role="alert" className="shrink-0 px-4 py-2 text-xs text-red-500">
              {archive.error.message}
            </div>
          )}

          {scheduled?.id === active.session_id && (
            <button
              className="flex w-full items-center justify-center gap-2 bg-[var(--accent-soft)] py-2 text-xs text-[var(--accent)]"
              onClick={() => {
                setPanel("schedules");
                setScheduled(undefined);
              }}
            >
              <CalendarClock size={14} />
              已安排 {new Date(scheduled.time).toLocaleString()} · 管理计划
            </button>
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
        !mobile && (
          <main className="min-w-0 flex-1 overflow-y-auto bg-[var(--bg-canvas)] px-8">
            <div className="bot-home mx-auto max-w-5xl py-8 lg:py-12">
              <h2 className="text-2xl font-semibold">{scope === "global" ? "全局助手" : "工作区助手"}</h2>
              <p className="mt-2 text-sm text-[var(--text-secondary)]">
                {available.length} 个活跃 Bot · {available.filter((s) => s.state === "running").length}{" "}
                个运行中 · {attention.length} 个待关注
              </p>
              {available.length ? (
                results
              ) : (
                <p className="mt-4 max-w-prose text-sm leading-6 text-[var(--text-secondary)]">
                  选择一项工作，指定参考材料和交付要求。Bot 可以立即处理，也可以按计划持续跟进。
                </p>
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
              {library}
              <p className="mt-3 text-xs text-[var(--text-muted)]">
                模板里的任务可以修改。日历、邮件等外部资料需要对应的已连接服务或你提供的材料。
              </p>
            </div>
          </main>
        )
      )}

      {botMenu && (
        <TabMenu anchor={botMenu} label={botName(botMenu.bot)} dismiss={() => setBotMenu(undefined)}>
          <BotActions bot={botMenu.bot} edit={editBot} tag={setTagEditor} duplicate={duplicateBot} />
        </TabMenu>
      )}
      {tagEditor && (
        <div
          className="fixed inset-0 z-50 grid place-items-center bg-black/40 p-3"
          onClick={(e) => {
            if (e.currentTarget === e.target) setTagEditor(undefined);
          }}
        >
          <form
            role="dialog"
            aria-modal="true"
            aria-label="编辑分类标签"
            className="grid w-full min-w-0 max-w-sm gap-3 rounded-xl bg-[var(--bg-surface)] p-4 text-sm shadow-lg"
            onKeyDown={(e) => {
              if (e.key === "Escape") setTagEditor(undefined);
            }}
            onSubmit={(e) => {
              e.preventDefault();
              setTags(
                tagEditor.session_id,
                String(new FormData(e.currentTarget).get("tags"))
                  .split(/[,，]/)
                  .map((t) => t.trim().replace(/^#/, "")),
              );
              setTagEditor(undefined);
            }}
          >
            <label htmlFor="bot-tags" className="truncate">
              {botName(tagEditor)} · 分类标签
            </label>
            <input
              autoFocus
              id="bot-tags"
              name="tags"
              className="min-w-0 rounded-md border border-[var(--border-default)] bg-[var(--bg-input)] px-2 py-2 text-base"
              defaultValue={tags[tagEditor.session_id]?.join("，")}
              placeholder="开发，待复核"
            />
            <p className="text-xs text-[var(--text-muted)]">
              多个标签用逗号分隔。留空清除，保存在当前浏览器的主机设置中。
            </p>
            <div className="flex justify-end gap-2">
              <button type="button" className="px-3" onClick={() => setTagEditor(undefined)}>
                取消
              </button>
              <button className="rounded-lg bg-[var(--accent)] px-3 py-2 text-[var(--text-inverse)]">
                保存标签
              </button>
            </div>
          </form>
        </div>
      )}
      {panel === "receive" && <BotDelivery chats={chats} onClose={() => setPanel(null)} />}
      {panel === "deliver" && active?.bot_scope === "global" && !active.archived_at && (
        <BotDelivery bot={active} chats={chats} onClose={() => setPanel(null)} />
      )}
      {libraryOpen && (
        <div
          className="fixed inset-0 z-50 grid place-items-center bg-black/40 p-3"
          onClick={(e) => {
            if (e.target === e.currentTarget) setLibraryOpen(false);
          }}
          onKeyDown={(e) => {
            if (e.key === "Escape") setLibraryOpen(false);
          }}
        >
          <section
            role="dialog"
            aria-modal="true"
            aria-label="新建 Bot"
            className="max-h-[90dvh] w-full min-w-0 max-w-3xl overflow-y-auto rounded-xl bg-[var(--bg-canvas)] p-4 shadow-xl"
          >
            <header className="mb-4 flex items-center gap-2">
              <h2 className="mr-auto font-semibold">新建 Bot</h2>
              <button
                autoFocus
                className="rounded-lg bg-[var(--accent-soft)] px-3 py-2 text-sm text-[var(--accent)]"
                onClick={() => createBot()}
              >
                空白 Bot
              </button>
              <button className="p-2" aria-label="关闭模板库" onClick={() => setLibraryOpen(false)}>
                <X size={17} />
              </button>
            </header>
            {library}
          </section>
        </div>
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
            className="my-auto flex max-h-[90dvh] w-full max-w-xl flex-col overflow-y-auto rounded-xl border p-4 sm:p-5 shadow-xl [&>*]:shrink-0"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-subtle)",
            }}
          >
            <div className="mb-5 flex items-center justify-between gap-3">
              <h2 id="bot-editor-title" className="flex items-center gap-2 text-base font-semibold">
                <Bot size={19} style={{ color: "var(--signal)" }} />
                {editor.sessionId
                  ? "修改 Bot 职责"
                  : editor.created
                    ? `${editor.name} · 设置任务`
                    : "新建 Bot"}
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

            {!editor.created && (
              <>
                {!editor.sessionId && (
                  <fieldset className="mb-3 min-w-0" disabled={save.isPending}>
                    <legend className="mb-1.5 text-sm font-medium">运行范围</legend>

                    <div className="flex flex-wrap gap-x-5 gap-y-2 text-sm">
                      <label className="inline-flex min-h-9 items-center gap-2">
                        <input
                          type="radio"
                          name="bot-scope"
                          checked={!editor.workspace}
                          onChange={() =>
                            setEditor({
                              ...editor,
                              workspace: undefined,
                              task: { ...editor.task, sources: [] },
                            })
                          }
                        />
                        全局
                      </label>

                      <label className="inline-flex min-h-9 items-center gap-2">
                        <input
                          type="radio"
                          name="bot-scope"
                          disabled={!workspace}
                          checked={Boolean(editor.workspace)}
                          onChange={() =>
                            setEditor({ ...editor, workspace, task: { ...editor.task, sources: [] } })
                          }
                        />
                        {editor.workspace && editor.workspace !== workspace ? "原工作区" : "当前工作区"}
                      </label>
                    </div>

                    <p className="mt-1 break-all text-xs leading-5" style={{ color: "var(--text-muted)" }}>
                      {editor.workspace ? (
                        <span className="font-mono">{editor.workspace}</span>
                      ) : (
                        "可跨项目使用"
                      )}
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
                  rows={editor.sessionId ? 7 : 3}
                  disabled={save.isPending}
                  value={editor.instructions}
                  onChange={(event) => setEditor({ ...editor, instructions: event.target.value })}
                  placeholder="例如，查阅各项目最近的对话，整理未完成事项，按优先级分派任务并跟踪进展。"
                  className="min-h-20 w-full shrink-0 resize-y rounded-lg border bg-transparent px-3 py-2 text-base leading-6 outline-none focus:ring-1 sm:text-sm"
                  style={{ borderColor: "var(--border-subtle)" }}
                />
                <p className="mt-1.5 text-xs leading-5" style={{ color: "var(--text-muted)" }}>
                  描述 Bot 的职责、工作方式和需要遵守的约定。可以留空，之后随时修改。
                </p>
              </>
            )}
            {!editor.sessionId && (
              <fieldset disabled={save.isPending} className="min-w-0">
                <BotTaskFields
                  existing={!!editor.created}
                  task={editor.task}
                  chats={sources}
                  change={(patch) => setEditor({ ...editor, task: { ...editor.task, ...patch } })}
                />
                <button
                  type="button"
                  disabled={!editor.name.trim()}
                  onClick={() => saveTemplate(editor)}
                  className="mt-2 inline-flex items-center gap-1 rounded px-1 py-2 text-sm text-[var(--accent)] disabled:opacity-50"
                >
                  <Bookmark size={15} />
                  {personal.some((r) => r.name === editor.name.trim()) ? "更新同名模板" : "保存为模板"}
                </button>
                {savedTemplate === editor.name.trim() && savedTemplate && (
                  <span role="status" className="ml-2 text-xs text-[var(--ok)]">
                    已存入我的模板
                  </span>
                )}
              </fieldset>
            )}
            {save.isError && (
              <p role="alert" className="mt-3 text-sm text-red-500">
                {save.error.message}
              </p>
            )}

            <div className="sticky -bottom-4 sm:-bottom-5 mt-2 flex flex-wrap justify-end gap-1 border-t border-[var(--border-subtle)] bg-[var(--bg-canvas)] py-3">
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
                disabled={
                  !editor.name.trim() ||
                  save.isPending ||
                  ((editor.created || editor.task.cadence !== "draft") && !editor.task.firstTask.trim())
                }
                className="rounded-lg px-4 py-2 text-sm font-medium disabled:cursor-not-allowed disabled:opacity-40"
                style={{
                  color: "var(--signal)",
                  backgroundColor: "color-mix(in srgb, var(--signal) 15%, transparent)",
                }}
              >
                {save.isPending
                  ? "保存中…"
                  : editor.sessionId
                    ? "保存"
                    : editor.task.cadence === "now"
                      ? editor.created
                        ? "立即执行"
                        : "创建并执行"
                      : editor.task.cadence !== "draft"
                        ? editor.created
                          ? "添加计划"
                          : "创建并安排"
                        : editor.created
                          ? "进入对话"
                          : "创建并进入对话"}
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
