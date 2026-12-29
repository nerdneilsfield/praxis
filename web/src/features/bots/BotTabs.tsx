import { useEffect, useRef, useState } from "react";
import { Pin, X } from "lucide-react";
import { TabAction, TabMenu, tabStripWheel, useTabStrip } from "../../components/TabInteractions";
import { useConnection } from "../../rpc/connection";
import type { SessionSummary } from "../../rpc/types.generated";
import { loadStringArray, saveStringArrayPref, useAppStore } from "../../stores/app";
import { moveInGroup } from "../../utils/tabOrder";
import { copyText } from "../../utils/clipboard";
import { botHref, botName, status } from "./botModel";

const tabKey = "praxis-open-bot-tabs";

export function BotTabs({
  bots,
  active,
  sidebar,
  edit,
  tag,
  duplicate,
}: {
  bots: SessionSummary[];
  active: SessionSummary;
  sidebar: boolean;
  edit: (bot: SessionSummary) => void;
  tag: (bot: SessionSummary) => void;
  duplicate: (bot: SessionSummary) => void;
}) {
  const { storage } = useConnection();
  const pins = useAppStore((s) => s.pinnedSessions);
  const [open, setOpen] = useState(() => loadStringArray(storage, tabKey));
  const current = active.session_id;
  const activeRow = useRef<HTMLDivElement>(null);
  const byId = new Map(bots.filter((b) => !b.archived_at).map((b) => [b.session_id, b]));
  const ids = open.filter((id) => byId.has(id));
  if (!active.archived_at && !ids.includes(current) && window.location.hash === botHref(current, sidebar))
    ids.push(current);
  ids.sort((a, b) => Number(pins.includes(b)) - Number(pins.includes(a)));
  function save(next: string[]) {
    saveStringArrayPref(storage, tabKey, next);
    setOpen(next);
  }
  useEffect(() => {
    if (ids.length !== open.length || ids.some((id, i) => id !== open[i])) save(ids);
  });
  useEffect(() => {
    activeRow.current?.scrollIntoView({ inline: "nearest", block: "nearest" });
  }, [current, pins]);
  const strip = useTabStrip(
    ids,
    (from, to) =>
      save(
        moveInGroup(
          ids,
          ids.filter((id) => pins.includes(id) === pins.includes(from)),
          from,
          to,
        ),
      ),
    pins,
  );
  const target = strip.menu && byId.get(strip.menu.key);
  function close(closing: string[]) {
    const keep = ids.filter((id) => !closing.includes(id));
    if (closing.includes(current)) {
      const next = ids.slice(ids.indexOf(current) + 1).find((id) => keep.includes(id)) ?? keep.at(-1);
      window.location.hash = next ? botHref(next, sidebar) : sidebar ? "" : "#/bots";
    }
    save(keep);
  }
  if (!ids.length || (sidebar && ids.length === 1)) return null;
  return (
    <>
      <nav
        aria-label="Bot 标签页"
        ref={tabStripWheel}
        className="flex min-w-0 shrink-0 gap-1 overflow-x-auto border-b border-[var(--border-subtle)] bg-[var(--bg-shell)] px-2 py-1"
      >
        {ids.map((id) => {
          const bot = byId.get(id)!;
          const name = botName(bot);
          return (
            <div
              key={id}
              {...strip.rowProps(id)}
              ref={id === current ? activeRow : undefined}
              onMouseDown={(e) => {
                if (e.button === 1) e.preventDefault();
              }}
              onAuxClick={(e) => {
                if (e.button === 1) {
                  e.preventDefault();
                  close([id]);
                }
              }}
              className={`flex max-w-56 shrink-0 items-center rounded-md px-1 text-xs ${id === current ? "bg-[var(--signal-soft)] text-[var(--signal)]" : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"}`}
            >
              <button
                type="button"
                className="flex min-h-8 min-w-0 items-center gap-1.5 px-1.5"
                aria-current={id === current ? "page" : undefined}
                title={`${name} · ${status(bot)} · ${bot.bot_scope === "workspace" ? bot.workspace : "全局"}`}
                onClick={() => {
                  window.location.hash = botHref(id, sidebar);
                }}
              >
                {pins.includes(id) && <Pin size={12} className="shrink-0" />}
                <span className="truncate">{name}</span>
                {(bot.waiting || bot.unread_count > 0 || bot.state === "running") && (
                  <span className="shrink-0 text-[var(--warn)]">
                    {bot.waiting ? "待确认" : bot.unread_count || "运行中"}
                  </span>
                )}
              </button>
              {strip.more(id, name)}
              <button
                type="button"
                data-tab-action
                aria-label={`关闭标签 ${name}`}
                title="仅关闭标签，保留 Bot 和任务"
                onClick={() => close([id])}
                className="shrink-0 rounded p-1.5 hover:bg-[var(--bg-hover)]"
              >
                <X size={13} />
              </button>
            </div>
          );
        })}
      </nav>
      {strip.menu && target && (
        <TabMenu anchor={strip.menu} label={botName(target)} dismiss={strip.dismiss}>
          {strip.movement}
          <BotActions bot={target} tag={tag} edit={edit} duplicate={duplicate} />
          <div className="my-1 border-t border-[var(--border-subtle)]" />
          {(
            [
              ["关闭其他标签", ids.filter((id) => id !== target.session_id)],
              ["关闭左侧标签", ids.slice(0, ids.indexOf(target.session_id))],
              ["关闭右侧标签", ids.slice(ids.indexOf(target.session_id) + 1)],
              ["关闭所有未置顶标签", ids],
            ] as const
          ).map(([label, group]) => {
            const closing = group.filter((id) => !pins.includes(id));
            return (
              <TabAction key={label} disabled={!closing.length} onClick={() => close(closing)}>
                {label}
              </TabAction>
            );
          })}
          <TabAction onClick={() => close([target.session_id])}>关闭标签</TabAction>
        </TabMenu>
      )}
    </>
  );
}

export function BotActions({
  bot,
  edit,
  tag,
  duplicate,
}: {
  bot: SessionSummary;
  edit: (bot: SessionSummary) => void;
  tag: (bot: SessionSummary) => void;
  duplicate: (bot: SessionSummary) => void;
}) {
  const pinned = useAppStore((s) => s.pinnedSessions.includes(bot.session_id));
  const togglePin = useAppStore((s) => s.togglePinnedSession);
  const pushToast = useAppStore((s) => s.pushToast);
  async function copy(value: string) {
    const ok = await copyText(value);
    pushToast(ok ? "ok" : "warn", ok ? "已复制" : "复制失败");
  }
  return (
    <>
      <TabAction onClick={() => togglePin(bot.session_id)}>{pinned ? "取消置顶" : "置顶 Bot"}</TabAction>
      <TabAction onClick={() => tag(bot)}>编辑分类标签</TabAction>
      <TabAction onClick={() => edit(bot)}>修改名称和职责</TabAction>
      <TabAction onClick={() => duplicate(bot)}>复制职责新建 Bot</TabAction>
      <TabAction onClick={() => void copy(bot.session_id)}>复制 Bot ID</TabAction>
      <TabAction disabled={!bot.bot_instructions} onClick={() => void copy(bot.bot_instructions!)}>
        复制长期指令
      </TabAction>
    </>
  );
}
