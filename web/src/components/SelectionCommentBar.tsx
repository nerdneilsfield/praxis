import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { MessageSquarePlus, Quote, Send, X } from "lucide-react";

export interface DraftComment {
  id: string;
  messageSeq?: number;
  context?: string;
  quote: string;
  comment: string;
  createdAt: number;
}

export function formatDraftComments(comments: DraftComment[]): string {
  if (!comments.length) return "";
  const lines: string[] = ["[针对回复片段的评论]"];
  comments.forEach((item, index) => {
    const cleanQuote = item.quote.trim().replace(/\s*\n+\s*/g, " ");
    const cleanComment = item.comment.trim();
    const prefixParts: string[] = [];
    if (item.messageSeq !== undefined) prefixParts.push(`#${item.messageSeq}`);
    if (item.context) prefixParts.push(item.context);
    const prefix = prefixParts.length > 0 ? `[${prefixParts.join(" · ")}] ` : "";
    lines.push(`${index + 1}. ${prefix}> "${cleanQuote}"`);
    lines.push(`   评论：${cleanComment}`);
  });
  return lines.join("\n");
}

export interface SelectionCommentBarProps {
  containerRef: React.RefObject<HTMLElement | null>;
  resetKey?: string;
  onQuote: (quote: string) => void;
  onAddComment: (quote: string, comment: string, messageSeq?: number, context?: string) => void;
}

interface CapturedSelection {
  quote: string;
  messageSeq?: number;
  context?: string;
  anchorRect: {
    top: number;
    left: number;
    right: number;
    bottom: number;
    width: number;
  };
}

function extractMessageSeq(el: Element | null): number | undefined {
  if (!el) return undefined;
  const raw =
    el.getAttribute("data-message-seq") ??
    el.getAttribute("data-seq") ??
    el.getAttribute("data-commentable-message");
  if (!raw) return undefined;
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return undefined;
  const n = Number(trimmed);
  return Number.isFinite(n) ? n : undefined;
}

function extractCommentContext(el: Element | null): string | undefined {
  if (!el) return undefined;
  const raw = el.getAttribute("data-comment-context");
  const trimmed = raw?.trim();
  return trimmed ? trimmed : undefined;
}

function isEditableElement(node: Node | null): boolean {
  if (!node) return false;
  const el = node.nodeType === Node.ELEMENT_NODE ? (node as Element) : node.parentElement;
  if (!el) return false;
  return Boolean(el.closest("input, textarea, select, [contenteditable='true'], .monaco-editor"));
}

export const SelectionCommentBar: React.FC<SelectionCommentBarProps> = ({
  containerRef,
  resetKey,
  onQuote,
  onAddComment,
}) => {
  const [selection, setSelection] = useState<CapturedSelection | null>(null);
  const [commentOpen, setCommentOpen] = useState(false);
  const [commentText, setCommentText] = useState("");
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);

  const popoverRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const commentOpenRef = useRef(false);
  commentOpenRef.current = commentOpen;
  const isPointerDownRef = useRef(false);
  const popoverInteractingRef = useRef(false);
  const quoteHandledRef = useRef(false);
  quoteHandledRef.current = false;

  const clearAndDismiss = useCallback((clearNativeSelection = false) => {
    commentOpenRef.current = false;
    popoverInteractingRef.current = false;
    setSelection(null);
    setCommentOpen(false);
    setCommentText("");
    setPos(null);
    if (clearNativeSelection && typeof window !== "undefined") {
      try {
        window.getSelection()?.removeAllRanges();
      } catch {
        // ignore
      }
    }
  }, []);

  useEffect(() => {
    clearAndDismiss(false);
  }, [resetKey, clearAndDismiss]);

  const readCurrentSelection = useCallback(() => {
    if (commentOpenRef.current) return;
    const container = containerRef.current;
    if (!container || typeof window === "undefined") {
      setSelection(null);
      return;
    }

    const sel = window.getSelection();
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) {
      setSelection(null);
      return;
    }

    const text = sel.toString().trim();
    if (!text) {
      setSelection(null);
      return;
    }

    const range = sel.getRangeAt(0);
    const startNode = range.startContainer;
    const endNode = range.endContainer;
    if (!container.contains(startNode) || !container.contains(endNode)) {
      setSelection(null);
      return;
    }
    if (isEditableElement(startNode) || isEditableElement(endNode)) {
      setSelection(null);
      return;
    }

    const startEl =
      startNode.nodeType === Node.ELEMENT_NODE
        ? (startNode as Element)
        : startNode.parentElement;
    const endEl =
      endNode.nodeType === Node.ELEMENT_NODE ? (endNode as Element) : endNode.parentElement;

    const startMsg = startEl?.closest("[data-commentable-message]") ?? null;
    const endMsg = endEl?.closest("[data-commentable-message]") ?? null;
    if (!startMsg || !endMsg) {
      setSelection(null);
      return;
    }

    const rect = range.getBoundingClientRect();
    const fallbackRect = rect.width === 0 && rect.height === 0 ? range.getClientRects()[0] : rect;
    if (!fallbackRect || (fallbackRect.width === 0 && fallbackRect.height === 0)) {
      setSelection(null);
      return;
    }

    const messageSeq =
      extractMessageSeq(startMsg) ?? extractMessageSeq(endMsg);
    const context =
      extractCommentContext(startEl?.closest("[data-comment-context]") ?? startMsg) ??
      extractCommentContext(endEl?.closest("[data-comment-context]") ?? endMsg);

    setSelection({
      quote: text,
      messageSeq,
      context,
      anchorRect: {
        top: fallbackRect.top,
        left: fallbackRect.left,
        right: fallbackRect.right,
        bottom: fallbackRect.bottom,
        width: fallbackRect.width,
      },
    });
  }, [containerRef]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    let timer: ReturnType<typeof setTimeout> | null = null;
    const scheduleRead = (delay = 16) => {
      if (commentOpenRef.current) return;
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        readCurrentSelection();
      }, delay);
    };

    const onPointerDownDoc = (e: Event) => {
      const target = e.target as Node | null;
      if (target && popoverRef.current?.contains(target)) return;
      isPointerDownRef.current = true;
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
    };
    const onPointerUpDoc = () => {
      if (popoverInteractingRef.current) {
        setTimeout(() => {
          popoverInteractingRef.current = false;
        }, 0);
      }
      if (!isPointerDownRef.current) return;
      isPointerDownRef.current = false;
      scheduleRead(10);
    };
    const onKeyUp = () => scheduleRead(20);
    const onSelectionChange = () => {
      if (commentOpenRef.current || isPointerDownRef.current || popoverInteractingRef.current) {
        return;
      }
      const sel = window.getSelection();
      if (!sel || sel.isCollapsed || !sel.toString().trim()) {
        setSelection(null);
        return;
      }
      scheduleRead(60);
    };

    document.addEventListener("pointerdown", onPointerDownDoc, true);
    document.addEventListener("mousedown", onPointerDownDoc, true);
    document.addEventListener("pointerup", onPointerUpDoc, true);
    document.addEventListener("mouseup", onPointerUpDoc, true);
    document.addEventListener("pointercancel", onPointerUpDoc, true);
    container.addEventListener("keyup", onKeyUp);
    document.addEventListener("selectionchange", onSelectionChange);

    return () => {
      if (timer) clearTimeout(timer);
      document.removeEventListener("pointerdown", onPointerDownDoc, true);
      document.removeEventListener("mousedown", onPointerDownDoc, true);
      document.removeEventListener("pointerup", onPointerUpDoc, true);
      document.removeEventListener("mouseup", onPointerUpDoc, true);
      document.removeEventListener("pointercancel", onPointerUpDoc, true);
      container.removeEventListener("keyup", onKeyUp);
      document.removeEventListener("selectionchange", onSelectionChange);
    };
  }, [containerRef, readCurrentSelection]);

  useEffect(() => {
    if (!selection) return;
    let scrollRaf: number | null = null;

    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (target && popoverRef.current?.contains(target)) {
        return;
      }
      if (commentOpenRef.current) {
        clearAndDismiss(true);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        clearAndDismiss(commentOpenRef.current);
      }
    };
    const onScroll = (e: Event) => {
      if (commentOpenRef.current) return;
      const target = e.target as Node | null;
      if (target && popoverRef.current?.contains(target)) return;
      if (scrollRaf !== null) cancelAnimationFrame(scrollRaf);
      scrollRaf = requestAnimationFrame(() => {
        scrollRaf = null;
        if (commentOpenRef.current) return;
        const container = containerRef.current;
        const sel = typeof window !== "undefined" ? window.getSelection() : null;
        if (!container || !sel || sel.isCollapsed || sel.rangeCount === 0) {
          setSelection(null);
          return;
        }
        const range = sel.getRangeAt(0);
        if (!container.contains(range.startContainer) || !container.contains(range.endContainer)) {
          setSelection(null);
          return;
        }
        const rect = range.getBoundingClientRect();
        const fallbackRect = rect.width === 0 && rect.height === 0 ? range.getClientRects()[0] : rect;
        if (!fallbackRect || (fallbackRect.width === 0 && fallbackRect.height === 0)) {
          setSelection(null);
          return;
        }
        const cRect = container.getBoundingClientRect();
        if (
          fallbackRect.bottom < cRect.top ||
          fallbackRect.top > cRect.bottom ||
          fallbackRect.bottom < 0 ||
          fallbackRect.top > window.innerHeight
        ) {
          setSelection(null);
          return;
        }
        setSelection((prev) =>
          prev
            ? {
                ...prev,
                anchorRect: {
                  top: fallbackRect.top,
                  left: fallbackRect.left,
                  right: fallbackRect.right,
                  bottom: fallbackRect.bottom,
                  width: fallbackRect.width,
                },
              }
            : null,
        );
      });
    };

    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("scroll", onScroll, true);
    return () => {
      if (scrollRaf !== null) cancelAnimationFrame(scrollRaf);
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("scroll", onScroll, true);
    };
  }, [selection, containerRef, clearAndDismiss]);

  useLayoutEffect(() => {
    if (!selection || typeof window === "undefined") {
      setPos(null);
      return;
    }
    const updatePosition = () => {
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const boxWidth = popoverRef.current?.offsetWidth ?? (commentOpen ? 300 : 164);
      const boxHeight = popoverRef.current?.offsetHeight ?? (commentOpen ? 156 : 36);
      const centerX = selection.anchorRect.left + selection.anchorRect.width / 2;
      const left = Math.max(10, Math.min(centerX - boxWidth / 2, vw - boxWidth - 10));
      let top = selection.anchorRect.top - boxHeight - 10;
      if (top < 10) {
        top = Math.min(vh - boxHeight - 10, selection.anchorRect.bottom + 10);
      }
      setPos({ top: Math.max(10, top), left });
    };
    updatePosition();
    window.addEventListener("resize", updatePosition);
    return () => window.removeEventListener("resize", updatePosition);
  }, [selection, commentOpen]);

  useEffect(() => {
    if (commentOpen) {
      requestAnimationFrame(() => {
        textareaRef.current?.focus();
      });
    }
  }, [commentOpen]);

  if (!selection || typeof document === "undefined") {
    return null;
  }

  const submitComment = () => {
    const trimmed = commentText.trim();
    if (!trimmed) return;
    onAddComment(selection.quote, trimmed, selection.messageSeq, selection.context);
    clearAndDismiss(true);
  };

  const handleQuote = () => {
    if (quoteHandledRef.current) return;
    quoteHandledRef.current = true;
    onQuote(selection.quote);
    clearAndDismiss(true);
  };

  const previewQuote =
    selection.quote.length > 88 ? `${selection.quote.slice(0, 88)}…` : selection.quote;

  return createPortal(
    <div
      ref={popoverRef}
      role="dialog"
      aria-label="划词引用或评论"
      className="praxis-animate-in fixed z-[110] rounded-xl border shadow-2xl"
      style={{
        top: pos ? `${pos.top}px` : `${Math.max(10, selection.anchorRect.top - 46)}px`,
        left: pos ? `${pos.left}px` : `${Math.max(10, selection.anchorRect.left)}px`,
        background: "var(--bg-surface)",
        borderColor: "var(--border-strong)",
        boxShadow: "var(--shadow-popover, 0 14px 36px rgba(0,0,0,0.38))",
      }}
      onMouseDown={(e) => {
        if (!commentOpen) {
          // Keep native text selection alive when clicking toolbar buttons
          e.preventDefault();
        }
      }}
      onPointerDown={(e) => {
        if (!commentOpen) {
          popoverInteractingRef.current = true;
          e.preventDefault();
        }
      }}
    >
      {!commentOpen ? (
        <div className="flex items-center gap-0.5 p-1 text-xs">
          <button
            type="button"
            onPointerDown={(e) => {
              e.preventDefault();
              commentOpenRef.current = true;
              popoverInteractingRef.current = true;
              if (e.pointerType !== "mouse") {
                setCommentOpen(true);
              }
            }}
            onTouchStart={(e) => {
              e.preventDefault();
              commentOpenRef.current = true;
              popoverInteractingRef.current = true;
              setCommentOpen(true);
            }}
            onClick={() => {
              commentOpenRef.current = true;
              setCommentOpen(true);
            }}
            className="inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 font-medium hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-primary)" }}
          >
            <MessageSquarePlus size={13} style={{ color: "var(--accent)" }} />
            <span>评论</span>
          </button>
          <div className="h-4 w-px" style={{ background: "var(--border-subtle)" }} />
          <button
            type="button"
            onPointerDown={(e) => {
              e.preventDefault();
              popoverInteractingRef.current = true;
            }}
            onTouchStart={(e) => {
              e.preventDefault();
              popoverInteractingRef.current = true;
              handleQuote();
            }}
            onClick={handleQuote}
            className="inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 font-medium hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-primary)" }}
          >
            <Quote size={13} style={{ color: "var(--signal)" }} />
            <span>引用</span>
          </button>
        </div>
      ) : (
        <div className="w-[min(320px,calc(100vw-20px))] p-2.5 text-xs">
          <div className="mb-1.5 flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-1.5">
              <span className="shrink-0 font-semibold" style={{ color: "var(--text-primary)" }}>
                针对片段添加评论
              </span>
              {(selection.messageSeq !== undefined || selection.context) && (
                <span
                  className="mono truncate rounded px-1.5 py-0.5 text-[10px]"
                  style={{ background: "var(--bg-elevated)", color: "var(--accent)" }}
                  title={selection.context ?? `#${selection.messageSeq}`}
                >
                  {selection.messageSeq !== undefined
                    ? `#${selection.messageSeq}${selection.context ? ` · ${selection.context}` : ""}`
                    : selection.context}
                </span>
              )}
            </div>
            <button
              type="button"
              onClick={() => clearAndDismiss(true)}
              className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-muted)" }}
              title="关闭 (Esc)"
              aria-label="关闭评论框"
            >
              <X size={13} />
            </button>
          </div>
          <div
            className="mb-2 line-clamp-2 rounded border-l-2 px-2 py-1 text-[11px]"
            style={{
              borderColor: "var(--accent)",
              background: "var(--bg-elevated)",
              color: "var(--text-secondary)",
            }}
          >
            “{previewQuote}”
          </div>
          <textarea
            ref={textareaRef}
            value={commentText}
            onChange={(e) => setCommentText(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                submitComment();
              } else if (e.key === "Escape") {
                e.preventDefault();
                e.stopPropagation();
                e.nativeEvent.stopImmediatePropagation?.();
                clearAndDismiss(true);
              }
            }}
            rows={3}
            placeholder="输入修改建议或追问… (Enter 提交，Shift+Enter 换行)"
            className="w-full resize-none rounded-md border px-2 py-1.5 text-xs focus:outline-none"
            style={{
              borderColor: "var(--border-default)",
              background: "var(--bg-input)",
              color: "var(--text-primary)",
            }}
          />
          <div className="mt-2 flex items-center justify-between gap-2">
            <button
              type="button"
              onClick={handleQuote}
              className="inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-secondary)" }}
            >
              <Quote size={11} />
              <span>改为引用</span>
            </button>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => clearAndDismiss(true)}
                className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
              >
                取消
              </button>
              <button
                type="button"
                disabled={!commentText.trim()}
                onClick={submitComment}
                className="inline-flex items-center gap-1 rounded px-2.5 py-1 text-[11px] font-medium disabled:opacity-40"
                style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
              >
                <Send size={11} />
                <span>添加评论</span>
              </button>
            </div>
          </div>
        </div>
      )}
    </div>,
    document.body,
  );
};
