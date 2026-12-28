import {
  Bar,
  CartesianGrid,
  ComposedChart,
  Line,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import type { Row } from "./spec";

export default function Plot({
  mark,
  rows,
  series,
}: {
  mark: "bar" | "line";
  rows: Row[];
  series: { key: string; label: string; color: string }[];
}) {
  const data = rows.map((row) => Object.fromEntries(row.map((v, i) => [`v${i}`, v])));
  return (
    <div style={{ height: 228, minWidth: 0 }}>
      <ResponsiveContainer width="100%" height="100%">
        <ComposedChart data={data} margin={{ left: 0, right: 12, top: 12, bottom: 4 }}>
          <CartesianGrid vertical={false} stroke="var(--border-default)" />
          <XAxis
            dataKey="v0"
            fontSize={11}
            tickLine={false}
            minTickGap={10}
            stroke="var(--text-secondary)"
            tickFormatter={(s) => (String(s).length > 13 ? String(s).slice(0, 12) + "…" : String(s))}
          />
          <YAxis
            width={52}
            tickLine={false}
            axisLine={false}
            fontSize={11}
            stroke="var(--text-secondary)"
            tickFormatter={(n) => Intl.NumberFormat("zh-CN", { notation: "compact" }).format(n)}
          />
          <Tooltip
            contentStyle={{
              background: "var(--bg-surface)",
              border: "1px solid var(--border-default)",
              borderRadius: 8,
            }}
            cursor={{ fill: "var(--bg-hover)" }}
          />
          {series.map((s) =>
            mark === "bar" ? (
              <Bar
                key={s.key}
                dataKey={s.key}
                name={s.label}
                isAnimationActive={false}
                fill={s.color}
                maxBarSize={55}
                radius={[4, 4, 0, 0]}
              />
            ) : (
              <Line
                key={s.key}
                type="linear"
                strokeWidth={2}
                dataKey={s.key}
                name={s.label}
                stroke={s.color}
                dot={rows.length < 25}
                isAnimationActive={false}
              />
            ),
          )}
        </ComposedChart>
      </ResponsiveContainer>
    </div>
  );
}
