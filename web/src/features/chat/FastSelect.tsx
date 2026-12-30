export function FastSelect({ show, disabled, onChange }: {
  show?: Record<string, unknown> | null;
  disabled: boolean;
  onChange: (value: boolean | null) => void;
}) {
  const fast = show?.fast;
  const override = show?.fast_override;
  return (
    <select
      aria-label="Fast 请求档位"
      title="实际档位与费用由上游决定。切换模型后恢复默认。"
      disabled={disabled || typeof fast !== "boolean"}
      className="h-8 shrink-0 rounded-full border px-2 text-[13px] font-medium disabled:opacity-50 sm:h-7"
      style={{
        borderColor: fast ? "var(--accent-border)" : "var(--border-subtle)",
        background: fast ? "var(--accent-soft)" : "var(--bg-elevated)",
        color: fast ? "var(--accent)" : "var(--text-secondary)",
      }}
      value={override == null ? "default" : override ? "on" : "off"}
      onChange={({ target }) => onChange(target.value === "default" ? null : target.value === "on")}
    >
      <option value="default">Fast 默认{typeof fast === "boolean" && override == null ? (fast ? "开" : "关") : ""}</option>
      <option value="on">Fast 开</option>
      <option value="off">Fast 关</option>
    </select>
  );
}
