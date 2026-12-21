import React, { useMemo, useRef, useState } from "react";
import Papa from "papaparse";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  Area,
  AreaChart,
  Bar,
  BarChart,
  CartesianGrid,
  Line,
  LineChart,
  ResponsiveContainer,
  Scatter,
  ScatterChart,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import {
  BarChart3,
  Download,
  Heading,
  Plus,
  Sigma,
  Table2,
  Trash2,
} from "lucide-react";

type ChartKind = "bar" | "line" | "area" | "scatter";

function compareCells(av: string, bv: string): number {
  const aTrim = av.trim();
  const bTrim = bv.trim();
  if (aTrim === "" && bTrim === "") return 0;
  if (aTrim === "") return 1;
  if (bTrim === "") return -1;
  const an = Number(aTrim);
  const bn = Number(bTrim);
  const aNum = !Number.isNaN(an);
  const bNum = !Number.isNaN(bn);
  if (aNum && bNum) return an - bn;
  if (aNum !== bNum) return aNum ? -1 : 1; // deterministic transitive ordering
  return aTrim.localeCompare(bTrim);
}

export const CsvTableWorkbench: React.FC<{
  content: string;
  isTsv: boolean;
  readOnly?: boolean;
  onChangeContent: (next: string) => void;
}> = ({ content, isTsv, readOnly, onChangeContent }) => {
  const delimiter = isTsv ? "\t" : ",";
  const [subView, setSubView] = useState<"table" | "chart" | "stats">("table");
  const [hasHeader, setHasHeader] = useState(true);
  const [filter, setFilter] = useState("");
  const [filterCol, setFilterCol] = useState<number | "all">("all");
  const [sortCol, setSortCol] = useState<number | null>(null);
  const [sortAsc, setSortAsc] = useState(true);
  const [editingCell, setEditingCell] = useState<{ rowIdx: number; colIdx: number; val: string } | null>(
    null,
  );

  // Chart config
  const [chartKind, setChartKind] = useState<ChartKind>("bar");
  const [xCol, setXCol] = useState(0);
  const [yCol, setYCol] = useState(1);

  const tableScrollRef = useRef<HTMLDivElement | null>(null);

  const parsed = useMemo(() => {
    const res = Papa.parse<string[]>(content, {
      delimiter,
      skipEmptyLines: "greedy",
    });
    const rawRows = res.data.length > 0 ? res.data : [[""]];
    const colCount = rawRows.reduce((m, r) => Math.max(m, r.length), 1);
    const normalized = rawRows.map((r) => {
      const copy = r.slice();
      while (copy.length < colCount) copy.push("");
      return copy;
    });
    const header = hasHeader
      ? normalized[0]
      : Array.from({ length: colCount }, (_, i) => `C${i + 1}`);
    const body = hasHeader ? normalized.slice(1) : normalized;
    return { header, body, colCount, rawOffset: hasHeader ? 1 : 0, normalized };
  }, [content, delimiter, hasHeader]);

  const indexedRows = useMemo(() => {
    const q = filter.trim().toLowerCase();
    let list = parsed.body.map((cells, bodyIdx) => ({ cells, bodyIdx }));
    if (q) {
      list = list.filter(({ cells }) => {
        if (filterCol !== "all") {
          return String(cells[filterCol] ?? "").toLowerCase().includes(q);
        }
        return cells.some((c) => String(c ?? "").toLowerCase().includes(q));
      });
    }
    if (sortCol !== null) {
      const col = sortCol;
      list = list.slice().sort((a, b) => {
        const cmp = compareCells(String(a.cells[col] ?? ""), String(b.cells[col] ?? ""));
        return sortAsc ? cmp : -cmp;
      });
    }
    return list;
  }, [parsed.body, filter, filterCol, sortCol, sortAsc]);

  const rowVirtualizer = useVirtualizer({
    count: indexedRows.length,
    getScrollElement: () => tableScrollRef.current,
    estimateSize: () => 28,
    overscan: 16,
  });

  const emitMatrix = (nextMatrix: string[][]) => {
    const out = Papa.unparse(nextMatrix, { delimiter, newline: "\n" });
    onChangeContent(out + "\n");
  };

  const commitCellEdit = () => {
    if (!editingCell || readOnly) {
      setEditingCell(null);
      return;
    }
    const { rowIdx, colIdx, val } = editingCell;
    const rawIdx = rowIdx + parsed.rawOffset;
    const next = parsed.normalized.map((r) => r.slice());
    if (next[rawIdx]) {
      next[rawIdx][colIdx] = val;
      emitMatrix(next);
    }
    setEditingCell(null);
  };

  const addRow = () => {
    if (readOnly) return;
    const next = [...parsed.normalized.map((r) => r.slice()), Array(parsed.colCount).fill("")];
    emitMatrix(next);
  };

  const deleteRow = (bodyIdx: number) => {
    if (readOnly) return;
    const rawIdx = bodyIdx + parsed.rawOffset;
    const next = parsed.normalized.filter((_, i) => i !== rawIdx);
    emitMatrix(next.length > 0 ? next : [Array(parsed.colCount).fill("")]);
  };

  const exportSubset = () => {
    const rows = hasHeader
      ? [parsed.header, ...indexedRows.map((r) => r.cells)]
      : indexedRows.map((r) => r.cells);
    const out = Papa.unparse(rows, { delimiter });
    const blob = new Blob([out], { type: isTsv ? "text/tab-separated-values" : "text/csv" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = isTsv ? "filtered.tsv" : "filtered.csv";
    a.click();
    URL.revokeObjectURL(url);
  };

  // Column statistics
  const columnStats = useMemo(() => {
    return parsed.header.map((name, cIdx) => {
      let nonEmpty = 0;
      const nums: number[] = [];
      const uniq = new Set<string>();
      for (const { cells } of indexedRows) {
        const s = String(cells[cIdx] ?? "").trim();
        if (!s) continue;
        nonEmpty++;
        if (uniq.size <= 5000) uniq.add(s);
        const n = Number(s);
        if (!Number.isNaN(n)) nums.push(n);
      }
      const sum = nums.reduce((a, b) => a + b, 0);
      const min = nums.length > 0 ? Math.min(...nums) : null;
      const max = nums.length > 0 ? Math.max(...nums) : null;
      const mean = nums.length > 0 ? sum / nums.length : null;
      return {
        name: name || `C${cIdx + 1}`,
        nonEmpty,
        unique: uniq.size,
        numCount: nums.length,
        min,
        max,
        mean,
        sum,
      };
    });
  }, [parsed.header, indexedRows]);

  // Chart dataset (capped at 400 points for smooth interactive rendering)
  const safeX = Math.min(xCol, Math.max(0, parsed.colCount - 1));
  const safeY = Math.min(yCol, Math.max(0, parsed.colCount - 1));
  const chartData = useMemo(() => {
    const src = indexedRows;
    const step = src.length > 400 ? Math.ceil(src.length / 400) : 1;
    const pts: Array<{ x: string | number; y: number }> = [];
    for (let i = 0; i < src.length; i += step) {
      const row = src[i].cells;
      const rawX = String(row[safeX] ?? "").trim();
      const rawY = Number(String(row[safeY] ?? "").trim());
      if (Number.isNaN(rawY)) continue;
      if (chartKind === "scatter") {
        const nx = Number(rawX);
        if (Number.isNaN(nx)) continue;
        pts.push({ x: nx, y: rawY });
      } else {
        pts.push({ x: rawX || `#${i + 1}`, y: rawY });
      }
    }
    return pts;
  }, [indexedRows, safeX, safeY, chartKind]);

  return (
    <div className="flex h-full flex-col gap-2 text-xs">
      {/* Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-1.5">
        <div className="flex items-center gap-1">
          {(
            [
              ["table", "表格", <Table2 key="t" size={12} />],
              ["chart", "图表", <BarChart3 key="c" size={12} />],
              ["stats", "统计", <Sigma key="s" size={12} />],
            ] as const
          ).map(([id, label, icon]) => (
            <button
              key={id}
              type="button"
              onClick={() => setSubView(id)}
              className="inline-flex items-center gap-1 rounded border px-2 py-0.5"
              style={{
                borderColor: subView === id ? "var(--accent)" : "var(--border-subtle)",
                background: subView === id ? "var(--accent-soft)" : "transparent",
                color: subView === id ? "var(--accent)" : "var(--text-secondary)",
              }}
            >
              {icon}
              <span>{label}</span>
            </button>
          ))}
        </div>

        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => setHasHeader((h) => !h)}
            className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
            style={{
              borderColor: hasHeader ? "var(--border-default)" : "var(--signal)",
              color: hasHeader ? "var(--text-secondary)" : "var(--signal)",
            }}
            title="切换首行是否为表头"
          >
            <Heading size={11} />
            <span>{hasHeader ? "含表头" : "无表头"}</span>
          </button>
          {!readOnly && (
            <button
              type="button"
              onClick={addRow}
              className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)" }}
              title="末尾新增一行"
            >
              <Plus size={11} />
              <span>加行</span>
            </button>
          )}
          <button
            type="button"
            onClick={exportSubset}
            className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="导出当前筛选结果"
          >
            <Download size={11} />
            <span>导出</span>
          </button>
        </div>
      </div>

      {/* Filter row */}
      <div className="flex items-center gap-1.5">
        <select
          value={filterCol}
          onChange={(e) => setFilterCol(e.target.value === "all" ? "all" : Number(e.target.value))}
          className="rounded border px-1.5 py-1 text-[11px]"
          style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
        >
          <option value="all">全部列</option>
          {parsed.header.map((col, idx) => (
            <option key={idx} value={idx}>
              {col || `C${idx + 1}`}
            </option>
          ))}
        </select>
        <input
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder="筛选内容..."
          className="flex-1 rounded border px-2 py-1 text-xs"
          style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
        />
        <span className="tabular shrink-0 text-[11px]" style={{ color: "var(--text-muted)" }}>
          {indexedRows.length} / {parsed.body.length} 行 · {parsed.colCount} 列
        </span>
      </div>

      {/* Main content */}
      {subView === "table" && (
        <div
          ref={tableScrollRef}
          className="min-h-0 flex-1 overflow-auto rounded border"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div style={{ minWidth: `${Math.max(420, parsed.colCount * 120 + 68)}px` }}>
            {/* Sticky header */}
            <div
              className="sticky top-0 z-10 flex border-b font-medium"
              style={{ background: "var(--bg-elevated)", borderColor: "var(--border-default)" }}
            >
              <div
                className="tabular w-10 shrink-0 border-r px-2 py-1 text-[11px]"
                style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
              >
                #
              </div>
              {parsed.header.map((col, idx) => (
                <button
                  key={idx}
                  type="button"
                  onClick={() => {
                    if (sortCol === idx) setSortAsc((a) => !a);
                    else {
                      setSortCol(idx);
                      setSortAsc(true);
                    }
                  }}
                  className="min-w-[110px] flex-1 truncate border-r px-2 py-1 text-left hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  {col || `C${idx + 1}`}
                  {sortCol === idx ? (sortAsc ? " ↑" : " ↓") : ""}
                </button>
              ))}
              {!readOnly && <div className="w-7 shrink-0" />}
            </div>

            {/* Virtualized rows */}
            <div
              style={{
                height: `${rowVirtualizer.getTotalSize()}px`,
                position: "relative",
              }}
            >
              {rowVirtualizer.getVirtualItems().map((vRow) => {
                const { cells, bodyIdx } = indexedRows[vRow.index];
                return (
                  <div
                    key={vRow.key}
                    className="group flex border-b hover:bg-[var(--bg-hover)]"
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      width: "100%",
                      height: `${vRow.size}px`,
                      transform: `translateY(${vRow.start}px)`,
                      borderColor: "var(--border-subtle)",
                    }}
                  >
                    <div
                      className="tabular flex w-10 shrink-0 items-center border-r px-2 text-[11px]"
                      style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                    >
                      {bodyIdx + 1}
                    </div>
                    {parsed.header.map((_, cIdx) => {
                      const isEditing =
                        editingCell?.rowIdx === bodyIdx && editingCell?.colIdx === cIdx;
                      return (
                        <div
                          key={cIdx}
                          onDoubleClick={() => {
                            if (!readOnly) {
                              setEditingCell({
                                rowIdx: bodyIdx,
                                colIdx: cIdx,
                                val: String(cells[cIdx] ?? ""),
                              });
                            }
                          }}
                          className="flex min-w-[110px] flex-1 items-center truncate border-r px-2"
                          style={{ borderColor: "var(--border-subtle)" }}
                          title={readOnly ? String(cells[cIdx] ?? "") : "双击编辑单元格"}
                        >
                          {isEditing ? (
                            <input
                              autoFocus
                              value={editingCell.val}
                              onChange={(e) =>
                                setEditingCell({ ...editingCell, val: e.target.value })
                              }
                              onBlur={commitCellEdit}
                              onKeyDown={(e) => {
                                if (e.key === "Enter") commitCellEdit();
                                if (e.key === "Escape") setEditingCell(null);
                              }}
                              className="w-full rounded border px-1 py-0.5 text-xs"
                              style={{
                                background: "var(--bg-input)",
                                borderColor: "var(--signal)",
                              }}
                            />
                          ) : (
                            <span className="truncate">{cells[cIdx] ?? ""}</span>
                          )}
                        </div>
                      );
                    })}
                    {!readOnly && (
                      <div className="flex w-7 shrink-0 items-center justify-center">
                        <button
                          type="button"
                          onClick={() => deleteRow(bodyIdx)}
                          className="rounded p-0.5 opacity-0 hover:bg-[var(--danger-soft)] group-hover:opacity-100"
                          style={{ color: "var(--danger)" }}
                          title="删除该行"
                        >
                          <Trash2 size={11} />
                        </button>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      )}

      {subView === "chart" && (
        <div className="flex min-h-0 flex-1 flex-col gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <select
              value={chartKind}
              onChange={(e) => setChartKind(e.target.value as ChartKind)}
              className="rounded border px-2 py-1 text-[11px]"
              style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
            >
              <option value="bar">柱状图 (Bar)</option>
              <option value="line">折线图 (Line)</option>
              <option value="area">面积图 (Area)</option>
              <option value="scatter">散点图 (Scatter)</option>
            </select>
            <label className="inline-flex items-center gap-1 text-[11px]">
              <span style={{ color: "var(--text-muted)" }}>X:</span>
              <select
                value={safeX}
                onChange={(e) => setXCol(Number(e.target.value))}
                className="rounded border px-1.5 py-1 text-[11px]"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              >
                {parsed.header.map((h, i) => (
                  <option key={i} value={i}>
                    {h || `C${i + 1}`}
                  </option>
                ))}
              </select>
            </label>
            <label className="inline-flex items-center gap-1 text-[11px]">
              <span style={{ color: "var(--text-muted)" }}>Y:</span>
              <select
                value={safeY}
                onChange={(e) => setYCol(Number(e.target.value))}
                className="rounded border px-1.5 py-1 text-[11px]"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
              >
                {parsed.header.map((h, i) => (
                  <option key={i} value={i}>
                    {h || `C${i + 1}`}
                  </option>
                ))}
              </select>
            </label>
            <span className="tabular ml-auto text-[11px]" style={{ color: "var(--text-muted)" }}>
              {chartData.length} 个有效数据点
            </span>
          </div>

          <div
            className="min-h-[260px] flex-1 rounded-md border p-2.5"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
          >
            {chartData.length === 0 ? (
              <div className="flex h-full items-center justify-center" style={{ color: "var(--text-muted)" }}>
                请选择数值型 Y 列以生成交互图表。
              </div>
            ) : (
              <ResponsiveContainer width="100%" height="100%">
                {chartKind === "bar" ? (
                  <BarChart data={chartData}>
                    <CartesianGrid strokeDasharray="3 3" stroke="var(--border-subtle)" />
                    <XAxis dataKey="x" tick={{ fill: "var(--text-muted)", fontSize: 11 }} />
                    <YAxis tick={{ fill: "var(--text-muted)", fontSize: 11 }} />
                    <Tooltip
                      contentStyle={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-strong)",
                        fontSize: 12,
                      }}
                    />
                    <Bar dataKey="y" fill="var(--accent)" radius={[3, 3, 0, 0]} />
                  </BarChart>
                ) : chartKind === "line" ? (
                  <LineChart data={chartData}>
                    <CartesianGrid strokeDasharray="3 3" stroke="var(--border-subtle)" />
                    <XAxis dataKey="x" tick={{ fill: "var(--text-muted)", fontSize: 11 }} />
                    <YAxis tick={{ fill: "var(--text-muted)", fontSize: 11 }} />
                    <Tooltip
                      contentStyle={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-strong)",
                        fontSize: 12,
                      }}
                    />
                    <Line
                      type="monotone"
                      dataKey="y"
                      stroke="var(--accent)"
                      strokeWidth={2}
                      dot={{ r: 2.5, fill: "var(--signal)" }}
                    />
                  </LineChart>
                ) : chartKind === "area" ? (
                  <AreaChart data={chartData}>
                    <CartesianGrid strokeDasharray="3 3" stroke="var(--border-subtle)" />
                    <XAxis dataKey="x" tick={{ fill: "var(--text-muted)", fontSize: 11 }} />
                    <YAxis tick={{ fill: "var(--text-muted)", fontSize: 11 }} />
                    <Tooltip
                      contentStyle={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-strong)",
                        fontSize: 12,
                      }}
                    />
                    <Area
                      type="monotone"
                      dataKey="y"
                      stroke="var(--accent)"
                      fill="var(--accent-soft)"
                      strokeWidth={2}
                    />
                  </AreaChart>
                ) : (
                  <ScatterChart>
                    <CartesianGrid strokeDasharray="3 3" stroke="var(--border-subtle)" />
                    <XAxis type="number" dataKey="x" tick={{ fill: "var(--text-muted)", fontSize: 11 }} />
                    <YAxis type="number" dataKey="y" tick={{ fill: "var(--text-muted)", fontSize: 11 }} />
                    <Tooltip
                      contentStyle={{
                        background: "var(--bg-surface)",
                        borderColor: "var(--border-strong)",
                        fontSize: 12,
                      }}
                    />
                    <Scatter data={chartData} fill="var(--signal)" />
                  </ScatterChart>
                )}
              </ResponsiveContainer>
            )}
          </div>
        </div>
      )}

      {subView === "stats" && (
        <div
          className="min-h-0 flex-1 overflow-auto rounded border"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <table className="w-full border-collapse text-xs">
            <thead>
              <tr style={{ background: "var(--bg-elevated)" }}>
                {["列名", "非空", "唯一值", "数值数", "最小值", "均值", "最大值", "总和"].map(
                  (h) => (
                    <th
                      key={h}
                      className="border-b px-2 py-1.5 text-left font-medium"
                      style={{ borderColor: "var(--border-default)" }}
                    >
                      {h}
                    </th>
                  ),
                )}
              </tr>
            </thead>
            <tbody>
              {columnStats.map((st, idx) => (
                <tr key={idx} className="border-b hover:bg-[var(--bg-hover)]" style={{ borderColor: "var(--border-subtle)" }}>
                  <td className="mono px-2 py-1 font-medium">{st.name}</td>
                  <td className="tabular px-2 py-1">{st.nonEmpty}</td>
                  <td className="tabular px-2 py-1">{st.unique}</td>
                  <td className="tabular px-2 py-1">{st.numCount}</td>
                  <td className="tabular px-2 py-1">{st.min !== null ? st.min.toFixed(2) : "-"}</td>
                  <td className="tabular px-2 py-1">{st.mean !== null ? st.mean.toFixed(2) : "-"}</td>
                  <td className="tabular px-2 py-1">{st.max !== null ? st.max.toFixed(2) : "-"}</td>
                  <td className="tabular px-2 py-1">{st.numCount > 0 ? st.sum.toFixed(2) : "-"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
};
export default CsvTableWorkbench;
