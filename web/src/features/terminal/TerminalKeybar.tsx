import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  ClipboardPaste,
  CornerDownLeft,
  X,
} from "lucide-react";

export type ModifierState = "off" | "armed" | "locked";

const CTRL_PUNCT_MAP: Record<string, string> = {
  "@": "\x00",
  "[": "\x1b",
  "\\": "\x1c",
  "]": "\x1d",
  "^": "\x1e",
  _: "\x1f",
  "?": "\x7f",
};

/**
 * Apply sticky Ctrl and Alt modifiers to terminal input data.
 * Only "armed" modifiers are marked consumed; "locked" modifiers stay active.
 */
export function applyTerminalModifiers(
  data: string,
  ctrl: ModifierState,
  alt: ModifierState,
): { out: string; consumeCtrl: boolean; consumeAlt: boolean } {
  if (!data) {
    return { out: data, consumeCtrl: false, consumeAlt: false };
  }

  let out = data;
  let consumeCtrl = false;
  let consumeAlt = false;

  if (ctrl !== "off" && data.length === 1) {
    const code = data.charCodeAt(0);
    if (code >= 97 && code <= 122) {
      out = String.fromCharCode(code - 96);
    } else if (code >= 65 && code <= 90) {
      out = String.fromCharCode(code - 64);
    } else if (data in CTRL_PUNCT_MAP) {
      out = CTRL_PUNCT_MAP[data];
    }
    consumeCtrl = ctrl === "armed";
  }

  if (alt !== "off" && out.length >= 1) {
    out = `\x1b${out}`;
    consumeAlt = alt === "armed";
  }

  return { out, consumeCtrl, consumeAlt };
}

type KeybarDrawer = "none" | "symbols" | "fn" | "paste";

interface KeyDef {
  id: string;
  label: string;
  seq: string;
  title?: string;
  applyMods?: boolean;
}

const SYMBOL_KEYS: readonly string[] = [
  "/",
  "|",
  "-",
  "_",
  "~",
  "`",
  "\\",
  "$",
  "*",
  "?",
  "<",
  ">",
  "[",
  "]",
  "{",
  "}",
  '"',
  "'",
  "=",
  "&",
  ";",
];

const NAV_KEYS: readonly KeyDef[] = [
  { id: "home", label: "Home", seq: "\x1b[H", title: "Home (行首)" },
  { id: "end", label: "End", seq: "\x1b[F", title: "End (行尾)" },
  { id: "pgup", label: "PgUp", seq: "\x1b[5~", title: "Page Up" },
  { id: "pgdn", label: "PgDn", seq: "\x1b[6~", title: "Page Down" },
  { id: "del", label: "Del", seq: "\x1b[3~", title: "Delete" },
];

const FN_KEYS: readonly KeyDef[] = [
  { id: "f1", label: "F1", seq: "\x1bOP" },
  { id: "f2", label: "F2", seq: "\x1bOQ" },
  { id: "f3", label: "F3", seq: "\x1bOR" },
  { id: "f4", label: "F4", seq: "\x1bOS" },
  { id: "f5", label: "F5", seq: "\x1b[15~" },
  { id: "f6", label: "F6", seq: "\x1b[17~" },
  { id: "f7", label: "F7", seq: "\x1b[18~" },
  { id: "f8", label: "F8", seq: "\x1b[19~" },
  { id: "f9", label: "F9", seq: "\x1b[20~" },
  { id: "f10", label: "F10", seq: "\x1b[21~" },
  { id: "f11", label: "F11", seq: "\x1b[23~" },
  { id: "f12", label: "F12", seq: "\x1b[24~" },
];

const LINE_EDIT_KEYS: readonly KeyDef[] = [
  { id: "ctrl-a", label: "^A", seq: "\x01", title: "Ctrl+A (行首)" },
  { id: "ctrl-e", label: "^E", seq: "\x05", title: "Ctrl+E (行尾)" },
  { id: "ctrl-w", label: "^W", seq: "\x17", title: "Ctrl+W (删前词)" },
  { id: "ctrl-u", label: "^U", seq: "\x15", title: "Ctrl+U (删到行首)" },
  { id: "ctrl-k", label: "^K", seq: "\x0b", title: "Ctrl+K (删到行尾)" },
];

const SHELL_COMBO_KEYS: readonly KeyDef[] = [
  { id: "ctrl-c", label: "^C", seq: "\x03", title: "Ctrl+C (中断)" },
  { id: "ctrl-d", label: "^D", seq: "\x04", title: "Ctrl+D (EOF / 退出)" },
  { id: "ctrl-z", label: "^Z", seq: "\x1a", title: "Ctrl+Z (挂起)" },
  { id: "ctrl-l", label: "^L", seq: "\x0c", title: "Ctrl+L (清屏)" },
  { id: "ctrl-r", label: "^R", seq: "\x12", title: "Ctrl+R (搜索历史)" },
];

const ARROW_KEYS: readonly {
  id: string;
  label: string;
  seq: string;
  Icon: React.ComponentType<{ size?: number }>;
}[] = [
  { id: "arrow-up", label: "上方向键", seq: "\x1b[A", Icon: ArrowUp },
  { id: "arrow-down", label: "下方向键", seq: "\x1b[B", Icon: ArrowDown },
  { id: "arrow-left", label: "左方向键", seq: "\x1b[D", Icon: ArrowLeft },
  { id: "arrow-right", label: "右方向键", seq: "\x1b[C", Icon: ArrowRight },
];

const REPEAT_INITIAL_DELAY_MS = 360;
const REPEAT_INTERVAL_MS = 65;
const TAP_DRAG_THRESHOLD_PX = 10;

function nextModifierState(cur: ModifierState): ModifierState {
  if (cur === "off") return "armed";
  if (cur === "armed") return "locked";
  return "off";
}

export interface TerminalKeybarProps {
  ctrlState: ModifierState;
  altState: ModifierState;
  onCtrlStateChange: (next: ModifierState) => void;
  onAltStateChange: (next: ModifierState) => void;
  onSendData: (data: string) => void;
  onRestoreFocus: () => void;
}

export const TerminalKeybar: React.FC<TerminalKeybarProps> = ({
  ctrlState,
  altState,
  onCtrlStateChange,
  onAltStateChange,
  onSendData,
  onRestoreFocus,
}) => {
  const [drawer, setDrawer] = useState<KeybarDrawer>("none");
  const [pressedKey, setPressedKey] = useState<string | null>(null);
  const [pasteText, setPasteText] = useState("");

  const pasteInputRef = useRef<HTMLTextAreaElement | null>(null);
  const tapRef = useRef<{
    keyId: string;
    pointerId: number;
    x: number;
    y: number;
  } | null>(null);
  const repeatPointerRef = useRef<{
    pointerId: number;
    x: number;
    y: number;
  } | null>(null);
  const repeatDelayRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const repeatIntervalRef = useRef<ReturnType<typeof setInterval> | null>(null);

  const clearRepeatTimers = useCallback(() => {
    if (repeatDelayRef.current !== null) {
      clearTimeout(repeatDelayRef.current);
      repeatDelayRef.current = null;
    }
    if (repeatIntervalRef.current !== null) {
      clearInterval(repeatIntervalRef.current);
      repeatIntervalRef.current = null;
    }
    repeatPointerRef.current = null;
    setPressedKey((cur) => (cur?.startsWith("arrow-") ? null : cur));
  }, []);

  useEffect(() => clearRepeatTimers, [clearRepeatTimers]);

  const sendWithModifiers = useCallback(
    (raw: string, applyMods: boolean) => {
      if (!applyMods) {
        onSendData(raw);
        return;
      }
      const { out, consumeCtrl, consumeAlt } = applyTerminalModifiers(
        raw,
        ctrlState,
        altState,
      );
      if (consumeCtrl) onCtrlStateChange("off");
      if (consumeAlt) onAltStateChange("off");
      onSendData(out);
    },
    [ctrlState, altState, onCtrlStateChange, onAltStateChange, onSendData],
  );

  const sendCombo = useCallback(
    (seq: string) => {
      if (ctrlState === "armed") onCtrlStateChange("off");
      onSendData(seq);
    },
    [ctrlState, onCtrlStateChange, onSendData],
  );

  const makeTapHandlers = (keyId: string, action: () => void) => ({
    onPointerDown: (e: React.PointerEvent<HTMLButtonElement>) => {
      e.preventDefault();
      setPressedKey(keyId);
      tapRef.current = {
        keyId,
        pointerId: e.pointerId,
        x: e.clientX,
        y: e.clientY,
      };
    },
    onPointerMove: (e: React.PointerEvent<HTMLButtonElement>) => {
      const tap = tapRef.current;
      if (!tap || tap.keyId !== keyId || tap.pointerId !== e.pointerId) return;
      if (
        Math.hypot(e.clientX - tap.x, e.clientY - tap.y) >
        TAP_DRAG_THRESHOLD_PX
      ) {
        tapRef.current = null;
        setPressedKey((cur) => (cur === keyId ? null : cur));
      }
    },
    onPointerUp: (e: React.PointerEvent<HTMLButtonElement>) => {
      const tap = tapRef.current;
      tapRef.current = null;
      setPressedKey((cur) => (cur === keyId ? null : cur));
      if (tap && tap.keyId === keyId && tap.pointerId === e.pointerId) {
        action();
        onRestoreFocus();
      }
    },
    onPointerCancel: () => {
      if (tapRef.current?.keyId === keyId) tapRef.current = null;
      setPressedKey((cur) => (cur === keyId ? null : cur));
    },
    onPointerLeave: () => {
      if (tapRef.current?.keyId === keyId) tapRef.current = null;
      setPressedKey((cur) => (cur === keyId ? null : cur));
    },
  });

  const makeArrowHandlers = (keyId: string, seq: string) => ({
    onPointerDown: (e: React.PointerEvent<HTMLButtonElement>) => {
      e.preventDefault();
      clearRepeatTimers();
      setPressedKey(keyId);
      repeatPointerRef.current = {
        pointerId: e.pointerId,
        x: e.clientX,
        y: e.clientY,
      };
      onSendData(seq);
      repeatDelayRef.current = setTimeout(() => {
        repeatDelayRef.current = null;
        onSendData(seq);
        repeatIntervalRef.current = setInterval(() => {
          onSendData(seq);
        }, REPEAT_INTERVAL_MS);
      }, REPEAT_INITIAL_DELAY_MS);
    },
    onPointerMove: (e: React.PointerEvent<HTMLButtonElement>) => {
      const p = repeatPointerRef.current;
      if (!p || p.pointerId !== e.pointerId) return;
      if (Math.hypot(e.clientX - p.x, e.clientY - p.y) > TAP_DRAG_THRESHOLD_PX) {
        clearRepeatTimers();
      }
    },
    onPointerUp: () => {
      clearRepeatTimers();
      onRestoreFocus();
    },
    onPointerCancel: clearRepeatTimers,
    onPointerLeave: clearRepeatTimers,
  });

  const openPasteInput = useCallback(() => {
    setDrawer("paste");
    requestAnimationFrame(() => {
      pasteInputRef.current?.focus();
    });
  }, []);

  const handlePasteClick = useCallback(async () => {
    if (drawer === "paste") {
      setDrawer("none");
      onRestoreFocus();
      return;
    }
    if (
      typeof navigator !== "undefined" &&
      navigator.clipboard &&
      typeof navigator.clipboard.readText === "function"
    ) {
      try {
        const text = await navigator.clipboard.readText();
        if (text.length > 0) {
          onSendData(text);
          onRestoreFocus();
          return;
        }
      } catch {
        // Clipboard API denied or unavailable (e.g., non-HTTPS); fall back to paste input.
      }
    }
    openPasteInput();
  }, [drawer, onSendData, onRestoreFocus, openPasteInput]);

  const submitPasteText = useCallback(() => {
    if (pasteText.length > 0) {
      onSendData(pasteText);
    }
    setPasteText("");
    setDrawer("none");
    onRestoreFocus();
  }, [pasteText, onSendData, onRestoreFocus]);

  const closePasteDrawer = useCallback(() => {
    setPasteText("");
    setDrawer("none");
    onRestoreFocus();
  }, [onRestoreFocus]);

  const baseKeyClass =
    "mono inline-flex h-9 min-w-[36px] shrink-0 items-center justify-center rounded-md border px-2.5 text-xs font-medium select-none touch-manipulation transition-transform duration-75";

  const keyStyle = (id: string, active = false): React.CSSProperties => {
    const pressed = pressedKey === id;
    if (pressed) {
      return {
        background: "var(--accent-soft)",
        borderColor: "var(--accent)",
        color: "var(--accent)",
        transform: "scale(0.95)",
      };
    }
    if (active) {
      return {
        background: "var(--accent-soft)",
        borderColor: "var(--accent-border)",
        color: "var(--accent)",
      };
    }
    return {
      background: "var(--bg-elevated)",
      borderColor: "var(--border-subtle)",
      color: "var(--text-primary)",
    };
  };

  return (
    <div
      role="toolbar"
      aria-label="终端快捷键栏"
      className="shrink-0 border-t select-none"
      style={{
        background: "var(--bg-surface)",
        borderColor: "var(--border-subtle)",
      }}
    >
      {/* Symbol & Navigation Extension Row */}
      {drawer === "symbols" && (
        <div
          className="flex items-center gap-1.5 overflow-x-auto border-b px-2 py-1.5 [&::-webkit-scrollbar]:hidden"
          style={{
            borderColor: "var(--border-subtle)",
            background: "var(--bg-code)",
            scrollbarWidth: "none",
          }}
        >
          {SYMBOL_KEYS.map((sym) => {
            const id = `sym-${sym}`;
            return (
              <button
                key={id}
                type="button"
                tabIndex={-1}
                aria-label={`输入符号 ${sym}`}
                className={baseKeyClass}
                style={keyStyle(id)}
                {...makeTapHandlers(id, () => sendWithModifiers(sym, true))}
              >
                {sym}
              </button>
            );
          })}
          <span
            className="mx-0.5 h-5 w-px shrink-0"
            style={{ background: "var(--border-default)" }}
          />
          {NAV_KEYS.map((k) => (
            <button
              key={k.id}
              type="button"
              tabIndex={-1}
              title={k.title}
              aria-label={k.label}
              className={baseKeyClass}
              style={keyStyle(k.id)}
              {...makeTapHandlers(k.id, () => sendWithModifiers(k.seq, false))}
            >
              {k.label}
            </button>
          ))}
        </div>
      )}

      {/* Fn & Line-Editing Extension Row */}
      {drawer === "fn" && (
        <div
          className="flex items-center gap-1.5 overflow-x-auto border-b px-2 py-1.5 [&::-webkit-scrollbar]:hidden"
          style={{
            borderColor: "var(--border-subtle)",
            background: "var(--bg-code)",
            scrollbarWidth: "none",
          }}
        >
          {FN_KEYS.map((k) => (
            <button
              key={k.id}
              type="button"
              tabIndex={-1}
              aria-label={k.label}
              className={baseKeyClass}
              style={keyStyle(k.id)}
              {...makeTapHandlers(k.id, () => sendWithModifiers(k.seq, false))}
            >
              {k.label}
            </button>
          ))}
          <span
            className="mx-0.5 h-5 w-px shrink-0"
            style={{ background: "var(--border-default)" }}
          />
          {LINE_EDIT_KEYS.map((k) => (
            <button
              key={k.id}
              type="button"
              tabIndex={-1}
              title={k.title}
              aria-label={k.title ?? k.label}
              className={baseKeyClass}
              style={keyStyle(k.id)}
              {...makeTapHandlers(k.id, () => sendCombo(k.seq))}
            >
              {k.label}
            </button>
          ))}
        </div>
      )}

      {/* Compact Fallback Paste Input */}
      {drawer === "paste" && (
        <div
          className="flex items-center gap-1.5 border-b px-2 py-1.5"
          style={{
            borderColor: "var(--border-subtle)",
            background: "var(--bg-code)",
          }}
        >
          <textarea
            ref={pasteInputRef}
            rows={1}
            value={pasteText}
            onChange={(e) => setPasteText(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                submitPasteText();
              } else if (e.key === "Escape") {
                e.preventDefault();
                closePasteDrawer();
              }
            }}
            placeholder="长按此处系统粘贴，再点发送..."
            aria-label="终端粘贴输入框"
            className="mono h-9 min-w-0 flex-1 resize-none rounded-md border px-2.5 py-2 text-xs leading-tight outline-none"
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-default)",
              color: "var(--text-primary)",
            }}
          />
          <button
            type="button"
            disabled={pasteText.length === 0}
            onPointerDown={(e) => e.preventDefault()}
            onClick={submitPasteText}
            className="inline-flex h-9 shrink-0 items-center gap-1 rounded-md border px-3 text-xs font-medium select-none touch-manipulation disabled:opacity-40"
            style={{
              background: "var(--accent-soft)",
              borderColor: "var(--accent-border)",
              color: "var(--accent)",
            }}
          >
            <CornerDownLeft size={13} />
            <span>发送</span>
          </button>
          <button
            type="button"
            aria-label="关闭粘贴栏"
            onPointerDown={(e) => e.preventDefault()}
            onClick={closePasteDrawer}
            className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-md border select-none touch-manipulation"
            style={{
              background: "var(--bg-elevated)",
              borderColor: "var(--border-subtle)",
              color: "var(--text-secondary)",
            }}
          >
            <X size={14} />
          </button>
        </div>
      )}

      {/* Main High-Frequency Row */}
      <div
        className="flex items-center gap-1.5 overflow-x-auto px-2 py-1.5 [&::-webkit-scrollbar]:hidden"
        style={{ scrollbarWidth: "none" }}
      >
        <button
          type="button"
          tabIndex={-1}
          aria-label="Escape"
          className={baseKeyClass}
          style={keyStyle("esc")}
          {...makeTapHandlers("esc", () => sendWithModifiers("\x1b", false))}
        >
          Esc
        </button>

        <button
          type="button"
          tabIndex={-1}
          aria-label="Tab"
          className={baseKeyClass}
          style={keyStyle("tab")}
          {...makeTapHandlers("tab", () => sendWithModifiers("\t", true))}
        >
          Tab
        </button>

        <button
          type="button"
          tabIndex={-1}
          aria-pressed={ctrlState !== "off"}
          aria-label={
            ctrlState === "locked"
              ? "Ctrl 已锁定"
              : ctrlState === "armed"
                ? "Ctrl 已激活"
                : "Ctrl 修饰键"
          }
          title="单击粘滞一次，再次点击锁定连续输入"
          className={`${baseKeyClass} gap-1.5`}
          style={keyStyle("mod-ctrl", ctrlState !== "off")}
          {...makeTapHandlers("mod-ctrl", () =>
            onCtrlStateChange(nextModifierState(ctrlState)),
          )}
        >
          <span>Ctrl</span>
          {ctrlState === "locked" && (
            <span
              className="h-1.5 w-1.5 rounded-full"
              style={{ background: "var(--signal)" }}
            />
          )}
        </button>

        <button
          type="button"
          tabIndex={-1}
          aria-pressed={altState !== "off"}
          aria-label={
            altState === "locked"
              ? "Alt 已锁定"
              : altState === "armed"
                ? "Alt 已激活"
                : "Alt 修饰键"
          }
          title="单击粘滞一次，再次点击锁定连续输入"
          className={`${baseKeyClass} gap-1.5`}
          style={keyStyle("mod-alt", altState !== "off")}
          {...makeTapHandlers("mod-alt", () =>
            onAltStateChange(nextModifierState(altState)),
          )}
        >
          <span>Alt</span>
          {altState === "locked" && (
            <span
              className="h-1.5 w-1.5 rounded-full"
              style={{ background: "var(--signal)" }}
            />
          )}
        </button>

        {ARROW_KEYS.map(({ id, label, seq, Icon }) => (
          <button
            key={id}
            type="button"
            tabIndex={-1}
            aria-label={label}
            className={`${baseKeyClass} px-2`}
            style={keyStyle(id)}
            {...makeArrowHandlers(id, seq)}
          >
            <Icon size={14} />
          </button>
        ))}

        {SHELL_COMBO_KEYS.map((k) => (
          <button
            key={k.id}
            type="button"
            tabIndex={-1}
            title={k.title}
            aria-label={k.title ?? k.label}
            className={baseKeyClass}
            style={keyStyle(k.id)}
            {...makeTapHandlers(k.id, () => sendCombo(k.seq))}
          >
            {k.label}
          </button>
        ))}

        <button
          type="button"
          tabIndex={-1}
          aria-expanded={drawer === "symbols"}
          className={baseKeyClass}
          style={keyStyle("mode-symbols", drawer === "symbols")}
          {...makeTapHandlers("mode-symbols", () =>
            setDrawer((cur) => (cur === "symbols" ? "none" : "symbols")),
          )}
        >
          符号
        </button>

        <button
          type="button"
          tabIndex={-1}
          aria-expanded={drawer === "fn"}
          className={baseKeyClass}
          style={keyStyle("mode-fn", drawer === "fn")}
          {...makeTapHandlers("mode-fn", () =>
            setDrawer((cur) => (cur === "fn" ? "none" : "fn")),
          )}
        >
          Fn
        </button>

        <button
          type="button"
          tabIndex={-1}
          aria-expanded={drawer === "paste"}
          aria-label="粘贴到终端"
          className={`${baseKeyClass} gap-1`}
          style={keyStyle("mode-paste", drawer === "paste")}
          onPointerDown={(e) => {
            e.preventDefault();
            setPressedKey("mode-paste");
          }}
          onPointerUp={() =>
            setPressedKey((cur) => (cur === "mode-paste" ? null : cur))
          }
          onPointerCancel={() =>
            setPressedKey((cur) => (cur === "mode-paste" ? null : cur))
          }
          onPointerLeave={() =>
            setPressedKey((cur) => (cur === "mode-paste" ? null : cur))
          }
          onClick={() => void handlePasteClick()}
        >
          <ClipboardPaste size={13} />
          <span>粘贴</span>
        </button>
      </div>
    </div>
  );
};

export default TerminalKeybar;
