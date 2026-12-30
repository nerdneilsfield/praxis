import { secondaryTitle, sessionTitle } from "../utils/sessionTitle";
import { useId, useLayoutEffect, useRef, useState } from "react";
import type { SessionSummary } from "../rpc/types.generated";
import { fuzzyMatch } from "./fuzzyMatch";

interface Props {
  sessions: SessionSummary[];
  current: string | null | undefined;
  primary: string | null;
  onSelect: (id: string) => void;
}

export function SplitSessionPicker({ sessions, current, primary, onSelect }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const [query, setQuery] = useState("");
  const [highlight, setHighlight] = useState<string | null>();
  const matches = sessions.filter((s) =>
    fuzzyMatch(query, s.name, s.title, s.session_id, s.workspace),
  );
  const index = Math.max(0, matches.findIndex((s) => s.session_id === highlight));
  const selected = sessions.find((s) => s.session_id === current);
  const label = (s: SessionSummary) =>
    sessionTitle(s) +
    (s.session_id === primary ? " (主栏)" : "");

  useLayoutEffect(() => {
    if (dialog.current?.open) {
      document.getElementById(listId + index)?.scrollIntoView({ block: "nearest" });
    }
  }, [index, listId, query, highlight]);

  function choose(id: string) {
    dialog.current?.close();
    onSelect(id);
  }

  return (
    <>
      <button
        type="button"
        title={selected ? [label(selected), secondaryTitle(selected)].filter(Boolean).join(" · ") : "选择副栏会话"}
        aria-haspopup="dialog"
        className="min-h-8 min-w-0 flex-[1_1_8rem] truncate rounded border px-1.5 py-0.5 text-left text-xs"
        style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
        onClick={() => {
          setQuery("");
          setHighlight(current);
          dialog.current?.showModal();
          input.current?.focus();
          document.getElementById(listId + index)?.scrollIntoView({ block: "nearest" });
        }}
      >
        {selected ? label(selected) : "选择会话"}
      </button>
      <dialog
        ref={dialog}
        aria-label="选择副栏会话"
        className="m-auto w-[min(28rem,92vw)] rounded-lg border p-2 text-sm shadow-xl backdrop:bg-black/30"
        style={{ background: "var(--bg-input)", color: "var(--text-primary)", borderColor: "var(--border-default)" }}
        onClick={(e) => {
          if (e.target === e.currentTarget) e.currentTarget.close();
        }}
      >
        <input
          ref={input}
          role="combobox"
          aria-expanded="true"
          aria-controls={listId}
          aria-activedescendant={matches.length ? listId + index : undefined}
          aria-label="搜索会话"
          placeholder="搜索名称、标题、ID 或工作区"
          className="w-full border-b bg-transparent p-2"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setHighlight(null);
          }}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
            if (e.key === "Escape") dialog.current?.close();
            if (e.key === "Enter" && matches[index]) choose(matches[index].session_id);
            if ((e.key === "ArrowDown" || e.key === "ArrowUp") && matches.length) {
              e.preventDefault();
              const next = (index + (e.key === "ArrowDown" ? 1 : -1) + matches.length) % matches.length;
              setHighlight(matches[next].session_id);

            }
          }}
        />
        <div id={listId} role="listbox" className="max-h-[50dvh] overflow-auto">
          {!matches.length && <div className="p-3">无匹配会话</div>}
          {matches.map((s, i) => (
            <div
              key={s.session_id}
              id={listId + i}
              role="option"
              aria-selected={i === index}
              className="cursor-pointer rounded p-2 break-all"
              style={{ background: i === index ? "var(--accent-soft)" : undefined }}
              onClick={() => choose(s.session_id)}
            >
              {label(s)} {s.session_id === current && "✓ 当前"}
              <div className="text-xs" style={{ color: "var(--text-muted)" }}>
                {secondaryTitle(s) ? `${secondaryTitle(s)} · ` : ""}{s.workspace} · {s.session_id}
              </div>
            </div>
          ))}
        </div>
      </dialog>
    </>
  );
}
