import { lazy, Suspense, useId, useMemo, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  ChartColumn,
  Check,
  ChevronLeft,
  ChevronRight,
  Code2,
  Copy,
  CornerDownLeft,
  RotateCcw,
} from "lucide-react";
import { copyText } from "../../utils/clipboard";
import { calculate, parseReply, type DataCard, type ReplySpec, type Row } from "./spec";
import "./reply.css";
const Plot = lazy(() => import("./Plot"));
const kinds = {
  calculator: "试算",
  choice: "选择",
  checklist: "清单",
  quiz: "练习",
  chart: "图表",
  table: "数据表",
};
const numeric = new Intl.NumberFormat("zh-CN", { maximumSignificantDigits: 10 });
const collator = new Intl.Collator("zh-CN", { numeric: true });
const colors = [
  "var(--signal)",
  "var(--ok)",
  "var(--warn)",
  "#ab67d3",
  "#df6269",
  "#458da4",
  "#bb7f30",
  "#826be2",
  "#a85f88",
  "#359365",
  "#818895",
];

type Props = { code: string; onAppend: (value: string) => void; fallback: React.ReactNode };
export default function InteractiveReply({ code, onAppend, fallback }: Props) {
  const spec = useMemo(() => parseReply(code), [code]);
  if (!spec) return fallback;
  return <Card key={code} spec={spec} code={code} onAppend={onAppend} />;
}
function Card({ spec, code, onAppend }: { spec: ReplySpec; code: string; onAppend: Props["onAppend"] }) {
  const [source, setSource] = useState(false);
  const [selected, select] = useState<number[]>([]);
  const [values, setValues] = useState(() =>
    spec.type === "calculator" ? spec.inputs.map((s) => s.value) : [],
  );
  const [submitted, setSubmitted] = useState(false);
  const [notice, setNotice] = useState("");
  const [reset, setReset] = useState(0);
  const id = useId();
  let content: React.ReactNode;
  let summary = "";
  switch (spec.type) {
    case "quiz":
    case "choice":
    case "checklist": {
      const list = spec.type === "checklist" ? spec.items : spec.options;
      const multi = spec.type === "checklist" || (spec.type === "choice" && spec.multiple);
      const correct = spec.type === "quiz" && selected[0] === spec.answer;
      const toggle = (i: number) => {
        setNotice("");
        select(!multi ? [i] : selected.includes(i) ? selected.filter((s) => s !== i) : [...selected, i]);
      };
      content = (
        <>
          {spec.type === "checklist" && (
            <div className="ri-row">
              <progress max={list.length} value={selected.length} />
              <span>
                {selected.length} / {list.length}
              </span>
            </div>
          )}
          <div className="ri-list">
            {list.map((text, i) => (
              <label
                key={i}
                data-selected={selected.includes(i)}
                data-correct={submitted && spec.type === "quiz" && spec.answer === i}
              >
                <input
                  name={id}
                  type={multi ? "checkbox" : "radio"}
                  checked={selected.includes(i)}
                  disabled={submitted}
                  onChange={() => toggle(i)}
                />
                <span>{text}</span>
                {submitted && spec.type === "quiz" && i === spec.answer && <Check size={16} />}
              </label>
            ))}
          </div>
          {spec.type === "quiz" &&
            (submitted ? (
              <div role="status" className="ri-answer">
                <strong>{correct ? "回答正确" : `正确答案为 ${list[spec.answer]}`}</strong>
                {spec.explanation && <div>{spec.explanation}</div>}
              </div>
            ) : (
              <button
                type="button"
                className="ri-primary"
                disabled={!selected.length}
                onClick={() => setSubmitted(true)}
              >
                核对答案
              </button>
            ))}
        </>
      );
      if (spec.type === "checklist")
        summary = list.map((s, i) => `- [${selected.includes(i) ? "x" : " "}] ${s}`).join("\n");
      else if (selected.length) summary = `我的选择：${selected.map((i) => list[i]).join("、")}`;
      break;
    }
    case "calculator": {
      const result = calculate(spec.formula, new Map(spec.inputs.map((s, i) => [s.id, values[i]])));
      const display = Number.isFinite(result) ? numeric.format(result) : "当前参数无法计算";
      content = (
        <>
          <div className="ri-result">
            <output aria-live="polite">{display}</output> {spec.unit}
          </div>
          {spec.inputs.map((s, i) => (
            <label className="ri-slider" key={s.id}>
              <span>{s.label}</span>
              <b>{numeric.format(values[i])}</b>
              <input
                type="range"
                aria-label={s.label}
                min={s.min}
                max={s.max}
                step={s.step ?? "any"}
                value={values[i]}
                onChange={(e) => {
                  const v = e.currentTarget.valueAsNumber;
                  setNotice("");
                  setValues(values.map((x, k) => (k === i ? v : x)));
                }}
              />
              <small>{s.min}</small>
              <small>{s.max}</small>
            </label>
          ))}
          <details>
            <summary>计算公式</summary>
            <code>{spec.formula}</code>
            <div>{spec.inputs.map((s) => `${s.id} = ${s.label}`).join(" · ")}</div>
          </details>
        </>
      );
      if (Number.isFinite(result))
        summary = `${spec.inputs.map((s, i) => `${s.label}=${values[i]}`).join("，")}\n${spec.formula} = ${display} ${spec.unit ?? ""}`;
      break;
    }
    default:
      content = <DataView key={reset} card={spec} onAppend={onAppend} />;
  }
  const response = `${spec.title}\n${summary}`;
  return (
    <section className="reply-interactive" aria-label={spec.title} data-type={spec.type}>
      <header className="ri-row">
        <span className="ri-badge">{kinds[spec.type]}</span>
        <strong>{spec.title}</strong>
        <button
          type="button"
          aria-label="重置交互"
          title="重置交互"
          onClick={() => {
            setSubmitted(false);
            select([]);
            setValues(spec.type === "calculator" ? spec.inputs.map((s) => s.value) : []);
            setNotice("");
            setReset(reset + 1);
            setSource(false);
          }}
        >
          <RotateCcw size={15} />
        </button>
        <button type="button" title="查看源数据" aria-pressed={source} onClick={() => setSource(!source)}>
          <Code2 size={15} />
          {source ? "返回" : "源数据"}
        </button>
      </header>
      {spec.description && <div className="ri-description">{spec.description}</div>}
      {source && (
        <div>
          <pre>{code}</pre>
          <button
            type="button"
            onClick={async () => setNotice((await copyText(code)) ? "已复制源数据" : "复制失败")}
          >
            复制源数据
          </button>
        </div>
      )}
      <div hidden={source}>{content}</div>
      {summary && !source && (
        <footer className="ri-row">
          <button
            type="button"
            onClick={async () => setNotice((await copyText(response)) ? "已复制" : "复制失败")}
          >
            <Copy size={14} />
            复制结果
          </button>
          <button type="button" className="ri-primary" onClick={() => onAppend(response)}>
            <CornerDownLeft size={14} />
            追加到草稿
          </button>
        </footer>
      )}
      {notice && <small role="status">{notice}</small>}
    </section>
  );
}
function DataView({ card, onAppend }: { card: DataCard; onAppend: Props["onAppend"] }) {
  const [view, setView] = useState<"table" | "bar" | "line">(card.type === "chart" ? card.mark : "table");
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<{ column: number; desc: boolean }>();
  const [hidden, hide] = useState<number[]>([]);
  const [page, setPage] = useState(0);
  const [selected, select] = useState<number[]>([]);
  const rows = useMemo(() => {
    const q = search.trim().toLowerCase();
    const indices = card.rows
      .map((_, i) => i)
      .filter((i) =>
        card.rows[i].some((v) =>
          String(v ?? "")
            .toLowerCase()
            .includes(q),
        ),
      );
    if (sort) {
      const { column, desc } = sort;
      indices.sort((i, j) => {
        const x = card.rows[i][column],
          y = card.rows[j][column];
        const cmp =
          typeof x === "number" && typeof y === "number"
            ? x - y
            : collator.compare(String(x ?? ""), String(y ?? ""));
        return desc ? -cmp : cmp;
      });
    }
    return indices;
  }, [card, sort, search]);
  const series = card.columns
    .slice(1)
    .map((label, i) => ({ label, key: `v${i + 1}`, color: colors[i % colors.length], i }));
  const canPlot =
    series.length > 0 &&
    card.rows.length > 0 &&
    card.rows.every((row) => row[0] != null && row.slice(1).every((x) => typeof x === "number"));
  const format = (row: Row) => row.map((v) => v ?? "").join("\t");
  return (
    <>
      <div className="ri-row ri-controls">
        <input
          type="search"
          placeholder="筛选数据"
          aria-label="筛选数据"
          value={search}
          onChange={(e) => {
            setSearch(e.target.value);
            setPage(0);
          }}
        />
        <small>{rows.length} 行</small>
        {canPlot && (
          <div className="ri-row">
            {(["bar", "line", "table"] as const).map((kind, i) => (
              <button key={kind} type="button" aria-pressed={view === kind} onClick={() => setView(kind)}>
                {["柱状图", "折线图", "表格"][i]}
              </button>
            ))}
          </div>
        )}
      </div>
      {!rows.length ? (
        <div className="ri-description">没有匹配的记录</div>
      ) : view === "table" ? (
        <>
          <div className="ri-scroll">
            <table>
              <thead>
                <tr>
                  <th>选择</th>
                  {card.columns.map((name, i) => (
                    <th
                      key={i}
                      aria-sort={sort?.column === i ? (sort.desc ? "descending" : "ascending") : "none"}
                    >
                      <button
                        type="button"
                        onClick={() => {
                          setSort(
                            sort?.column !== i
                              ? { column: i, desc: false }
                              : sort.desc
                                ? undefined
                                : { column: i, desc: true },
                          );
                          setPage(0);
                        }}
                      >
                        {name}
                        {sort?.column !== i ? (
                          <ArrowUpDown size={12} />
                        ) : sort.desc ? (
                          <ArrowDown size={12} />
                        ) : (
                          <ArrowUp size={12} />
                        )}
                      </button>
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {rows.slice(page * 10, page * 10 + 10).map((i) => (
                  <tr key={i}>
                    <td>
                      <input
                        type="checkbox"
                        aria-label={`选择第 ${i + 1} 行`}
                        checked={selected.includes(i)}
                        onChange={() =>
                          select(selected.includes(i) ? selected.filter((k) => k !== i) : [...selected, i])
                        }
                      />
                    </td>
                    {card.rows[i].map((v, j) => (
                      <td key={j}>{String(v ?? "")}</td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {rows.length > 10 && (
            <div className="ri-row">
              <button type="button" aria-label="上一页" disabled={!page} onClick={() => setPage(page - 1)}>
                <ChevronLeft size={15} />
              </button>
              {page + 1} / {Math.ceil(rows.length / 10)}
              <button
                type="button"
                aria-label="下一页"
                disabled={page * 10 + 10 >= rows.length}
                onClick={() => setPage(page + 1)}
              >
                <ChevronRight size={15} />
              </button>
            </div>
          )}
        </>
      ) : (
        <>
          <Suspense
            fallback={
              <div className="ri-row">
                <ChartColumn size={16} />
                加载图表…
              </div>
            }
          >
            <Plot
              mark={view}
              series={series.filter((s) => !hidden.includes(s.i))}
              rows={rows.map((i) => card.rows[i])}
            />
          </Suspense>
          <div className="ri-row">
            {series.map(({ i, color, label }) => (
              <button
                type="button"
                key={i}
                aria-pressed={!hidden.includes(i)}
                disabled={series.length - hidden.length === 1 && !hidden.includes(i)}
                onClick={() => hide(hidden.includes(i) ? hidden.filter((j) => j !== i) : [...hidden, i])}
              >
                <span style={{ background: color, width: 9, height: 9, borderRadius: 9 }} />
                {label}
              </button>
            ))}
          </div>
        </>
      )}
      {selected.length > 0 && (
        <footer className="ri-row">
          <button type="button" onClick={() => select([])}>
            清除选择
          </button>
          <button
            type="button"
            className="ri-primary"
            onClick={() =>
              onAppend(
                [card.title, format(card.columns), ...selected.map((i) => format(card.rows[i]))].join("\n"),
              )
            }
          >
            追加所选 {selected.length} 行到草稿
          </button>
        </footer>
      )}
    </>
  );
}
