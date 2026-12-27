interface ContextStats {
  estimated_tokens?: number | null;
  measured_input_tokens?: number | null;
  context_window?: number | null;
  effective_context_window?: number | null;
  auto_compact_at?: number | null;
}

// The session snapshot and usage response carry the same context fields.
export function contextMeter(usage: unknown, snapshot: unknown, windowSize: unknown) {
  // An explicit null clears a previous measurement. Never mix two prompt snapshots.
  const hasStats = usage && typeof usage === "object" && Object.keys(usage).length > 0;
  const ctx = ((hasStats ? usage : snapshot) ?? {}) as ContextStats;
  const limit = Number(ctx.effective_context_window ?? ctx.context_window ?? windowSize ?? 0);
  const measured = ctx.measured_input_tokens;
  const used = ctx.estimated_tokens ?? measured;
  const ratio = used != null && limit > 0 ? used / limit : null;
  const pct = ratio == null ? null : Math.round(ratio * 100);
  const color = (pct ?? 0) >= 85 ? "var(--danger)" : (pct ?? 0) >= 70 ? "var(--warn)" : "var(--accent)";
  return {
    used, limit, measured, pct, color,
    fill: Math.min(1, ratio ?? 0),
    label: used == null ? "未报告" : used === measured ? "实测" : "估算",
    threshold: ctx.auto_compact_at,
  };
}
