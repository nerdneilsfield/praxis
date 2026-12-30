import { fromMarkdown } from "mdast-util-from-markdown";
import { toString } from "mdast-util-to-string";
import { RichMarkdown } from "../../components/RichMarkdown";
import { MoreActions } from "../../components/TabInteractions";
import { messageBody } from "../chat/messageReference";
import { CopyMessageId } from "../chat/MessageReferenceActions";
import { useState } from "react";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { CalendarClock, ChevronRight, RefreshCw } from "lucide-react";
import { rpc } from "../../rpc/connection";
import { useAppStore } from "../../stores/app";
import { botName, botScope, scopeLabel } from "./botModel";
import { isSystemSchedule } from "./BotSchedulesApi";
import type { SearchHit, SessionSummary } from "../../rpc/types.generated";

const shortTime = new Intl.DateTimeFormat("zh-CN", {
  month: "long", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false,
});

function ResultTime({ at }: { at: string | number }) {
  if (at === "") return null;
  const date = new Date(at);
  return <time className="text-xs text-[var(--text-muted)]" dateTime={date.toISOString()} title={date.toLocaleString("zh-CN")}>
    {shortTime.format(date)}
  </time>;
}

function snippet(text: string) {
  return fromMarkdown(text).children.map(node => toString(node, {includeHtml: false})).join(" ").replace(/\s+/g, " ").trim();
}

const tabs = { recent: "最近交付", errors: "异常", upcoming: "即将运行" };
const action = "rounded-md px-2 py-2 text-[var(--accent)] hover:bg-[var(--accent-soft)]";
export function BotResults({
  bots,
  scopeName,
}: {
  bots: SessionSummary[];
  scopeName: (path: string) => string;
}) {
  const [tab, setTab] = useState<keyof typeof tabs>("recent");
  const byId = new Map(bots.map((bot) => [bot.session_id, bot]));
  const ids = [...byId.keys()].sort();
  const history = useInfiniteQuery({
    queryKey: ["bot-results", ids, tab, bots.map((b) => b.state)],
    gcTime: 0,
    enabled: tab !== "upcoming",
    initialPageParam: undefined as number | undefined,
    queryFn: ({ pageParam }) =>
      rpc.call("session/search", {
        scope: { session_ids: ids },
        kinds: tab === "errors" ? ["error"] : ["answer", "report"],
        sort: "recent",
        limit: 4,
        before: pageParam,
      }),
    getNextPageParam: (p) => p.next_before,
    refetchInterval: bots.some((b) => b.state === "running") ? 10000 : false,
  });
  const plans = useQuery({
    queryKey: ["schedules", "bots-home"],
    enabled: tab === "upcoming",
    queryFn: () => rpc.call("schedule/list", {}),
    staleTime: 0,
  });
  const current = tab === "upcoming" ? plans : history;
  const rows =
    plans.data?.schedules
      .filter((p) => byId.has(p.session_id) && !isSystemSchedule(p))
      .sort((a, b) => a.next_at - b.next_at) ?? [];
  const hits = history.data?.pages.flatMap((p) => p.items).filter((h) => byId.has(h.session_id)) ?? [];
  return (
    <section aria-label="Bot 工作动态" className="my-4 min-w-0 text-sm">
      <header className="mb-2 flex flex-wrap items-center border-b border-[var(--border-default)]">
        {(Object.keys(tabs) as (keyof typeof tabs)[]).map((t) => (
          <button
            key={t}
            onClick={() => setTab(t)}
            aria-pressed={t === tab}
            className="border-b-2 border-transparent px-2 py-2.5 text-[var(--text-secondary)] aria-pressed:border-[var(--accent)] aria-pressed:font-semibold aria-pressed:text-[var(--accent)]"
          >
            {tabs[t]}
          </button>
        ))}
        <button
          className={"ml-auto " + action}
          aria-label="刷新工作动态"
          disabled={current.isFetching}
          onClick={() => void current.refetch()}
        >
          <RefreshCw size={14} />
        </button>
      </header>
      {current.error ? (
        <p role="alert">{current.error.message}</p>
      ) : current.isLoading ? (
        <p>正在读取…</p>
      ) : tab === "upcoming" ? (
        rows.length ? (
          rows.map((p) => (
            <a
              href={`#/bots/${p.session_id}`}
              key={p.id}
              className="flex min-w-0 items-center gap-2 rounded-md px-2 py-3 hover:bg-[var(--bg-hover)]"
            >
              <CalendarClock size={16} className="shrink-0 text-[var(--accent)]" />
              <div className="min-w-0">
                <p className="truncate font-medium">
                  {botName(byId.get(p.session_id)!)} · {scopeName(botScope(byId.get(p.session_id)!))} ·{" "}
                  <ResultTime at={p.next_at} />
                </p>
                <p className="truncate text-[var(--text-secondary)]">{p.prompt}</p>
              </div>
            </a>
          ))
        ) : (
          <p className="p-2 text-[var(--text-muted)]">当前范围内没有待运行的计划。</p>
        )
      ) : hits.length ? (
        <>
          {hits.map((hit) => (
            <Delivery
              key={hit.cursor}
              hit={hit}
              bots={bots}
              source={byId.get(hit.session_id)!}
              scopeName={scopeName}
            />
          ))}
          {history.hasNextPage && (
            <button
              className={action}
              disabled={history.isFetching}
              onClick={() => void history.fetchNextPage()}
            >
              更早的记录
            </button>
          )}
        </>
      ) : (
        <p className="p-2 text-[var(--text-muted)]">
          {tab === "recent" ? "Bot 完成任务后，结果会出现在这里。" : "当前范围内没有异常记录。"}
        </p>
      )}
    </section>
  );
}

function Delivery({
  hit,
  bots,
  source,
  scopeName,
}: {
  hit: SearchHit;
  bots: SessionSummary[];
  source: SessionSummary;
  scopeName: (path: string) => string;
}) {
  const [open, setOpen] = useState(false);
  const [target, setTarget] = useState(hit.session_id);
  const append = useAppStore((s) => s.appendToDraft);
  const detail = useQuery({
    queryKey: ["bot-result", hit.session_id, hit.seq],
    enabled: open,
    queryFn: () =>
      rpc.call("session/historyAround", { session_id: hit.session_id, seq: hit.seq, before: 0, after: 0 }),
  });
  const event = detail.data?.events.find(e => e.seq === hit.seq);
  const text = event && messageBody(event);
  return (
    <article className="border-b border-[var(--border-subtle)]">
      <button
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="flex w-full min-w-0 items-center gap-2 rounded-md px-2 py-2.5 text-left hover:bg-[var(--bg-hover)]"
      >
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-baseline gap-x-3">
            <strong className="min-w-0 truncate font-medium">{botName(source)}</strong>
            <span
              className="truncate text-xs text-[var(--text-muted)]"
              title={source.bot_scope === "workspace" ? source.workspace : "全局"}
            >
              {scopeName(botScope(source))}
            </span>
            <ResultTime at={hit.at} />
          </div>
          {!open && <p className="mt-1 truncate text-[var(--text-secondary)]">{snippet(hit.snippet)}</p>}
        </div>
        <ChevronRight size={15} className={open ? "rotate-90" : ""} />
      </button>
      {open && (
        <div className="rounded-lg bg-[var(--bg-surface)] p-3">
          <div className="max-h-[min(42dvh,24rem)] overflow-y-auto overscroll-contain pr-1 [overflow-wrap:anywhere]">
            {text ? <RichMarkdown content={text} workspace={source.workspace} />
              : detail.error?.message || (detail.isLoading ? "正在读取原文…" : "原事件未提供正文")}
          </div>
          <div className="mt-3 flex flex-wrap items-center gap-1 border-t border-[var(--border-subtle)] pt-2 text-xs">
            <a className="rounded-md bg-[var(--accent)] px-3 py-2 text-[var(--text-inverse)]" href={`#/bots/${hit.session_id}`}>
              打开对话
            </a>
            <select
              className="min-w-0 max-w-full flex-[1_1_9rem] rounded border border-[var(--border-default)] bg-[var(--bg-input)] p-1.5"
              aria-label="跟进 Bot"
              title={bots.find(bot => bot.session_id === target && bot.bot_scope === "workspace")?.workspace ?? "全局"}
              value={target}
              onChange={(e) => setTarget(e.target.value)}
            >
              {bots.map((bot) => (
                <option key={bot.session_id} value={bot.session_id} title={bot.bot_scope === "workspace" ? bot.workspace : "全局"}>
                  {botName(bot)} · {scopeLabel(botScope(bot))}
                </option>
              ))}
            </select>
            <button
              className={action}
              disabled={!text || !bots.some((bot) => bot.session_id === target)}
              onClick={() => {
                append(
                  target,
                  `参考 ${botName(source)} 的结果（${hit.session_id} #${hit.seq}）\n${text}\n\n下一步：`,
                );
                window.location.hash = `#/bots/${encodeURIComponent(target)}`;
              }}
            >
              追加到草稿
            </button>
            <MoreActions label="更多交付操作">
              <CopyMessageId sessionId={hit.session_id} seq={hit.seq} className="menu-row hover:bg-[var(--bg-hover)]" />
            </MoreActions>
          </div>
        </div>
      )}
    </article>
  );
}
