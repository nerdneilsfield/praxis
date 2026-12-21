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
  /** RFC3339 timestamp */
  at?: string;
}

export interface ConversationTocProps {
  turns: TocTurnEntry[];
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
  ({ turns, activeTurnIdx, onJumpToTurn }) => {
    const [open, setOpen] = useState(false);
    const closeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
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
        setOpen(false);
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
        activeRowRef.current.scrollIntoView({ block: "nearest" });
      }
    }, [open, activeTurnIdx]);

    if (turns.length < 3) return null;

    return (
      <nav
        aria-label="对话目录"
        onMouseEnter={handleEnter}
        onMouseLeave={handleLeave}
        className="pointer-events-auto absolute right-2 top-1/2 z-20 hidden -translate-y-1/2 items-center lg:flex"
      >
        {/* Translucent glass popover on hover */}
        {open && (
          <div
            className="glass-surface praxis-animate-in mr-1.5 flex w-64 max-w-[272px] flex-col overflow-hidden rounded-xl border"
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
              <span className="font-medium tracking-wide">对话目录</span>
              <span className="tabular">{turns.length} 轮</span>
            </div>
            <div className="max-h-[52vh] overflow-y-auto py-1">
              {turns.map((turn, idx) => {
                const isActive = idx === activeTurnIdx;
                const relTime = formatRelativeTime(turn.at);
                return (
                  <button
                    key={turn.seq}
                    ref={isActive ? activeRowRef : undefined}
                    type="button"
                    onClick={() => onJumpToTurn(turn.itemIndex, turn.seq)}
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
                      #{turn.turnNumber}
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
                        className="tabular shrink-0 text-[10px]"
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
          className="flex max-h-[54vh] flex-col items-end gap-1.5 overflow-y-auto rounded-full px-1.5 py-2"
          style={{
            background: open ? "var(--bg-surface-glass)" : "transparent",
          }}
        >
          {turns.map((turn, idx) => {
            const isActive = idx === activeTurnIdx;
            return (
              <button
                key={turn.seq}
                type="button"
                onClick={() => onJumpToTurn(turn.itemIndex, turn.seq)}
                aria-label={`跳转到第 ${turn.turnNumber} 轮：${turn.snippet}`}
                title={`#${turn.turnNumber} ${turn.snippet}`}
                className="flex h-2.5 items-center justify-end py-1"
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
