import React, { useEffect, useRef, useState } from "react";
import { Columns2, FileCode2, Globe, MessageSquare, Terminal as TerminalIcon, X } from "lucide-react";

export interface SplitPaneWorkspaceProps {
  enabled: boolean;
  secondaryKind: "session" | "terminal" | "port" | "files";
  primary: React.ReactNode;
  secondary: React.ReactNode;
  secondaryHeader?: React.ReactNode;
  onCloseSecondary: () => void;
}

const STORAGE_KEY = "praxis-split-ratio";
const DEFAULT_RATIO = 0.52;
const MIN_RATIO = 0.3;
const MAX_RATIO = 0.7;

function clampRatio(val: number): number {
  if (!Number.isFinite(val)) return DEFAULT_RATIO;
  return Math.max(MIN_RATIO, Math.min(MAX_RATIO, val));
}

function loadSplitRatio(): number {
  if (typeof window === "undefined") return DEFAULT_RATIO;
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return DEFAULT_RATIO;
    return clampRatio(Number(raw));
  } catch {
    return DEFAULT_RATIO;
  }
}

function saveSplitRatio(ratio: number): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(STORAGE_KEY, String(clampRatio(ratio)));
  } catch {
    // ignore storage errors
  }
}

function secondaryKindMeta(kind: SplitPaneWorkspaceProps["secondaryKind"]): {
  label: string;
  icon: React.ReactNode;
} {
  switch (kind) {
    case "session":
      return { label: "分屏会话", icon: <MessageSquare size={12} /> };
    case "terminal":
      return { label: "分屏终端", icon: <TerminalIcon size={12} /> };
    case "port":
      return { label: "分屏预览", icon: <Globe size={12} /> };
    case "files":
      return { label: "分屏文件", icon: <FileCode2 size={12} /> };
  }
}

export const SplitPaneWorkspace: React.FC<SplitPaneWorkspaceProps> = ({
  enabled,
  secondaryKind,
  primary,
  secondary,
  secondaryHeader,
  onCloseSecondary,
}) => {
  const [ratio, setRatio] = useState<number>(() => loadSplitRatio());
  const containerRef = useRef<HTMLDivElement | null>(null);
  const draggingRef = useRef(false);
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
    };
  }, []);

  if (!enabled) {
    return <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">{primary}</div>;
  }

  const updateRatio = (next: number) => {
    const clamped = Math.round(clampRatio(next) * 1000) / 1000;
    setRatio(clamped);
    saveSplitRatio(clamped);
  };

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    cleanupRef.current?.();
    const container = containerRef.current;
    if (!container) return;

    draggingRef.current = true;
    const target = e.currentTarget;
    const pointerId = e.pointerId;
    try {
      target.setPointerCapture(pointerId);
    } catch {
      // ignore
    }

    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";

    const onMove = (ev: PointerEvent) => {
      if (!draggingRef.current) return;
      const rect = container.getBoundingClientRect();
      if (rect.width <= 0) return;
      const next = (ev.clientX - rect.left) / rect.width;
      updateRatio(next);
    };

    const cleanup = () => {
      draggingRef.current = false;
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      try {
        if (target.hasPointerCapture(pointerId)) {
          target.releasePointerCapture(pointerId);
        }
      } catch {
        // ignore
      }
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", cleanup);
      window.removeEventListener("pointercancel", cleanup);
      if (cleanupRef.current === cleanup) {
        cleanupRef.current = null;
      }
    };

    cleanupRef.current = cleanup;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", cleanup);
    window.addEventListener("pointercancel", cleanup);
  };

  const meta = secondaryKindMeta(secondaryKind);
  const primaryPct = `${(ratio * 100).toFixed(2)}%`;

  return (
    <div
      ref={containerRef}
      className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden md:flex-row"
    >
      {/* Primary Pane */}
      <div
        className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden md:flex-none md:basis-[var(--split-primary)]"
        style={{ "--split-primary": primaryPct } as React.CSSProperties}
      >
        {primary}
      </div>

      {/* Resizable Divider (Desktop >= 768px) */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="调整分屏比例"
        aria-valuenow={Math.round(ratio * 100)}
        aria-valuemin={Math.round(MIN_RATIO * 100)}
        aria-valuemax={Math.round(MAX_RATIO * 100)}
        tabIndex={0}
        title="拖拽调整分屏比例，双击恢复默认"
        onPointerDown={onPointerDown}
        onDoubleClick={() => updateRatio(DEFAULT_RATIO)}
        onKeyDown={(e) => {
          if (e.key === "ArrowLeft") {
            e.preventDefault();
            updateRatio(ratio - 0.03);
          } else if (e.key === "ArrowRight") {
            e.preventDefault();
            updateRatio(ratio + 0.03);
          }
        }}
        className="group relative z-10 hidden w-1.5 shrink-0 cursor-col-resize select-none touch-none md:block"
        style={{ background: "transparent" }}
      >
        <div className="absolute inset-y-0 -inset-x-1.5" aria-hidden="true" />
        <div
          className="absolute inset-y-0 left-0 w-px transition-colors group-hover:w-[2px] group-hover:bg-[var(--accent)]"
          style={{ background: "var(--border-subtle)" }}
        />
      </div>

      {/* Secondary Pane */}
      <div
        className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden border-t md:border-t-0 md:border-l"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
      >
        {/* Top Secondary Mini-Header */}
        <div
          className="flex shrink-0 items-center justify-between gap-2 border-b px-3 py-1.5 text-xs"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
        >
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1">
            <span
              className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium"
              style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
            >
              <Columns2 size={10} />
              {meta.icon}
              <span>{meta.label}</span>
            </span>
            {secondaryHeader && (
              <div className="min-w-0 flex-1">{secondaryHeader}</div>
            )}
          </div>
          <button
            type="button"
            onClick={onCloseSecondary}
            className="shrink-0 rounded p-1 hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-secondary)" }}
            title="关闭分屏"
            aria-label="关闭分屏"
          >
            <X size={13} />
          </button>
        </div>

        {/* Secondary Body */}
        <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          {secondary}
        </div>
      </div>
    </div>
  );
};

export default SplitPaneWorkspace;
