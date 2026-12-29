import { useEffect, useRef, useState } from "react";
import { useInfiniteQuery } from "@tanstack/react-query";
import { CopyMessageId } from "../chat/MessageReferenceActions";
import { X } from "lucide-react";
import { rpc } from "../../rpc/connection";
import type { SessionSummary } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";

interface BotHistoryProps {
  bot: SessionSummary;
  onClose: () => void;
  onJump: (seq: number) => void;
}

const kindLabels: Record<string, string> = {
  question: "提问",
  answer: "回答",
  report: "报告",
  error: "错误",
};

export function BotHistory({ bot, onClose, onJump }: BotHistoryProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
  }, []);
  const appendToDraft = useAppStore((s) => s.appendToDraft);
  const [input, setInput] = useState("");
  const [query, setQuery] = useState("");
  const search = useInfiniteQuery({
    queryKey: ["bot-history", bot.session_id, query],
    enabled: !!query,
    initialPageParam: undefined as number | undefined,
    queryFn: ({ pageParam }) =>
      rpc.call("session/search", {
        scope: { session_id: bot.session_id },
        query,
        sort: "recent",
        before: pageParam,
        limit: 30,
      }),
    getNextPageParam: (page) => page.next_before,
    retry: false,
    gcTime: 0,
  });
  const hits = search.data?.pages.flatMap((page) => page.items);

  return (
    <dialog
      ref={dialog}
      aria-labelledby="bot-history-title"
      className="m-auto w-[min(38rem,94vw)] overflow-hidden rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0 text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/40"
      onCancel={onClose}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="flex max-h-[85dvh] flex-col">
        <header className="shrink-0 px-4 pb-3 pt-2">
          <div className="flex items-center justify-between gap-2">
            <h2 id="bot-history-title" className="truncate font-semibold">
              搜索历史 · {bot.name || bot.title || "未命名 Bot"}
            </h2>
            <button type="button" aria-label="关闭" className="-mr-3 p-3" onClick={onClose}>
              <X size={18} />
            </button>
          </div>
          <form
            className="flex gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              if (input.trim() === query && query) void search.refetch();
              else setQuery(input.trim());
            }}
          >
            <input
              autoFocus
              type="search"
              aria-label="搜索当前 Bot 的对话"
              placeholder="搜索当前 Bot 的对话"
              className="min-w-0 flex-1 rounded-lg border border-[var(--border-default)] bg-transparent px-3 text-base"
              value={input}
              onChange={(event) => {
                setInput(event.target.value);
                setQuery("");
              }}
            />
            <button
              className="min-h-11 rounded-lg bg-[var(--signal-soft)] px-4 font-medium text-[var(--signal)] disabled:opacity-50"
              disabled={!input.trim() || search.isFetching}
            >
              搜索
            </button>
          </form>
        </header>
        <div className="min-h-0 overflow-y-auto overscroll-contain px-4">
          {search.isFetching && !search.isFetchingNextPage && (
            <p className="pb-4" role="status">
              正在搜索…
            </p>
          )}
          {hits?.length === 0 && (
            <p className="pb-4" role="status">
              未找到匹配的对话
            </p>
          )}
          {hits?.map((hit) => (
            <article key={hit.cursor} className="border-t border-[var(--border-subtle)] pt-3">
              <div className="flex flex-wrap justify-between gap-1 text-xs text-[var(--text-secondary)]">
                <span>
                  {kindLabels[hit.kind] ?? hit.kind} · #{hit.seq}
                </span>
                <time dateTime={hit.at}>{new Date(hit.at).toLocaleString("zh-CN")}</time>
              </div>
              <p className="mt-2 whitespace-pre-wrap leading-relaxed [overflow-wrap:anywhere]">
                {hit.snippet}
              </p>
              <div className="flex flex-wrap justify-end gap-2">
                {hit.kind !== "title" && <CopyMessageId sessionId={hit.session_id} seq={hit.seq} className="min-h-9 px-1 text-xs" />}
                <button
                  className="min-h-11 px-2"
                  onClick={() => {
                    appendToDraft(bot.session_id, hit.snippet);
                    onClose();
                  }}
                >
                  追加到草稿
                </button>
                <button
                  className="min-h-11 px-2 font-medium text-[var(--signal)]"
                  onClick={() => {
                    onJump(hit.seq);
                    onClose();
                  }}
                >
                  跳转
                </button>
              </div>
            </article>
          ))}
          {search.error && (
            <p role="alert" className="pb-3 [overflow-wrap:anywhere]">
              搜索失败，{search.error.message}
            </p>
          )}
          {search.hasNextPage && (
            <button
              className="min-h-11 w-full border-t border-[var(--border-subtle)]"
              disabled={search.isFetching}
              onClick={() => void search.fetchNextPage()}
            >
              {search.isFetchingNextPage ? "正在加载…" : "加载更早的结果"}
            </button>
          )}
        </div>
      </div>
    </dialog>
  );
}
