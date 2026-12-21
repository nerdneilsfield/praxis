import React, { useRef } from "react";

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

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    draggingRef.current = true;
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

    const onUp = () => {
      draggingRef.current = false;
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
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
      className="group relative hidden w-1 shrink-0 cursor-col-resize select-none md:block"
      style={{ background: "transparent" }}
    >
      <div
        className="absolute inset-y-0 left-0 w-px transition-colors group-hover:w-[2px] group-hover:bg-[var(--accent)]"
        style={{ background: "var(--border-subtle)" }}
      />
    </div>
  );
};
