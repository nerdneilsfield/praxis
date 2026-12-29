import { downloadDragProps } from "../utils/fileDrag";
import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Download, RotateCcw, X, ZoomIn, ZoomOut } from "lucide-react";

const MIN_ZOOM = 0.25;
const MIN_FIT_ZOOM = 0.05;
const MAX_ZOOM = 5.0;

function isCrossOriginUrl(url: string): boolean {
  if (!/^https?:/i.test(url) || typeof window === "undefined") return false;
  try {
    return new URL(url, window.location.href).origin !== window.location.origin;
  } catch {
    return false;
  }
}

export interface UseZoomPanOptions {
  active?: boolean;
  resetKey?: string | number;
  padding?: number;
}

export function useZoomPan({ active = true, resetKey, padding = 48 }: UseZoomPanOptions = {}) {
  const canvasRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const [isFit, setIsFit] = useState(true);
  const [zoom, setZoom] = useState(1);
  const [fitScale, setFitScale] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [dragging, setDragging] = useState(false);

  const effectiveScale = isFit ? fitScale : zoom;
  const effectiveScaleRef = useRef(effectiveScale);
  effectiveScaleRef.current = effectiveScale;
  const fitScaleRef = useRef(fitScale);
  fitScaleRef.current = fitScale;
  const isFitRef = useRef(isFit);
  isFitRef.current = isFit;
  const panRef = useRef(pan);
  panRef.current = pan;

  const dragRef = useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    startPanX: number;
    startPanY: number;
  } | null>(null);
  const didDragRef = useRef(false);

  const resetToFit = useCallback(() => {
    const nextPan = { x: 0, y: 0 };
    effectiveScaleRef.current = fitScaleRef.current;
    panRef.current = nextPan;
    isFitRef.current = true;
    setIsFit(true);
    setPan(nextPan);
  }, []);

  const setActualSize = useCallback(() => {
    const nextPan = { x: 0, y: 0 };
    effectiveScaleRef.current = 1;
    panRef.current = nextPan;
    isFitRef.current = false;
    setIsFit(false);
    setZoom(1);
    setPan(nextPan);
  }, []);

  const stepZoom = useCallback((delta: number) => {
    const cur = effectiveScaleRef.current;
    const minZoom = Math.min(MIN_ZOOM, fitScaleRef.current);
    const next = Math.min(MAX_ZOOM, Math.max(minZoom, Math.round((cur + delta) * 4) / 4));
    effectiveScaleRef.current = next;
    isFitRef.current = false;
    setZoom(next);
    setIsFit(false);
  }, []);

  const toggleFitOr150 = useCallback(() => {
    const nextPan = { x: 0, y: 0 };
    panRef.current = nextPan;
    if (isFitRef.current) {
      effectiveScaleRef.current = 1.5;
      isFitRef.current = false;
      setIsFit(false);
      setZoom(1.5);
      setPan(nextPan);
    } else {
      effectiveScaleRef.current = fitScaleRef.current;
      isFitRef.current = true;
      setIsFit(true);
      setPan(nextPan);
    }
  }, []);

  useEffect(() => {
    if (!active) return;
    const nextPan = { x: 0, y: 0 };
    effectiveScaleRef.current = fitScaleRef.current;
    panRef.current = nextPan;
    isFitRef.current = true;
    setIsFit(true);
    setZoom(1);
    setPan(nextPan);
  }, [active, resetKey]);

  useLayoutEffect(() => {
    if (!active) return;
    const canvas = canvasRef.current;
    const content = contentRef.current;
    if (!canvas || !content) return;

    const measure = () => {
      const cw = content.offsetWidth;
      const ch = content.offsetHeight;
      const aw = Math.max(64, canvas.clientWidth - padding);
      const ah = Math.max(64, canvas.clientHeight - padding);
      if (cw > 0 && ch > 0) {
        const nextFit = Math.min(MAX_ZOOM, Math.max(MIN_FIT_ZOOM, Math.min(aw / cw, ah / ch)));
        if (isFitRef.current) {
          effectiveScaleRef.current = nextFit;
        }
        fitScaleRef.current = nextFit;
        setFitScale((prev) => (Math.abs(prev - nextFit) > 0.005 ? nextFit : prev));
      }
    };

    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(canvas);
    ro.observe(content);
    return () => ro.disconnect();
  }, [active, padding, resetKey]);

  useEffect(() => {
    if (!active) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      e.stopPropagation();
      const s = effectiveScaleRef.current;
      const factor = e.deltaY < 0 ? 1.12 : 1 / 1.12;
      const minZoom = Math.min(MIN_ZOOM, fitScaleRef.current);
      const next = Math.min(MAX_ZOOM, Math.max(minZoom, s * factor));
      if (Math.abs(next - s) < 1e-4) return;
      const rect = canvas.getBoundingClientRect();
      const dx = e.clientX - (rect.left + rect.width / 2);
      const dy = e.clientY - (rect.top + rect.height / 2);
      const curPan = panRef.current;
      const ratio = next / s;
      const nextPan = {
        x: dx - (dx - curPan.x) * ratio,
        y: dy - (dy - curPan.y) * ratio,
      };
      effectiveScaleRef.current = next;
      panRef.current = nextPan;
      isFitRef.current = false;
      setPan(nextPan);
      setZoom(next);
      setIsFit(false);
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [active]);

  const onPointerDown = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const target = e.currentTarget;
    didDragRef.current = false;
    dragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      startPanX: panRef.current.x,
      startPanY: panRef.current.y,
    };
    setDragging(true);
    try {
      target.setPointerCapture(e.pointerId);
    } catch {
      // ignore
    }
  }, []);

  const onPointerMove = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    const dx = e.clientX - d.startX;
    const dy = e.clientY - d.startY;
    if (Math.hypot(dx, dy) > 4) {
      didDragRef.current = true;
    }
    const nextPan = { x: d.startPanX + dx, y: d.startPanY + dy };
    panRef.current = nextPan;
    setPan(nextPan);
  }, []);

  const endDrag = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    dragRef.current = null;
    setDragging(false);
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    } catch {
      // ignore
    }
  }, []);

  return {
    canvasRef,
    contentRef,
    isFit,
    fitScale,
    minZoom: Math.min(MIN_ZOOM, fitScale),
    effectiveScale,
    zoomPercent: Math.round(effectiveScale * 100),
    pan,
    dragging,
    didDragRef,
    resetToFit,
    setActualSize,
    stepZoom,
    toggleFitOr150,
    canvasHandlers: {
      onPointerDown,
      onPointerMove,
      onPointerUp: endDrag,
      onPointerCancel: endDrag,
      onDoubleClick: toggleFitOr150,
    },
  };
}

export interface ZoomLightboxProps {
  open: boolean;
  onClose: () => void;
  title?: string;
  downloadUrl?: string;
  downloadName?: string;
  onDownload?: () => void;
  extraActions?: React.ReactNode;
  children: React.ReactNode;
}

export const ZoomLightbox: React.FC<ZoomLightboxProps> = ({
  open,
  onClose,
  title,
  downloadUrl,
  downloadName,
  onDownload,
  extraActions,
  children,
}) => {
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const {
    canvasRef,
    contentRef,
    isFit,
    minZoom,
    effectiveScale,
    zoomPercent,
    pan,
    dragging,
    didDragRef,
    resetToFit,
    setActualSize,
    stepZoom,
    canvasHandlers,
  } = useZoomPan({ active: open, padding: 64 });

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open]);

  if (!open || typeof document === "undefined") return null;

  const handleDownloadClick = async (e: React.MouseEvent<HTMLAnchorElement>) => {
    if (!downloadUrl || !isCrossOriginUrl(downloadUrl)) return;
    e.preventDefault();
    try {
      const res = await fetch(downloadUrl);
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const blob = await res.blob();
      const blobUrl = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = blobUrl;
      a.download = downloadName || "download";
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(blobUrl), 1000);
    } catch {
      window.open(downloadUrl, "_blank", "noopener,noreferrer");
    }
  };

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label={title || "媒体放大预览"}
      className="fixed inset-0 z-[120] flex h-[100dvh] w-[100vw] select-none flex-col bg-black/82 backdrop-blur-xs"
    >
      {/* Top Floating Toolbar */}
      <div
        className="z-10 flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-white/10 bg-black/55 px-3 py-2 text-xs text-white/90 sm:px-4"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex min-w-0 items-center gap-2">
          {title && <span className="mono truncate font-medium text-white">{title}</span>}
        </div>

        <div className="flex flex-wrap items-center gap-1">
          <button
            type="button"
            onClick={() => stepZoom(-0.25)}
            disabled={effectiveScale <= minZoom + 0.001}
            className="inline-flex h-7 w-7 items-center justify-center rounded border border-white/15 bg-white/5 hover:bg-white/15 disabled:opacity-40"
            title="缩小 (-25%)"
            aria-label="缩小"
          >
            <ZoomOut size={14} />
          </button>
          <span
            className="mono tabular inline-flex h-7 min-w-[3.25rem] items-center justify-center rounded border border-white/10 bg-white/5 px-1.5 text-[11px]"
            title="当前缩放比例（滚轮缩放，双击切换适配/150%）"
          >
            {zoomPercent}%
          </span>
          <button
            type="button"
            onClick={() => stepZoom(0.25)}
            disabled={effectiveScale >= MAX_ZOOM - 0.001}
            className="inline-flex h-7 w-7 items-center justify-center rounded border border-white/15 bg-white/5 hover:bg-white/15 disabled:opacity-40"
            title="放大 (+25%)"
            aria-label="放大"
          >
            <ZoomIn size={14} />
          </button>
          <button
            type="button"
            onClick={setActualSize}
            className={`inline-flex h-7 items-center rounded border px-2 text-[11px] hover:bg-white/15 ${
              !isFit && Math.abs(effectiveScale - 1) < 0.01
                ? "border-white/40 bg-white/20 font-semibold"
                : "border-white/15 bg-white/5"
            }`}
            title="原始尺寸 (100%)"
          >
            100%
          </button>
          <button
            type="button"
            onClick={resetToFit}
            className={`inline-flex h-7 items-center gap-1 rounded border px-2 text-[11px] hover:bg-white/15 ${
              isFit ? "border-white/40 bg-white/20 font-semibold" : "border-white/15 bg-white/5"
            }`}
            title="适配窗口大小"
          >
            <RotateCcw size={12} />
            <span>适配</span>
          </button>

          {extraActions}

          {downloadUrl ? (
            <a
              href={downloadUrl}
              {...downloadDragProps(downloadUrl, downloadName || "image")}
              download={downloadUrl.startsWith("/api/files/raw?") ? undefined : downloadName || true}
              rel="noopener noreferrer"
              onClick={(e) => void handleDownloadClick(e)}
              className="inline-flex h-7 items-center gap-1 rounded border border-white/15 bg-white/5 px-2 text-[11px] text-white/90 hover:bg-white/15"
              title="下载"
            >
              <Download size={13} />
              <span className="hidden sm:inline">下载</span>
            </a>
          ) : onDownload ? (
            <button
              type="button"
              onClick={onDownload}
              className="inline-flex h-7 items-center gap-1 rounded border border-white/15 bg-white/5 px-2 text-[11px] hover:bg-white/15"
              title="下载"
            >
              <Download size={13} />
              <span className="hidden sm:inline">下载</span>
            </button>
          ) : null}

          <button
            type="button"
            onClick={onClose}
            className="ml-1 inline-flex h-7 w-7 items-center justify-center rounded border border-white/15 bg-white/5 text-white hover:bg-white/20"
            title="关闭 (Esc)"
            aria-label="关闭预览"
          >
            <X size={15} />
          </button>
        </div>
      </div>

      {/* Interactive Pan/Zoom Canvas */}
      <div
        ref={canvasRef}
        {...canvasHandlers}
        onClick={(e) => {
          if (e.target === canvasRef.current && !didDragRef.current) {
            onClose();
          }
        }}
        className={`relative flex min-h-0 flex-1 items-center justify-center overflow-hidden touch-none ${
          dragging ? "cursor-grabbing" : "cursor-grab"
        }`}
      >
        <div
          ref={contentRef}
          className="w-fit shrink-0 [&>img]:block [&>img]:max-w-none [&>img]:select-none"
          style={{
            transform: `translate(${pan.x}px, ${pan.y}px) scale(${effectiveScale})`,
            transformOrigin: "center center",
            willChange: "transform",
          }}
        >
          {children}
        </div>
      </div>
    </div>,
    document.body,
  );
};
