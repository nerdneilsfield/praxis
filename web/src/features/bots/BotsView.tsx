import { BotActions, BotTabs, botHref } from "./BotTabs";
import { TabMenu, type MenuAnchor } from "../../components/TabInteractions";
import { BotDelivery } from "./BotDelivery";
import { BotTasks } from "./BotTasks";
import { BotHistory } from "./BotHistory";
import { BotSchedules } from "./BotSchedules";
import {
  activeBots,
  botName,
  botScope,
  scopeLabel,
  needsAttention,
  status,
  defaultSetup,
  targetsFor,
  scheduleSpec,
  taskPrompt,
  type BotTemplate,
  type TaskSetup,
} from "./botModel";
import { BotLibrary, BotStarters, BotTaskFields } from "./BotLibrary";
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
import { workspaceDotColor } from "../../components/TabBar";
import type { ControlOp, SessionSummary } from "../../rpc/types.generated";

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
  const [scope, setScope] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const workspaces = useQuery({
    queryKey: ["workspaces"],
    queryFn: () => rpc.call("workspace/list", {}),
  });
  const registered = workspaces.data?.workspaces ?? [];
  const paths = [
    ...new Set([...registered, ...bots.filter((b) => b.bot_scope === "workspace").map((b) => b.workspace)]),
  ];
  const counts = new Map<string, number>();
  for (const path of paths) {
    const name = scopeLabel(path);
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  const scopeName = (path: string) => {
    const name = scopeLabel(path);
    return (counts.get(name) ?? 0) > 1 ? path : name;
  };

  const [toolsOpen, setToolsOpen] = useState(false);
  const toolsButton = useRef<HTMLButtonElement>(null);
  const toolsMenu = useRef<HTMLDivElement>(null);
  const toolsStyle = usePopoverAnchor(toolsOpen, toolsButton, toolsMenu, 232, () => setToolsOpen(false));
  useSuspendNativeBrowser(toolsOpen);
  useEffect(() => {
    setPanel(null);
    setToolsOpen(false);
  }, [active?.session_id]);
  const activeScope = active && botScope(active);
  useEffect(() => {
    if (activeScope) setScope((current) => (current === activeScope ? current : ""));
  }, [activeScope]);

  const available = activeBots(bots, pins, scope);
  const previewBots = bots.filter((bot) => !bot.archived_at);
  const previews = useQuery({
    queryKey: ["bot-previews", previewBots.map((bot) => [bot.session_id, bot.last_activity_at])],
    gcTime: 0,
    enabled: previewBots.length > 0,
    queryFn: async () => {
      const { items } = await rpc.call("session/search", {
        scope: { session_ids: previewBots.map((bot) => bot.session_id) },
        kinds: ["answer", "report"],
        sort: "recent",
        limit: 100,
      });
      const latest = new Map<string, string>();
      for (const hit of items) {
        if (!latest.has(hit.session_id) && hit.snippet.trim()) latest.set(hit.session_id, hit.snippet.trim());
      }
      return latest;
    },
  });
  const attention = available.filter(needsAttention);
  const search = query.trim().toLowerCase();
  const matches = (bot: SessionSummary) => {
    const labels = tags[bot.session_id] ?? [];
    if (search.startsWith("#")) return labels.some((tag) => tag.toLowerCase().includes(search.slice(1)));
    return [
      botName(bot),
      bot.bot_instructions,
      bot.session_id,
      botScope(bot),
      scopeName(botScope(bot)),
      ...labels,
    ].some((v) => v?.toLowerCase().includes(search));
  };
  const listed = (attentionOnly ? attention : available).filter(matches);
  const archived = bots
    .filter((bot) => bot.archived_at && (!scope || botScope(bot) === scope))
    .filter(matches);

  function selectScope(next: string) {
    if (next === scope) return;
    setScope(next);
    setQuery("");
    setAttentionOnly(false);
    setShowArchived(false);
    if (active && next && next !== botScope(active)) window.location.hash = "#/bots";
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
        : scope && scope !== "global"
          ? scope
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

  const unregistered = Boolean(
    editor?.workspace && !editor.created && !registered.includes(editor.workspace),
  );
  function submitEditor(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!editor?.name.trim() || save.isPending || unregistered) return;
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
  const starters = <BotStarters create={createBot} browse={() => setLibraryOpen(true)} />;
  const results = <BotResults bots={available} scopeName={scopeName} />;

  function renderBot(bot: SessionSummary) {
    const selected = active?.session_id === bot.session_id;
    const path = botScope(bot);
    const preview =
      previews.data?.get(bot.session_id) ||
      (bot.title !== botName(bot) && bot.title) ||
      bot.bot_instructions?.trim();
    const state = status(bot);

    return (
      <div
        key={bot.session_id}
        className={`group relative flex min-w-0 items-center rounded-xl ${selected ? "bg-[var(--bg-active)]" : "hover:bg-[var(--bg-hover)]"}`}
        onContextMenu={(e) => {
          if (bot.archived_at) return;
          e.preventDefault();
          setBotMenu({ bot, x: e.clientX, y: e.clientY, trigger: e.currentTarget.querySelector("a")! });
        }}
      >
        <a
          href={botHref(bot.session_id)}
          aria-current={selected ? "page" : undefined}
          title={`${botName(bot)} · ${path === "global" ? "全局" : path} · ${state}`}
          className="flex min-w-0 flex-1 items-center gap-2.5 rounded-xl py-2.5 pl-2 pr-7"
        >
          <span
            className="relative flex size-9 shrink-0 items-center justify-center rounded-full text-base font-semibold text-white"
            style={{ background: workspaceDotColor(bot.session_id) }}
          >
            {Array.from(botName(bot))[0]}
            {pins.includes(bot.session_id) && (
              <Pin
                size={14}
                className="absolute -bottom-0.5 -right-0.5 rounded-full bg-[var(--bg-shell)] p-0.5 text-[var(--signal)]"
                aria-label="已置顶"
              />
            )}
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex items-baseline gap-1.5">
              <span className="truncate text-sm font-semibold">{botName(bot)}</span>
              <span className="ml-auto max-w-[43%] shrink-0 truncate text-[11px] text-[var(--text-muted)]">
                {scopeName(path)}
              </span>
            </div>
            <div className="mt-0.5 truncate text-xs leading-5 text-[var(--text-secondary)]">
              {state !== "空闲" && (
                <span
                  className={
                    bot.waiting
                      ? "text-[var(--warn)]"
                      : bot.failed || bot.blocked
                        ? "text-[var(--danger)]"
                        : "text-[var(--accent)]"
                  }
                >
                  {state}
                  {bot.pending > 0 && ` (${bot.pending})`}
                  {preview && " · "}
                </span>
              )}
              {preview || (state === "空闲" && "开始对话")}
            </div>
            {tags[bot.session_id]?.length > 0 && (
              <div className="truncate text-xs text-[var(--accent)]">
                {tags[bot.session_id].map((t) => `#${t}`).join(" ")}
              </div>
            )}
          </div>
          {bot.unread_count > 0 && (
            <span
              aria-label={`${bot.unread_count} 条未读`}
              className="absolute right-3 size-2 rounded-full bg-[var(--accent)] group-hover:opacity-0 group-focus-within:opacity-0 [@media(hover:none)]:static [@media(hover:none)]:shrink-0"
            />
          )}
        </a>
        {!bot.archived_at && (
          <button
            type="button"
            aria-label={`管理 ${botName(bot)}`}
            aria-haspopup="menu"
            className="absolute right-0 rounded-lg px-1.5 py-2 text-[var(--text-muted)] opacity-0 hover:bg-[var(--bg-hover)] group-hover:opacity-100 group-focus-within:opacity-100 [@media(hover:none)]:opacity-100"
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
        <div className="shrink-0 px-3 pb-2 pt-3">
          <div className="flex items-center gap-1">
            <select
              aria-label="筛选 Bot 工作区"
              title={scope === "global" ? "全局" : scope || "全部 Bot"}
              value={scope}
              onChange={(e) => selectScope(e.target.value)}
              className="min-w-0 flex-1 truncate rounded-lg bg-transparent px-1 py-2 text-base font-semibold hover:bg-[var(--bg-hover)]"
            >
              <option value="">全部 Bot</option>
              <option value="global">全局</option>
              {paths.map((path) => (
                <option key={path} value={path}>
                  {scopeName(path)}
                </option>
              ))}
            </select>
            <button
              type="button"
              aria-label="搜索 Bot"
              title="搜索 Bot"
              aria-expanded={searchOpen}
              className="grid size-9 shrink-0 place-items-center rounded-full hover:bg-[var(--bg-hover)] aria-expanded:bg-[var(--accent-soft)]"
              onClick={() => {
                setSearchOpen(!searchOpen);
                setQuery("");
              }}
            >
              <Search size={17} />
            </button>
            <button
              type="button"
              aria-label="新建 Bot"
              title="新建 Bot"
              onClick={() => setLibraryOpen(true)}
              className="grid size-9 shrink-0 place-items-center rounded-full bg-[var(--bg-surface)] hover:bg-[var(--bg-hover)]"
            >
              <Plus size={19} />
            </button>
          </div>
          {searchOpen && (
            <input
              autoFocus
              type="search"
              aria-label="搜索 Bot"
              placeholder="名称、工作区、职责或标签"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape" && !query) setSearchOpen(false);
              }}
              className="mt-2 w-full rounded-lg bg-[var(--bg-input)] px-3 py-2 text-sm"
            />
          )}
          {(attention.length > 0 || attentionOnly) && (
            <button
              type="button"
              aria-pressed={attentionOnly}
              onClick={() => setAttentionOnly(!attentionOnly)}
              className="mt-1 rounded-md px-2 py-1 text-xs text-[var(--text-muted)] hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]"
            >
              {attentionOnly ? "显示全部" : `待关注 ${attention.length}`}
            </button>
          )}
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-4">
          {mobile && !available.length && !query && !attentionOnly ? (
            starters
          ) : listed.length ? (
            listed.map(renderBot)
          ) : (
            <p className="py-6 text-center text-sm text-[var(--text-muted)]">
              {query ? "没有匹配的 Bot" : attentionOnly ? "没有待关注事项" : "暂无 Bot"}
            </p>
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
          {mobile && !active && available.length > 0 && (
            <details className="mt-2 border-t border-[var(--border-subtle)] px-2">
              <summary className="cursor-pointer py-3 text-sm text-[var(--text-secondary)]">工作动态</summary>
              {results}
            </details>
          )}
        </div>
        <footer className="flex items-center gap-1 border-t border-[var(--border-subtle)] px-3 py-2 text-xs text-[var(--text-muted)]">
          <button
            type="button"
            onClick={() => setPanel("receive")}
            className="flex min-h-8 shrink-0 items-center gap-1.5 rounded-lg px-2 hover:bg-[var(--bg-hover)]"
          >
            <ArrowLeftRight size={14} /> 跨机接收
          </button>
          {remoteHost && (
            <span className="ml-auto truncate" title={remoteHost}>
              {remoteHost}
            </span>
          )}
        </footer>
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
                {status(active)} · {active.bot_scope !== "workspace" ? "全局" : scopeName(active.workspace)}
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
          <main className="flex min-w-0 flex-1 flex-col overflow-y-auto bg-[var(--bg-canvas)] px-8">
            {available.length ? (
              <div className="bot-home mx-auto w-full max-w-3xl py-10 lg:py-16">
                <div className="mb-5 flex items-center justify-between gap-3">
                  <h2 className="truncate text-xl font-semibold">工作动态</h2>
                  <button
                    onClick={() => setLibraryOpen(true)}
                    className="flex shrink-0 items-center gap-1 rounded-lg bg-[var(--accent-soft)] px-3 py-2 text-sm text-[var(--accent)]"
                  >
                    <Plus size={15} /> 从模板创建
                  </button>
                </div>
                {results}
              </div>
            ) : (
              <div className="my-auto pb-[8vh]">{starters}</div>
            )}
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
                  <label className="mb-4 block text-sm font-medium">
                    运行工作区
                    <select
                      aria-label="运行工作区"
                      value={editor.workspace ?? ""}
                      disabled={save.isPending}
                      className="mt-1.5 block min-h-10 w-full truncate rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] px-2 text-sm font-normal"
                      onChange={(e) =>
                        setEditor({
                          ...editor,
                          workspace: e.target.value || undefined,
                          task: { ...editor.task, sources: [] },
                        })
                      }
                    >
                      <option value="">全局 · 可跨项目使用</option>
                      {registered.map((path) => (
                        <option key={path} value={path}>
                          {path === workspace ? "当前 · " : ""}
                          {path}
                        </option>
                      ))}
                      {unregistered && (
                        <option disabled value={editor.workspace}>
                          {editor.workspace}
                        </option>
                      )}
                    </select>
                    {unregistered && workspaces.isSuccess && (
                      <span className="text-xs text-[var(--warn)]">此工作区已不在列表中，请重新选择。</span>
                    )}
                    {workspaces.error && (
                      <span role="alert" className="text-xs text-[var(--danger)]">
                        {workspaces.error.message}
                      </span>
                    )}
                  </label>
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
                  unregistered ||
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
