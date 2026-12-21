import React, { useEffect, useRef } from "react";

export const ResizeHandle: React.FC<{
  side: "left" | "right";
  width: number;
  min: number;
  max: number;
  defaultWidth: number;
  onResize: (nextWidth: number) => void;
  label: string;
}> = ({ side, width, min, max, defaultWidth, onResize, label }) => {
  const draggingRef = useRef(false);
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
    };
  }, []);

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    cleanupRef.current?.();
    draggingRef.current = true;
    const target = e.currentTarget;
    const pointerId = e.pointerId;
    try {
      target.setPointerCapture(pointerId);
    } catch {
      // ignore
    }
    const startX = e.clientX;
    const startWidth = width;
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";

    const onMove = (ev: PointerEvent) => {
      if (!draggingRef.current) return;
      const dx = ev.clientX - startX;
      const next = side === "left" ? startWidth + dx : startWidth - dx;
      onResize(Math.max(min, Math.min(max, Math.round(next))));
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

  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      aria-valuenow={width}
      aria-valuemin={min}
      aria-valuemax={max}
      tabIndex={0}
      title={`${label}（拖拽调整宽度，双击恢复默认）`}
      onPointerDown={onPointerDown}
      onDoubleClick={() => onResize(defaultWidth)}
      onKeyDown={(e) => {
        if (e.key === "ArrowLeft") {
          e.preventDefault();
          onResize(Math.max(min, Math.min(max, side === "left" ? width - 20 : width + 20)));
        } else if (e.key === "ArrowRight") {
          e.preventDefault();
          onResize(Math.max(min, Math.min(max, side === "left" ? width + 20 : width - 20)));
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
  );
};
