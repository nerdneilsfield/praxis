import React, { useEffect, useRef } from "react";
import { ChevronDown, ChevronUp, Search, X } from "lucide-react";

export interface TimelineSearchBarProps {
  open: boolean;
  /** Incrementing counter to force re-focus/select when Cmd/Ctrl+F is pressed while already open */
  focusTrigger: number;
  query: string;
  onQueryChange: (q: string) => void;
  matchCount: number;
  /** 0-based index into matched items, or -1 if none */
  activeMatchIndex: number;
  onNext: () => void;
  onPrev: () => void;
  onClose: () => void;
}

export const TimelineSearchBar: React.FC<TimelineSearchBarProps> = ({
  open,
  focusTrigger,
  query,
  onQueryChange,
  matchCount,
  activeMatchIndex,
  onNext,
  onPrev,
  onClose,
}) => {
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const el = inputRef.current;
    if (!el) return;
    el.focus();
    el.select();
  }, [open, focusTrigger]);

  if (!open) return null;

  const hasQuery = query.trim().length > 0;
  const counterLabel = hasQuery
    ? matchCount > 0
      ? `${activeMatchIndex + 1} / ${matchCount}`
      : "0 / 0"
    : "";

  return (
    <div
      role="search"
      aria-label="当前对话搜索"
      className="glass-surface praxis-animate-in sticky top-0 z-30 flex w-full shrink-0 items-center gap-1 border-b px-3 py-2 text-xs sm:absolute sm:right-4 sm:top-3 sm:w-[min(340px,calc(100%-2rem))] sm:rounded-xl sm:border sm:px-2.5 sm:py-1.5"
      style={{
        borderColor: "var(--border-default)",
        boxShadow: "var(--shadow-popover)",
      }}
    >
      <Search size={13} className="shrink-0" style={{ color: "var(--text-muted)" }} />
      <input
        ref={inputRef}
        type="text"
        value={query}
        data-timeline-search="true"
        onChange={(e) => onQueryChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            onClose();
          } else if (e.key === "Enter" && !e.nativeEvent.isComposing) {
            e.preventDefault();
            if (e.shiftKey) onPrev();
            else onNext();
          }
        }}
        placeholder="搜索当前对话..."
        aria-label="搜索当前对话"
        className="min-w-0 flex-1 bg-transparent py-0.5 text-base outline-none placeholder:text-[var(--text-muted)] sm:text-xs"
      />
      {hasQuery && (
        <span
          className="tabular shrink-0 px-1 text-[11px]"
          style={{
            color: matchCount > 0 ? "var(--text-secondary)" : "var(--danger)",
          }}
        >
          {counterLabel}
        </span>
      )}
      <div
        className="mx-0.5 h-3.5 w-px shrink-0"
        style={{ background: "var(--border-subtle)" }}
      />
      <button
        type="button"
        disabled={matchCount === 0}
        onClick={onPrev}
        className="inline-flex min-h-8 min-w-8 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] disabled:opacity-35 sm:min-h-0 sm:min-w-0"
        style={{ color: "var(--text-secondary)" }}
        title="上一处匹配 (Shift+Enter)"
        aria-label="上一处匹配"
      >
        <ChevronUp size={13} />
      </button>
      <button
        type="button"
        disabled={matchCount === 0}
        onClick={onNext}
        className="inline-flex min-h-8 min-w-8 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] disabled:opacity-35 sm:min-h-0 sm:min-w-0"
        style={{ color: "var(--text-secondary)" }}
        title="下一处匹配 (Enter)"
        aria-label="下一处匹配"
      >
        <ChevronDown size={13} />
      </button>
      <button
        type="button"
        onClick={onClose}
        className="inline-flex min-h-8 min-w-8 items-center justify-center rounded p-1 hover:bg-[var(--bg-hover)] sm:min-h-0 sm:min-w-0"
        style={{ color: "var(--text-muted)" }}
        title="关闭搜索 (Esc)"
        aria-label="关闭搜索"
      >
        <X size={13} />
      </button>
    </div>
  );
};
