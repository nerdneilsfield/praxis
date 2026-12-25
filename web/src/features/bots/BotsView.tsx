import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Archive,
  ArchiveRestore,
  ArrowLeft,
  Bot,
  ChevronLeft,
  Pencil,
  Plus,
  Shield,
  X,
} from "lucide-react";
import { rpc } from "../../rpc/client";
import { PermissionControls, WorkspaceTrust } from "../overview/Permissions";
import type { BotScope, ControlOp, SessionSummary } from "../../rpc/types.generated";

interface BotsViewProps {
  bots: SessionSummary[];
  active?: SessionSummary;
  workspace: string;
  children: (openPermissions: () => void) => ReactNode;
}

interface BotEditor {
  sessionId?: string;
  name: string;
  instructions: string;
  workspace?: string;
}

function botHref(sessionId: string) {
  return `#/bots/${encodeURIComponent(sessionId)}`;
}

function botName(bot: SessionSummary) {
  return bot.name || bot.title || "未命名 Bot";
}

export function BotsView({
  bots,
  active,
  workspace,
  children,
}: BotsViewProps) {
  const queryClient = useQueryClient();
  const [permissionsOpen, setPermissionsOpen] = useState(false);
  const [editor, setEditor] = useState<BotEditor | null>(null);
  const [showArchived, setShowArchived] = useState(false);
  const [scope, setScope] = useState<BotScope>("global");

  const activeScope = active?.bot_scope;

  useEffect(() => {
    setPermissionsOpen(false);
    if (activeScope) setScope(activeScope);
  }, [active?.session_id, activeScope]);

  const visibleBots = bots.filter((bot) =>
    scope === "global"
      ? bot.bot_scope !== "workspace"
      : Boolean(workspace) &&
        bot.bot_scope === "workspace" &&
        bot.workspace === workspace,
  );

  const available = visibleBots.filter((bot) => !bot.archived_at);
  const archived = visibleBots.filter((bot) => bot.archived_at);

  function selectScope(next: BotScope) {
    if (next === scope) return;
    setScope(next);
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
    onSuccess: async (sessionId) => {
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      setEditor(null);
      window.location.hash = botHref(sessionId);
    },
  });

  const archive = useMutation({
    mutationFn: async ({
      sessionId,
      archived,
    }: {
      sessionId: string;
      archived: boolean;
    }) => {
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

  function createBot() {
    save.reset();
    setEditor({
      name: "",
      instructions: "",
      workspace: scope === "workspace" ? workspace : undefined,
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

  function renderBot(bot: SessionSummary) {
    const selected = active?.session_id === bot.session_id;

    return (
      <a
        key={bot.session_id}
        href={botHref(bot.session_id)}
        aria-current={selected ? "page" : undefined}
        className="flex min-w-0 items-start gap-2.5 rounded-lg px-2.5 py-2.5 transition-colors hover:bg-black/5 dark:hover:bg-white/5"
        style={{
          backgroundColor: selected
            ? "color-mix(in srgb, var(--signal) 12%, transparent)"
            : undefined,
          color: selected ? "var(--signal)" : "inherit",
        }}
      >
        <Bot size={17} className="mt-0.5 shrink-0" />
        <div className="min-w-0 flex-1">
          <div className="truncate text-sm font-medium">{botName(bot)}</div>
          <div
            className="mt-0.5 line-clamp-2 text-xs leading-5"
            style={{ color: "var(--text-muted)" }}
          >
            {bot.bot_instructions?.trim() || "暂无长期指令"}
          </div>
        </div>
      </a>
    );
  }

  return (
    <div data-phone-chat={Boolean(active) || undefined} className="flex h-full min-h-0 w-full min-w-0 overflow-hidden bg-[var(--bg-shell)] pt-[env(safe-area-inset-top)]">
      <aside
        className={`${active ? "hidden md:flex" : "flex"} min-h-0 w-full shrink-0 flex-col border-r md:w-64 lg:w-72`}
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div className="shrink-0 px-3 pb-3 pt-3">
          <a
            href="#"
            className="mb-4 inline-flex min-h-8 items-center gap-1.5 rounded-md px-1 text-xs hover:underline"
            style={{ color: "var(--text-muted)" }}
          >
            <ArrowLeft size={14} />
            返回项目
          </a>

          <div className="flex items-center justify-between gap-2 px-1">
            <h1 className="flex items-center gap-2 text-base font-semibold">
              <Bot size={19} style={{ color: "var(--signal)" }} />
              Bots
            </h1>
            <button
              type="button"
              onClick={createBot}
              className="inline-flex min-h-8 items-center gap-1 rounded-md px-2 text-xs font-medium hover:bg-black/5 dark:hover:bg-white/5"
              style={{ color: "var(--signal)" }}
            >
              <Plus size={15} />
              新建 Bot
            </button>
          </div>

          <div
            role="group"
            aria-label="Bot 范围"
            className="mt-3 flex gap-1 rounded-lg bg-black/5 p-1 dark:bg-white/5"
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
                    scope === value
                      ? "color-mix(in srgb, var(--signal) 12%, transparent)"
                      : undefined,
                }}
              >
                {value === "global" ? "全局" : "当前工作区"}
              </button>
            ))}
          </div>

          <p
            className="mt-2 px-1 text-xs leading-5"
            style={{ color: "var(--text-muted)" }}
          >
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
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-4">
          {available.length > 0 ? (
            <div className="space-y-0.5">{available.map(renderBot)}</div>
          ) : (
            <div className="flex flex-col items-center gap-3 px-4 py-10 text-center">
              <Bot size={30} style={{ color: "var(--text-muted)" }} />
              <p
                className="text-sm"
                style={{ color: "var(--text-muted)" }}
              >
                {archived.length > 0 ? "暂无活跃的 Bot" : "还没有 Bot"}
              </p>
              <button
                type="button"
                onClick={createBot}
                className="inline-flex items-center gap-1.5 rounded-lg px-3 py-2 text-sm font-medium"
                style={{
                  color: "var(--signal)",
                  backgroundColor:
                    "color-mix(in srgb, var(--signal) 12%, transparent)",
                }}
              >
                <Plus size={16} />
                创建 Bot
              </button>
            </div>
          )}

          {archived.length > 0 && (
            <div className="mt-4">
              <button
                type="button"
                aria-expanded={showArchived || Boolean(active?.archived_at)}
                onClick={() => setShowArchived((value) => !value)}
                className="flex min-h-9 w-full items-center gap-1.5 rounded-md px-2 text-xs font-medium hover:bg-black/5 dark:hover:bg-white/5"
                style={{ color: "var(--text-muted)" }}
              >
                <Archive size={13} />
                已归档
                <span className="tabular ml-auto text-[11px]">
                  {archived.length}
                </span>
              </button>
              {(showArchived || active?.archived_at) && (
                <div className="mt-1 space-y-0.5">
                  {archived.map(renderBot)}
                </div>
              )}
            </div>
          )}
        </div>
      </aside>

      {active ? (
        <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          <header
            className="flex min-h-12 shrink-0 items-center gap-2 border-b px-2 py-1.5 md:px-4"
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

            <Bot
              size={17}
              className="hidden shrink-0 md:block"
              style={{ color: "var(--signal)" }}
            />
            <div className="min-w-0 flex-1">
              <h2 className="truncate text-sm font-semibold">
                {botName(active)}
              </h2>
              <div
                className="truncate text-xs"
                style={{ color: "var(--text-muted)" }}
                title={active.bot_scope === "workspace" ? active.workspace : undefined}
              >
                {active.bot_scope !== "workspace"
                  ? "全局"
                  : `${active.workspace === workspace ? "当前工作区" : "工作区"} · ${active.workspace}`}
              </div>
            </div>

            {active.archived_at && (
              <span
                className="shrink-0 text-xs"
                style={{ color: "var(--text-muted)" }}
              >
                已归档
              </span>
            )}

            <button
              type="button"
              aria-haspopup="dialog"
              onClick={() => setPermissionsOpen(true)}
              className="inline-flex min-h-9 shrink-0 items-center gap-1 rounded-md px-2 text-xs hover:bg-black/5 dark:hover:bg-white/5"
            >
              <Shield size={15} /> 权限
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
              <span className="hidden sm:inline">修改职责</span>
            </button>

            <button
              type="button"
              title={active.archived_at ? "恢复 Bot" : "归档 Bot"}
              aria-label={active.archived_at ? "恢复 Bot" : "归档 Bot"}
              disabled={archive.isPending}
              onClick={() =>
                archive.mutate({
                  sessionId: active.session_id,
                  archived: !active.archived_at,
                })
              }
              className="inline-flex min-h-9 min-w-9 shrink-0 items-center justify-center gap-1.5 rounded-md px-2 text-xs hover:bg-black/5 disabled:opacity-50 dark:hover:bg-white/5"
            >
              {active.archived_at ? (
                <ArchiveRestore size={16} />
              ) : (
                <Archive size={16} />
              )}
              <span className="hidden sm:inline">
                {active.archived_at ? "恢复" : "归档"}
              </span>
            </button>
          </header>

          {archive.isError &&
            archive.variables?.sessionId === active.session_id && (
              <div
                role="alert"
                className="shrink-0 px-4 py-2 text-xs text-red-500"
              >
                {archive.error.message}
              </div>
            )}

          <div
            key={active.session_id}
            className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
          >
            {children(() => setPermissionsOpen(true))}
            {permissionsOpen && (
              <BotPermissions bot={active} onClose={() => setPermissionsOpen(false)} />
            )}
          </div>
        </main>
      ) : (
        <main className="hidden min-h-0 min-w-0 flex-1 flex-col items-center justify-center px-6 text-center md:flex">
          <Bot size={36} style={{ color: "var(--text-muted)" }} />
          <h2 className="mt-4 text-base font-medium">
            {available.length > 0 ? "选择一个 Bot 开始对话" : "创建你的 Bot"}
          </h2>
          <p
            className="mt-2 max-w-sm text-sm leading-6"
            style={{ color: "var(--text-muted)" }}
          >
            为 Bot 设置名字和长期职责，随时从这里继续对话。
          </p>
          <button
            type="button"
            onClick={createBot}
            className="mt-5 inline-flex items-center gap-1.5 rounded-lg px-4 py-2 text-sm font-medium"
            style={{
              color: "var(--signal)",
              backgroundColor:
                "color-mix(in srgb, var(--signal) 12%, transparent)",
            }}
          >
            <Plus size={16} />
            新建 Bot
          </button>
        </main>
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
              backgroundColor: "var(--bg, Canvas)",
              borderColor: "var(--border-subtle)",
            }}
          >
            <div className="mb-5 flex items-center justify-between gap-3">
              <h2
                id="bot-editor-title"
                className="flex items-center gap-2 text-base font-semibold"
              >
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
                      onChange={() =>
                        setEditor({ ...editor, workspace: undefined })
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
                      onChange={() => setEditor({ ...editor, workspace })}
                    />
                    当前工作区
                  </label>
                </div>

                <p
                  className="mt-1 break-all text-xs leading-5"
                  style={{ color: "var(--text-muted)" }}
                >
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
              onChange={(event) =>
                setEditor({ ...editor, name: event.target.value })
              }
              placeholder="例如，项目协调员"
              className="w-full rounded-lg border bg-transparent px-3 py-2 text-base outline-none focus:ring-1 sm:text-sm"
              style={{ borderColor: "var(--border-subtle)" }}
            />

            <label
              htmlFor="bot-instructions"
              className="mb-1.5 mt-4 text-sm font-medium"
            >
              长期指令
            </label>
            <textarea
              id="bot-instructions"
              rows={7}
              disabled={save.isPending}
              value={editor.instructions}
              onChange={(event) =>
                setEditor({ ...editor, instructions: event.target.value })
              }
              placeholder="例如，查阅各项目最近的对话，整理未完成事项，按优先级分派任务并跟踪进展。"
              className="min-h-32 w-full resize-y rounded-lg border bg-transparent px-3 py-2 text-base leading-6 outline-none focus:ring-1 sm:text-sm"
              style={{ borderColor: "var(--border-subtle)" }}
            />
            <p
              className="mt-1.5 text-xs leading-5"
              style={{ color: "var(--text-muted)" }}
            >
              描述 Bot 的职责、工作方式和需要遵守的约定。可以留空，之后随时修改。
            </p>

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
                  backgroundColor:
                    "color-mix(in srgb, var(--signal) 15%, transparent)",
                }}
              >
                {save.isPending
                  ? "保存中…"
                  : editor.sessionId
                    ? "保存"
                    : "创建 Bot"}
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
  useEffect(() => { dialog.current?.showModal(); }, []);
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
      onClick={(e) => { if (e.target === e.currentTarget) onClose(); }}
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
            <button type="button" disabled={change.isPending} onClick={() => change.mutate({ set_mode: "build" })}
              className="rounded border border-[var(--border-default)] px-2 py-1">
              切换到 Build
            </button>
          </div>
        ) : (
          <PermissionControls permissions={details?.permissions} busy={change.isPending} applyControl={change.mutate} />
        )}
        {(show.error || change.error) && <p role="alert">{(show.error ?? change.error)?.message}</p>}
        {change.data?.report && <p role="status">{change.data.report}</p>}
        <hr className="border-[var(--border-subtle)]" />
        <WorkspaceTrust workspace={workspace} scope={bot.bot_scope ?? "global"} />
      </div>
    </dialog>
  );
}
