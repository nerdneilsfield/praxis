import React, { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Eye } from "lucide-react";
import {
  DETAIL_PRESET_META,
  DETAIL_PRESET_ORDER,
  useAppStore,
} from "../stores/app";

export const DetailMenu: React.FC = () => {
  const detailConfig = useAppStore((s) => s.detailConfig);
  const setDetailPreset = useAppStore((s) => s.setDetailPreset);
  const patchDetailConfig = useAppStore((s) => s.patchDetailConfig);
  const [open, setOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const currentLabel =
    detailConfig.preset === "custom"
      ? "自定义"
      : DETAIL_PRESET_META[detailConfig.preset].label;

  return (
    <div ref={containerRef} className="relative">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="inline-flex h-9 min-w-9 items-center justify-center gap-1 rounded border px-2 text-xs hover:bg-[var(--bg-hover)] sm:h-7 sm:min-w-0"
        style={{
          borderColor: open ? "var(--accent)" : "var(--border-subtle)",
          color: "var(--text-secondary)",
        }}
        title="调整时间线详细层次（Ctrl+O 快速切换）"
        aria-label="显示详细层次"
        aria-expanded={open}
      >
        <Eye size={13} />
        <span className="hidden sm:inline">{currentLabel}</span>
        <ChevronDown size={11} className="hidden sm:inline" />
      </button>

      {open && (
        <div
          className="fixed inset-x-3 top-[calc(3rem+env(safe-area-inset-top))] z-40 mt-1.5 max-h-[calc(100dvh-64px-env(safe-area-inset-top))] w-auto overflow-y-auto overscroll-contain rounded-lg border p-2 text-xs sm:absolute sm:inset-x-auto sm:right-0 sm:top-full sm:max-h-[calc(100dvh-64px)] sm:w-72"
          style={{
            background: "var(--bg-surface)",
            borderColor: "var(--border-strong)",
            boxShadow: "var(--shadow-popover)",
          }}
        >
          <div className="mb-1.5 flex items-center justify-between px-1.5">
            <span className="font-semibold">显示详细层次</span>
            <span className="mono text-[10px]" style={{ color: "var(--text-muted)" }}>
              Ctrl+O 循环
            </span>
          </div>

          <div className="space-y-0.5">
            {DETAIL_PRESET_ORDER.map((id) => {
              const meta = DETAIL_PRESET_META[id];
              const active = detailConfig.preset === id;
              return (
                <button
                  key={id}
                  type="button"
                  onClick={() => {
                    setDetailPreset(id);
                    setOpen(false);
                  }}
                  className="flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                  style={{ background: active ? "var(--accent-soft)" : "transparent" }}
                >
                  <span className="mt-0.5 w-3.5 shrink-0" style={{ color: "var(--accent)" }}>
                    {active && <Check size={13} />}
                  </span>
                  <div className="min-w-0">
                    <div
                      className="font-medium"
                      style={{ color: active ? "var(--accent)" : "var(--text-primary)" }}
                    >
                      {meta.label}
                    </div>
                    <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {meta.desc}
                    </div>
                  </div>
                </button>
              );
            })}
          </div>

          <div
            className="mt-2 space-y-1 border-t pt-2"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <div className="px-1.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
              细粒度开关
            </div>
            {(
              [
                ["showThinking", "显示思考过程"],
                ["expandThinking", "默认展开思考"],
                ["showTools", "显示工具执行"],
                ["groupSuccessTools", "合并连续成功调用"],
                ["expandToolDetails", "默认展开执行详情"],
                ["showInlineDiff", "时间线内联 Diff"],
                ["showNotices", "显示系统通知与 Hook"],
              ] as const
            ).map(([key, label]) => (
              <label
                key={key}
                className="flex cursor-pointer items-center justify-between rounded px-2 py-1 hover:bg-[var(--bg-hover)]"
              >
                <span>{label}</span>
                <input
                  type="checkbox"
                  checked={detailConfig[key]}
                  onChange={(e) => patchDetailConfig({ [key]: e.target.checked })}
                />
              </label>
            ))}
          </div>
        </div>
      )}
    </div>
  );
};
