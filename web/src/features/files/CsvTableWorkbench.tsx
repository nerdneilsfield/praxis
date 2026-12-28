import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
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
  Pencil,
  Plus,
  Redo2,
  Sigma,
  Table2,
  Trash2,
  Undo2,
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
  const [selectedCell, setSelectedCell] = useState<{
    rowIdx: number;
    colIdx: number;
  } | null>(null);
  const [confirmDeleteRowIdx, setConfirmDeleteRowIdx] = useState<number | null>(null);
  const [editingCell, setEditingCell] = useState<{
    rowIdx: number;
    colIdx: number;
    val: string;
    original: string;
  } | null>(null);
  const [undoStack, setUndoStack] = useState<string[]>([]);
  const [redoStack, setRedoStack] = useState<string[]>([]);
  const rootRef = useRef<HTMLDivElement | null>(null);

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
    const out = Papa.unparse(nextMatrix, { delimiter, newline: "\n" }) + "\n";
    if (out === content) return;
    setUndoStack((prev) => [...prev.slice(-39), content]);
    setRedoStack([]);
    onChangeContent(out);
  };

  const handleUndo = useCallback(() => {
    if (readOnly || undoStack.length === 0) return;
    const prev = undoStack[undoStack.length - 1];
    setUndoStack((s) => s.slice(0, -1));
    setRedoStack((s) => [...s.slice(-39), content]);
    setEditingCell(null);
    onChangeContent(prev);
  }, [readOnly, undoStack, content, onChangeContent]);

  const handleRedo = useCallback(() => {
    if (readOnly || redoStack.length === 0) return;
    const next = redoStack[redoStack.length - 1];
    setRedoStack((s) => s.slice(0, -1));
    setUndoStack((s) => [...s.slice(-39), content]);
    setEditingCell(null);
    onChangeContent(next);
  }, [readOnly, redoStack, content, onChangeContent]);

  useEffect(() => {
    if (readOnly) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return;
      const key = e.key.toLowerCase();
      if (key !== "z" && key !== "y") return;
      const active = document.activeElement as HTMLElement | null;
      if (
        active &&
        (active.tagName === "INPUT" ||
          active.tagName === "TEXTAREA" ||
          active.isContentEditable ||
          Boolean(active.closest(".monaco-editor")))
      ) {
        return;
      }
      if (rootRef.current && active && !rootRef.current.contains(active) && active !== document.body) {
        return;
      }
      if (key === "z" && !e.shiftKey) {
        if (undoStack.length > 0) {
          e.preventDefault();
          handleUndo();
        }
      } else if ((key === "z" && e.shiftKey) || (key === "y" && !e.shiftKey)) {
        if (redoStack.length > 0) {
          e.preventDefault();
          handleRedo();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [readOnly, undoStack.length, redoStack.length, handleUndo, handleRedo]);

  const commitCellEdit = () => {
    if (!editingCell || readOnly) {
      setEditingCell(null);
      return;
    }
    const { rowIdx, colIdx, val, original } = editingCell;
    if (val === original) {
      setEditingCell(null);
      return;
    }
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

  // Column statistics (loop-based min/max avoids spread stack overflow on 100k+ rows)
  const columnStats = useMemo(() => {
    return parsed.header.map((name, cIdx) => {
      let nonEmpty = 0;
      let numCount = 0;
      let sum = 0;
      let min = Infinity;
      let max = -Infinity;
      const uniq = new Set<string>();
      for (const { cells } of indexedRows) {
        const s = String(cells[cIdx] ?? "").trim();
        if (!s) continue;
        nonEmpty++;
        if (uniq.size <= 5000) uniq.add(s);
        const n = Number(s);
        if (!Number.isNaN(n)) {
          numCount++;
          sum += n;
          if (n < min) min = n;
          if (n > max) max = n;
        }
      }
      return {
        name: name || `C${cIdx + 1}`,
        nonEmpty,
        unique: uniq.size,
        numCount,
        min: numCount > 0 ? min : null,
        max: numCount > 0 ? max : null,
        mean: numCount > 0 ? sum / numCount : null,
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
    <div ref={rootRef} className="flex h-full flex-col gap-2 text-xs">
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
            <>
              <button
                type="button"
                disabled={undoStack.length === 0}
                onClick={handleUndo}
                className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-default)" }}
                title="撤销编辑 (Cmd/Ctrl+Z)"
              >
                <Undo2 size={11} />
                <span>撤销</span>
              </button>
              <button
                type="button"
                disabled={redoStack.length === 0}
                onClick={handleRedo}
                className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-default)" }}
                title="重做编辑 (Cmd/Ctrl+Shift+Z)"
              >
                <Redo2 size={11} />
                <span>重做</span>
              </button>
              <button
                type="button"
                disabled={
                  subView !== "table" ||
                  !selectedCell ||
                  Boolean(editingCell) ||
                  selectedCell.rowIdx + parsed.rawOffset >= parsed.normalized.length
                }
                onClick={() => {
                  if (!selectedCell) return;
                  const rawIdx = selectedCell.rowIdx + parsed.rawOffset;
                  const rawVal = String(parsed.normalized[rawIdx]?.[selectedCell.colIdx] ?? "");
                  setEditingCell({
                    rowIdx: selectedCell.rowIdx,
                    colIdx: selectedCell.colIdx,
                    val: rawVal,
                    original: rawVal,
                  });
                }}
                className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)] disabled:opacity-40"
                style={{ borderColor: "var(--border-default)" }}
                title="编辑当前选中单元格"
              >
                <Pencil size={11} />
                <span>编辑单元格</span>
              </button>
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
            </>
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
      <div className="flex flex-wrap items-center gap-1.5">
        <select
          value={filterCol}
          onChange={(e) => setFilterCol(e.target.value === "all" ? "all" : Number(e.target.value))}
          className="max-w-[120px] rounded border px-1.5 py-1 text-[11px]"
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
          className="min-w-[120px] flex-1 rounded border px-2 py-1 text-xs"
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
          <div style={{ minWidth: `${Math.max(420, parsed.colCount * 120 + 88)}px` }}>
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
              {!readOnly && <div className="w-12 shrink-0" />}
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
                      const isSelected =
                        selectedCell?.rowIdx === bodyIdx && selectedCell?.colIdx === cIdx;
                      const rawCellVal = String(cells[cIdx] ?? "");
                      const hasNewline = rawCellVal.includes("\n") || rawCellVal.includes("\r");
                      return (
                        <div
                          key={cIdx}
                          onClick={() => {
                            if (isEditing) return;
                            setConfirmDeleteRowIdx(null);
                            if (readOnly) {
                              setSelectedCell({ rowIdx: bodyIdx, colIdx: cIdx });
                              return;
                            }
                            if (isSelected) {
                              setEditingCell({
                                rowIdx: bodyIdx,
                                colIdx: cIdx,
                                val: rawCellVal,
                                original: rawCellVal,
                              });
                            } else {
                              setSelectedCell({ rowIdx: bodyIdx, colIdx: cIdx });
                            }
                          }}
                          onDoubleClick={() => {
                            if (!readOnly) {
                              setSelectedCell({ rowIdx: bodyIdx, colIdx: cIdx });
                              setEditingCell({
                                rowIdx: bodyIdx,
                                colIdx: cIdx,
                                val: rawCellVal,
                                original: rawCellVal,
                              });
                            }
                          }}
                          className={`relative flex min-w-[110px] flex-1 items-center border-r px-2 ${
                            isEditing ? "z-20 overflow-visible" : "truncate"
                          }`}
                          style={{
                            borderColor: "var(--border-subtle)",
                            background: isSelected && !isEditing ? "var(--accent-soft)" : undefined,
                            boxShadow: isSelected && !isEditing ? "inset 0 0 0 1px var(--accent)" : undefined,
                          }}
                          title={
                            readOnly
                              ? rawCellVal
                              : rawCellVal
                                ? `${rawCellVal}\n（单击选中，再次点击或按工具栏「编辑单元格」编辑，Shift+Enter 换行）`
                                : "单击选中，再次点击编辑单元格"
                          }
                        >
                          {isEditing ? (
                            <textarea
                              autoFocus
                              rows={
                                editingCell.val.includes("\n") || editingCell.val.includes("\r")
                                  ? Math.min(5, editingCell.val.split(/\r?\n/).length + 1)
                                  : 1
                              }
                              value={editingCell.val}
                              onChange={(e) =>
                                setEditingCell({ ...editingCell, val: e.target.value })
                              }
                              onBlur={commitCellEdit}
                              onKeyDown={(e) => {
                                if (e.nativeEvent.isComposing) return;
                                if (e.key === "Enter" && !e.shiftKey) {
                                  e.preventDefault();
                                  commitCellEdit();
                                } else if (e.key === "Escape") {
                                  e.preventDefault();
                                  setEditingCell(null);
                                }
                              }}
                              className="absolute left-0 top-0 z-30 min-h-[26px] w-full resize-y rounded border px-1.5 py-0.5 text-xs leading-snug shadow-md"
                              style={{
                                background: "var(--bg-input)",
                                borderColor: "var(--signal)",
                                minWidth: "160px",
                              }}
                            />
                          ) : (
                            <span className="truncate">
                              {hasNewline ? rawCellVal.replace(/\r?\n/g, " ↵ ") : rawCellVal}
                            </span>
                          )}
                        </div>
                      );
                    })}
                    {!readOnly && (
                      <div className="flex w-12 shrink-0 items-center justify-center pl-1">
                        {confirmDeleteRowIdx === bodyIdx ? (
                          <button
                            type="button"
                            onClick={() => {
                              setConfirmDeleteRowIdx(null);
                              deleteRow(bodyIdx);
                            }}
                            onBlur={() => setConfirmDeleteRowIdx(null)}
                            className="rounded px-1.5 py-0.5 text-[10px] font-medium"
                            style={{ background: "var(--danger)", color: "var(--text-inverse)" }}
                            title="确认删除该行"
                          >
                            删除?
                          </button>
                        ) : (
                          <button
                            type="button"
                            onClick={() => setConfirmDeleteRowIdx(bodyIdx)}
                            className="rounded p-1.5 opacity-0 hover:bg-[var(--danger-soft)] group-hover:opacity-100 [@media(hover:none)]:opacity-75 sm:p-1"
                            style={{ color: "var(--danger)" }}
                            title="删除该行"
                          >
                            <Trash2 size={12} />
                          </button>
                        )}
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
