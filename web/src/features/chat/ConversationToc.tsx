import React, { useEffect, useRef, useState } from "react";
import { formatFullDateTime, formatShortTime, parseEventDate } from "../../utils/time";

export interface TocTurnEntry {
  /** 1-based user turn ordinal */
  turnNumber: number;
  /** Row index inside Timeline items array */
  itemIndex: number;
  /** Event seq of the user message */
  seq: number;
  /** First-line preview text */
  snippet: string;
  searchText?: string;
  /** RFC3339 timestamp */
  at?: string;
}

export interface ConversationTocProps {
  turns: TocTurnEntry[];
  tools: TocTurnEntry[];
  files: TocTurnEntry[];
  /** 0-based index into `turns` corresponding to the currently visible viewport range */
  activeTurnIdx: number;
  onJumpToTurn: (itemIndex: number, seq: number) => void;
}

function formatRelativeTime(at?: string): string {
  const d = parseEventDate(at);
  if (!d) return "";
  const diffSec = Math.floor((Date.now() - d.getTime()) / 1000);
  if (diffSec < 0) return formatShortTime(at);
  if (diffSec < 60) return "刚刚";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}分钟前`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}小时前`;
  const diffDay = Math.floor(diffHr / 24);
  if (diffDay < 7) return `${diffDay}天前`;
  return `${d.getMonth() + 1}/${d.getDate()}`;
}

export const ConversationToc: React.FC<ConversationTocProps> = React.memo(
  ({ turns, tools, files, activeTurnIdx, onJumpToTurn }) => {
    const [open, setOpen] = useState(false);
    const [tab, setTab] = useState("问题");
    const [query, setQuery] = useState("");
    const sections = [
      { label: "问题", entries: turns },
      { label: "工具", entries: tools },
      { label: "文件", entries: files },
    ];
    const selected = sections.find(section => section.label === tab && section.entries.length)
      ?? sections.find(section => section.entries.length);
    const filter = query.trim().toLowerCase();
    const rows = !filter ? selected?.entries : selected?.entries.filter(entry =>
      entry.snippet.toLowerCase().includes(filter) ||
      entry.searchText?.toLowerCase().includes(filter)
    );
    const closeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const navRef = useRef<HTMLElement>(null);
    const activeRowRef = useRef<HTMLButtonElement | null>(null);

    const handleEnter = () => {
      if (closeTimerRef.current) {
        clearTimeout(closeTimerRef.current);
        closeTimerRef.current = null;
      }
      setOpen(true);
    };

    const handleLeave = () => {
      if (closeTimerRef.current) clearTimeout(closeTimerRef.current);
      closeTimerRef.current = setTimeout(() => {
        closeTimerRef.current = null;
        if (!navRef.current?.querySelector("input:focus, :focus-visible")) setOpen(false);
      }, 130);
    };

    useEffect(
      () => () => {
        if (closeTimerRef.current) clearTimeout(closeTimerRef.current);
      },
      [],
    );

    useEffect(() => {
      if (open && activeRowRef.current) {
        const row = activeRowRef.current;
        const list = row.parentElement!;
        const top = row.offsetTop - list.scrollTop;
        if (top < 0) list.scrollTop += top;
        else if (top + row.offsetHeight > list.clientHeight) {
          list.scrollTop += top + row.offsetHeight - list.clientHeight;
        }
      }
    }, [open, activeTurnIdx, tab, filter]);

    if (!selected || !rows) return null;

    return (
      <nav
        ref={navRef}
        aria-label="对话目录"
        onPointerEnter={(e) => { if (e.pointerType === "mouse") handleEnter(); }}
        onMouseLeave={handleLeave}
        onFocus={(e) => { if (e.target.matches(":focus-visible")) handleEnter(); }}
        onBlur={event => {
          if (!event.currentTarget.contains(event.relatedTarget)) handleLeave();
        }}
        onKeyDown={event => {
          event.stopPropagation();
          if (event.key === "Escape") {
            (event.target as HTMLElement).blur();
            setOpen(false);
          }
        }}
        className="conversation-toc pointer-events-auto absolute z-20 flex items-center"
      >
        {/* Translucent glass popover on hover */}
        {open && (
          <div
            className="toc-panel glass-surface praxis-animate-in mr-1.5 flex w-64 max-w-[min(272px,100cqw-64px)] flex-col overflow-hidden rounded-xl border"
            style={{
              borderColor: "var(--border-default)",
              boxShadow: "var(--shadow-popover)",
            }}
          >
            <div
              className="flex items-center justify-between border-b px-3 py-1.5 text-[11px]"
              style={{
                borderColor: "var(--border-subtle)",
                color: "var(--text-muted)",
              }}
            >
              <span className="font-medium tracking-wide">对话目录 · 已加载</span>
              <span className="tabular">{turns.length} 轮</span>
            </div>
            <div className="flex justify-around px-2 py-1 text-xs">
              {sections.map(({ label, entries }) => (
                <button
                  key={label}
                  type="button"
                  disabled={!entries.length}
                  aria-pressed={selected.label === label}
                  className="px-1 py-1 aria-pressed:text-[var(--signal)] disabled:opacity-40"
                  onClick={() => setTab(label)}
                >
                  {label} {entries.length}
                </button>
              ))}
            </div>
            <input
              aria-label="筛选目录"
              placeholder={`筛选${selected.label}`}
              value={query}
              onChange={event => setQuery(event.target.value)}
              className="mx-2 rounded border border-[var(--border-subtle)] bg-transparent px-2 py-1 text-xs"
            />
            <div className="relative max-h-[42vh] overflow-y-auto overscroll-contain py-1">
              {!rows.length && <p className="p-3 text-xs">无匹配项</p>}
              {rows.map((turn, idx) => {
                const isActive = turn === turns[activeTurnIdx];
                const relTime = formatRelativeTime(turn.at);
                return (
                  <button
                    key={`${turn.seq}-${idx}`}
                    ref={isActive ? activeRowRef : undefined}
                    type="button"
                    onClick={event => {
                      event.currentTarget.blur();
                      setOpen(false);
                      onJumpToTurn(turn.itemIndex, turn.seq);
                    }}
                    className="group relative flex w-full items-center gap-2 px-3 py-1.5 text-left text-xs hover:bg-[var(--bg-hover)]"
                    style={{
                      background: isActive ? "var(--signal-soft)" : "transparent",
                    }}
                    title={turn.snippet}
                  >
                    <span
                      className="absolute inset-y-1 left-0.5 w-0.5 rounded-full"
                      style={{
                        background: isActive ? "var(--signal)" : "transparent",
                      }}
                    />
                    <span
                      className="mono tabular shrink-0 text-[11px] font-medium"
                      style={{
                        color: isActive ? "var(--signal)" : "var(--text-muted)",
                      }}
                    >
                      {turn.turnNumber ? `#${turn.turnNumber}` : "·"}
                    </span>
                    <span
                      className="min-w-0 flex-1 truncate"
                      style={{
                        color: isActive ? "var(--text-primary)" : "var(--text-secondary)",
                        fontWeight: isActive ? 500 : 400,
                      }}
                    >
                      {turn.snippet}
                    </span>
                    {relTime && (
                      <span
                        className="tabular shrink-0 text-[length:var(--meta-size)]"
                        style={{ color: "var(--text-muted)" }}
                        title={formatFullDateTime(turn.at)}
                      >
                        {relTime}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          </div>
        )}

        {/* Minimalist horizontal tick rail */}
        <div
          className="toc-rail flex flex-col items-center overflow-y-auto overscroll-contain rounded-full"
          style={{
            background: open ? "var(--bg-surface-glass)" : "transparent",
          }}
        >
          <button type="button" aria-label="打开对话目录" title="对话目录" aria-expanded={open}
            className="size-8 shrink-0 rounded-full bg-[var(--bg-surface)] text-sm text-[var(--text-muted)] hover:bg-[var(--bg-hover)]"
            onClick={(e) => {
              if (open && e.nativeEvent instanceof PointerEvent && e.nativeEvent.pointerType === "touch") setOpen(false);
              else handleEnter();
            }}>☰</button>
          {turns.map((turn, idx) => {
            const isActive = idx === activeTurnIdx;
            return (
              <button
                key={turn.seq}
                type="button"
                onClick={() => onJumpToTurn(turn.itemIndex, turn.seq)}
                aria-label={`跳转到第 ${turn.turnNumber} 轮：${turn.snippet}`}
                title={`#${turn.turnNumber} ${turn.snippet}`}
                className="toc-tick size-6 shrink-0 items-center justify-center"
              >
                <span
                  className="block rounded-full transition-all"
                  style={{
                    width: isActive ? "16px" : open ? "10px" : "8px",
                    height: isActive ? "2.5px" : "2px",
                    background: isActive ? "var(--signal)" : "var(--border-strong)",
                    opacity: isActive ? 1 : open ? 0.85 : 0.6,
                  }}
                />
              </button>
            );
          })}
        </div>
      </nav>
    );
  },
);
ConversationToc.displayName = "ConversationToc";
