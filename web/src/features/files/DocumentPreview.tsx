import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useConnection } from "../../rpc/connection";
import { rawWorkspaceFileUrl } from "../../rpc/auth";
import { fileDrag } from "../../utils/fileDrag";
import "./documents.css";

type Grid = (string | number | boolean | null)[][];
type Content =
  | {kind:"empty";message:string}
  | { kind: "word"; blocks: ({ style: string; text: string } | { table: Grid })[] }
  | {
      kind: "excel";
      sheet: string;
      sheets: string[];
      row: number;
      total: number;
      column: number;
      columns: number;
      rows: Grid;
    }
  | { kind: "slides"; slide: { text: string[]; tables: Grid[]; notes: string } };
function letter(i: number) {
  let s = "";
  for (let n = i + 1; n; n = Math.floor((n - 1) / 26)) s = String.fromCharCode(65 + ((n - 1) % 26)) + s;
  return s;
}
function Table({ grid, firstRow, firstColumn = 0 }: { grid: Grid; firstRow?: number; firstColumn?: number }) {
  return (
    <table>
      {firstRow != null && (
        <thead>
          <tr>
            <th />
            {grid[0]?.map((_, c) => (
              <th key={c}>{letter(c + firstColumn)}</th>
            ))}
          </tr>
        </thead>
      )}
      <tbody>
        {grid.map((row, r) => (
          <tr key={r}>
            {firstRow != null && <th>{firstRow + r + 1}</th>}
            {row.map((cell, c) => (
              <td key={c}>{String(cell ?? "")}</td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}
export function DocumentPreview({
  path,
  workspace,
  revision,
}: {
  path: string;
  workspace: string;
  revision?: number;
}) {
  const conn = useConnection();
  const [page, setPage] = useState(1);
  const [zoom, setZoom] = useState(100);
  const [sheet, setSheet] = useState<string>();
  const [column, setColumn] = useState(0);
  const { data, isFetching, error } = useQuery({
    queryKey: ["document", conn.key, workspace, path, revision, page, sheet, column],
    queryFn: () => conn.client.call("workspace/documentPreview", { workspace, path, page, sheet, column }),
    retry: false,
    gcTime: 30000,
    staleTime: 30000,
  });
  const content = data?.content as Content | undefined;
  const grid = content?.kind === "excel" ? content : null;
  const type = grid
    ? "Excel"
    : content?.kind === "word"
      ? "Word"
      : content?.kind === "slides" || content?.kind === "empty"
        ? "PowerPoint"
        : "PDF";
  return (
    <div className="document-preview">
      <div className="document-tools">
        <strong>{data ? type : "文档"}</strong>
        {grid && (
          <select
            aria-label="工作表"
            value={grid.sheet}
            onChange={(e) => {
              setSheet(e.target.value);
              setColumn(0);
              setPage(1);
            }}
          >
            {grid.sheets.map((s) => (
              <option key={s}>{s}</option>
            ))}
          </select>
        )}
        <button disabled={page === 1} onClick={() => setPage(page - 1)}>
          上一页
        </button>
        <span>
          {page} / {data?.pages ?? "…"}
          {content?.kind === "word" ? " 组" : ""}
        </span>
        <button disabled={!data || page >= data.pages} onClick={() => setPage(page + 1)}>
          下一页
        </button>
        {grid ? (
          <>
            <span>
              {grid.total} 行 × {grid.columns} 列
            </span>
            {grid.columns > 40 && (
              <>
                <button disabled={!column} onClick={() => setColumn(column - 40)}>
                  向左
                </button>
                <button disabled={column + 40 >= grid.columns} onClick={() => setColumn(column + 40)}>
                  向右
                </button>
              </>
            )}
          </>
        ) : (
          <select aria-label="文档缩放" value={zoom} onChange={(e) => setZoom(Number(e.target.value))}>
            {[75, 100, 125, 150, 200].map((n) => (
              <option key={n} value={n}>
                {n}%
              </option>
            ))}
          </select>
        )}
        <a href={rawWorkspaceFileUrl(workspace, path, true)} {...fileDrag(workspace, path)}>下载原件</a>
      </div>
      <div className="document-body" key={`${page}:${sheet}:${column}`}>
        {error ? (
          <p role="alert">无法预览该文档。{error.message}</p>
        ) : !data && isFetching ? (
          <p>正在读取文档…</p>
        ) : content?.kind === 'empty' ? (
          <p>{content.message}</p>
        ) : grid && !grid.total ? (
          <p>当前工作表没有数据</p>
        ) : grid ? (
          <Table grid={grid.rows} firstRow={grid.row} firstColumn={grid.column} />
        ) : (
          <div style={{ width: `${zoom}%`, fontSize: `${zoom}%` }} className="document-page">
            {data?.png && (
              <img className="w-full" alt={`PDF 第 ${page} 页`} src={`data:image/png;base64,${data.png}`} />
            )}
            {content?.kind === "word" && (
              <article>
                {content.blocks.map((b, i) =>
                  "table" in b ? (
                    <Table key={i} grid={b.table} />
                  ) : /^(heading|标题|title)/i.test(b.style) ? (
                    <h2 key={i}>{b.text}</h2>
                  ) : (
                    <p key={i}>{b.text || "\u00a0"}</p>
                  ),
                )}
              </article>
            )}
            {content?.kind === "slides" && (
              <article>
                <h2>{content.slide.text[0]}</h2>
                {content.slide.text.slice(1).map((s, i) => (
                  <p key={i}>{s}</p>
                ))}
                {content.slide.tables.map((g, i) => (
                  <Table grid={g} key={i} />
                ))}
                {content.slide.notes && (
                  <details>
                    <summary>演讲备注</summary>
                    {content.slide.notes}
                  </details>
                )}
              </article>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
