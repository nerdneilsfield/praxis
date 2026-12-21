import React, { useEffect, useMemo, useState } from "react";
import CodeMirror from "@uiw/react-codemirror";
import { oneDark } from "@codemirror/theme-one-dark";
import { javascript } from "@codemirror/lang-javascript";
import { python } from "@codemirror/lang-python";
import { rust } from "@codemirror/lang-rust";
import { json as jsonLang } from "@codemirror/lang-json";
import { markdown as mdLang } from "@codemirror/lang-markdown";
import { css as cssLang } from "@codemirror/lang-css";
import { html as htmlLang } from "@codemirror/lang-html";
import Papa from "papaparse";
import {
  AlertTriangle,
  AtSign,
  Code2,
  Eye,
  FileText,
  RefreshCw,
  Save,
  Search,
  Table2,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { rpc, RpcError } from "../../rpc/client";
import { rawWorkspaceFileUrl } from "../../rpc/auth";
import { useAppStore } from "../../stores/app";
import { RichMarkdown } from "../../components/RichMarkdown";

function decodeBase64Utf8(b64: string): { ok: true; text: string } | { ok: false } {
  try {
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    return { ok: true, text };
  } catch {
    return { ok: false };
  }
}

function encodeUtf8Base64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

function langExtensions(path: string) {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  switch (ext) {
    case "rs":
      return [rust()];
    case "ts":
    case "tsx":
      return [javascript({ jsx: true, typescript: true })];
    case "js":
    case "jsx":
    case "mjs":
      return [javascript({ jsx: true })];
    case "py":
      return [python()];
    case "json":
      return [jsonLang()];
    case "md":
    case "markdown":
      return [mdLang()];
    case "css":
      return [cssLang()];
    case "html":
    case "htm":
    case "svg":
      return [htmlLang()];
    default:
      return [];
  }
}

function isImagePath(path: string): boolean {
  return /\.(png|jpe?g|gif|webp|svg)$/i.test(path);
}

function isMarkdownPath(path: string): boolean {
  return /\.(md|markdown)$/i.test(path);
}

function isCsvPath(path: string): boolean {
  return /\.(csv|tsv)$/i.test(path);
}

const CsvViewer: React.FC<{ content: string; isTsv: boolean }> = ({ content, isTsv }) => {
  const [filter, setFilter] = useState("");
  const [sortCol, setSortCol] = useState<number | null>(null);
  const [sortAsc, setSortAsc] = useState(true);

  const parsed = useMemo(() => {
    const res = Papa.parse<string[]>(content, {
      delimiter: isTsv ? "\t" : ",",
      skipEmptyLines: true,
    });
    const rows = res.data;
    const header = rows[0] ?? [];
    const body = rows.slice(1);
    return { header, body };
  }, [content, isTsv]);

  const visibleRows = useMemo(() => {
    const q = filter.trim().toLowerCase();
    let rows = parsed.body;
    if (q) {
      rows = rows.filter((r) => r.some((cell) => String(cell ?? "").toLowerCase().includes(q)));
    }
    if (sortCol !== null) {
      const col = sortCol;
      rows = rows.slice().sort((a, b) => {
        const av = String(a[col] ?? "");
        const bv = String(b[col] ?? "");
        const an = Number(av);
        const bn = Number(bv);
        const bothNum = av.trim() !== "" && bv.trim() !== "" && !Number.isNaN(an) && !Number.isNaN(bn);
        const cmp = bothNum ? an - bn : av.localeCompare(bv);
        return sortAsc ? cmp : -cmp;
      });
    }
    return rows.slice(0, 500);
  }, [parsed.body, filter, sortCol, sortAsc]);

  return (
    <div className="flex h-full flex-col">
      <div className="mb-2 flex items-center justify-between gap-2 text-xs">
        <input
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder="筛选行..."
          className="flex-1 rounded border px-2 py-1 text-xs"
          style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
        />
        <span className="tabular shrink-0" style={{ color: "var(--text-muted)" }}>
          显示 {visibleRows.length} / {parsed.body.length} 行
        </span>
      </div>
      <div className="flex-1 overflow-auto rounded border" style={{ borderColor: "var(--border-subtle)" }}>
        <table className="w-full border-collapse text-xs">
          <thead>
            <tr style={{ background: "var(--bg-elevated)" }}>
              <th className="border-b border-r px-2 py-1 text-left" style={{ borderColor: "var(--border-subtle)" }}>
                #
              </th>
              {parsed.header.map((col, idx) => (
                <th
                  key={idx}
                  className="cursor-pointer border-b border-r px-2 py-1 text-left font-medium hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)" }}
                  onClick={() => {
                    if (sortCol === idx) setSortAsc((a) => !a);
                    else {
                      setSortCol(idx);
                      setSortAsc(true);
                    }
                  }}
                >
                  {col || `C${idx + 1}`}
                  {sortCol === idx ? (sortAsc ? " ↑" : " ↓") : ""}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {visibleRows.map((row, rIdx) => (
              <tr key={rIdx} className="hover:bg-[var(--bg-hover)]">
                <td
                  className="tabular border-b border-r px-2 py-1"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                >
                  {rIdx + 1}
                </td>
                {parsed.header.map((_, cIdx) => (
                  <td
                    key={cIdx}
                    className="border-b border-r px-2 py-1"
                    style={{ borderColor: "var(--border-subtle)" }}
                  >
                    {row[cIdx] ?? ""}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
};

export const FileWorkbenchPanel: React.FC<{
  sessionId: string;
  workspace: string;
}> = ({ sessionId, workspace }) => {
  const theme = useAppStore((s) => s.theme);
  const openFileTarget = useAppStore((s) => s.openFileTarget);
  const appendToDraft = useAppStore((s) => s.appendToDraft);
  const pushToast = useAppStore((s) => s.pushToast);

  const [prefix, setPrefix] = useState("");
  const [entries, setEntries] = useState<string[]>([]);
  const [activePath, setActivePath] = useState<string | null>(null);
  const [revision, setRevision] = useState<string | null>(null);
  const [savedContent, setSavedContent] = useState("");
  const [content, setContent] = useState("");
  const [isBinary, setIsBinary] = useState(false);
  const [mode, setMode] = useState<"preview" | "source" | "table">("preview");
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [conflict, setConflict] = useState(false);
  const [imgZoom, setImgZoom] = useState(100);
  const [logFilter, setLogFilter] = useState("");

  const dirty = activePath !== null && !isBinary && content !== savedContent;

  // Query workspace files
  useEffect(() => {
    if (!workspace) return;
    let cancelled = false;
    const t = setTimeout(() => {
      void rpc
        .call("workspace/complete", { workspace, prefix, recursive: true })
        .then((res) => {
          if (!cancelled) setEntries(res.entries.slice(0, 120));
        })
        .catch(() => {
          if (!cancelled) setEntries([]);
        });
    }, 140);
    return () => {
      cancelled = true;
      clearTimeout(t);
    };
  }, [workspace, prefix]);

  const loadFile = async (relPath: string, requestedMode?: "preview" | "source" | "table") => {
    setLoading(true);
    setConflict(false);
    try {
      const res = await rpc.call("workspace/fileRead", {
        workspace,
        path: relPath,
      });
      setActivePath(relPath);
      setRevision(res.revision);
      if (isImagePath(relPath)) {
        setIsBinary(true);
        setContent("");
        setSavedContent("");
        setMode("preview");
        setImgZoom(100);
      } else {
        const decoded = decodeBase64Utf8(res.bytes_base64 ?? "");
        if (!decoded.ok) {
          setIsBinary(true);
          setContent("");
          setSavedContent("");
          setMode("preview");
        } else {
          setIsBinary(false);
          setContent(decoded.text);
          setSavedContent(decoded.text);
          if (requestedMode) {
            setMode(requestedMode);
          } else if (isMarkdownPath(relPath)) {
            setMode("preview");
          } else if (isCsvPath(relPath)) {
            setMode("table");
          } else {
            setMode("source");
          }
        }
      }
    } catch (err) {
      pushToast("error", `读取文件失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setLoading(false);
    }
  };

  // Honor external openWorkspaceFile triggers (from /open, diff, timeline links)
  useEffect(() => {
    if (!openFileTarget) return;
    if (openFileTarget.workspace === workspace || !workspace) {
      void loadFile(openFileTarget.path, openFileTarget.mode);
    }
  }, [openFileTarget?.nonce]);

  const saveFile = async (forceOverwrite = false) => {
    if (!activePath || isBinary) return;
    setSaving(true);
    setConflict(false);
    try {
      let expected = revision;
      if (forceOverwrite) {
        const latest = await rpc.call("workspace/fileRead", { workspace, path: activePath });
        expected = latest.revision;
      }
      const res = await rpc.call("workspace/fileWrite", {
        workspace,
        path: activePath,
        expected_revision: expected,
        bytes_base64: encodeUtf8Base64(content),
      });
      setRevision(res.revision);
      setSavedContent(content);
      pushToast("ok", `已保存 ${activePath}`);
    } catch (err) {
      if (err instanceof RpcError && err.dataCode === "conflict") {
        setConflict(true);
        pushToast("warn", "文件已在磁盘上被修改，请选择重载或覆盖");
      } else {
        pushToast("error", `保存失败: ${err instanceof Error ? err.message : String(err)}`);
      }
    } finally {
      setSaving(false);
    }
  };

  const toggleMdCheckbox = (targetIdx: number) => {
    let seen = 0;
    const lines = content.split("\n");
    let inFence = false;
    const updated = lines.map((line) => {
      if (/^\s*(```|~~~)/.test(line)) {
        inFence = !inFence;
        return line;
      }
      if (!inFence) {
        const m = /^(\s*[-*+]\s+\[)([ xX])(\])/.exec(line);
        if (m) {
          if (seen === targetIdx) {
            seen++;
            const nextMark = m[2] === " " ? "x" : " ";
            return `${m[1]}${nextMark}${m[3]}${line.slice(m[0].length)}`;
          }
          seen++;
        }
      }
      return line;
    });
    setContent(updated.join("\n"));
  };

  const handoffToDraft = () => {
    if (!activePath) return;
    const revShort = revision ? ` (rev ${revision.slice(0, 8)})` : "";
    appendToDraft(sessionId, `@${activePath}${revShort}`);
    pushToast("ok", `已将 @${activePath} 加入输入框草稿`);
  };

  const isLogFile = Boolean(activePath && /\.log$/i.test(activePath));
  const filteredLogText = useMemo(() => {
    if (!isLogFile || !logFilter.trim()) return content;
    const q = logFilter.trim().toLowerCase();
    return content
      .split("\n")
      .filter((l) => l.toLowerCase().includes(q))
      .join("\n");
  }, [isLogFile, logFilter, content]);

  return (
    <div className="flex h-full flex-col text-xs">
      {/* File finder bar */}
      <div className="border-b p-2.5" style={{ borderColor: "var(--border-subtle)" }}>
        <div className="relative">
          <Search
            size={13}
            className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
            style={{ color: "var(--text-muted)" }}
          />
          <input
            value={prefix}
            onChange={(e) => setPrefix(e.target.value)}
            placeholder="模糊搜索工作区文件..."
            className="w-full rounded border py-1 pl-8 pr-2 text-xs"
            style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
          />
        </div>
        {!activePath && (
          <div className="mt-2 max-h-[65vh] space-y-0.5 overflow-y-auto">
            {entries.map((entry) => (
              <button
                key={entry}
                type="button"
                onClick={() => {
                  if (entry.endsWith("/")) setPrefix(entry);
                  else void loadFile(entry);
                }}
                className="mono flex w-full items-center gap-1.5 rounded px-2 py-1 text-left text-[11px] hover:bg-[var(--bg-hover)]"
              >
                <FileText size={12} style={{ color: "var(--text-muted)" }} />
                <span className="truncate">{entry}</span>
              </button>
            ))}
          </div>
        )}
      </div>

      {activePath && (
        <div className="flex min-h-0 flex-1 flex-col">
          {/* File toolbar */}
          <div
            className="flex flex-wrap items-center justify-between gap-1.5 border-b px-2.5 py-1.5"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
          >
            <div className="flex min-w-0 items-center gap-1.5">
              <button
                type="button"
                onClick={() => setActivePath(null)}
                className="rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--text-secondary)" }}
              >
                列表
              </button>
              <span className="mono truncate font-medium" title={activePath}>
                {activePath}
              </span>
              {dirty && (
                <span className="rounded px-1 text-[10px]" style={{ background: "var(--warn-soft)", color: "var(--warn)" }}>
                  未保存
                </span>
              )}
            </div>

            <div className="flex items-center gap-1">
              {isMarkdownPath(activePath) && (
                <button
                  type="button"
                  onClick={() => setMode((m) => (m === "preview" ? "source" : "preview"))}
                  className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  {mode === "preview" ? <Code2 size={12} /> : <Eye size={12} />}
                  <span>{mode === "preview" ? "源码" : "预览"}</span>
                </button>
              )}
              {isCsvPath(activePath) && (
                <button
                  type="button"
                  onClick={() => setMode((m) => (m === "table" ? "source" : "table"))}
                  className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-subtle)" }}
                >
                  {mode === "table" ? <Code2 size={12} /> : <Table2 size={12} />}
                  <span>{mode === "table" ? "源码" : "表格"}</span>
                </button>
              )}
              <button
                type="button"
                onClick={handoffToDraft}
                className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 hover:bg-[var(--bg-hover)]"
                style={{ borderColor: "var(--border-subtle)", color: "var(--accent)" }}
                title="引用文件到输入框草稿"
              >
                <AtSign size={12} />
                <span>引用</span>
              </button>
              <button
                type="button"
                onClick={() => void loadFile(activePath, mode)}
                className="rounded p-1 hover:bg-[var(--bg-hover)]"
                title="刷新"
              >
                <RefreshCw size={12} />
              </button>
              {!isBinary && (
                <button
                  type="button"
                  disabled={!dirty || saving}
                  onClick={() => void saveFile(false)}
                  className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium disabled:opacity-40"
                  style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                >
                  <Save size={12} />
                  <span>{saving ? "保存中" : "保存"}</span>
                </button>
              )}
            </div>
          </div>

          {conflict && (
            <div
              className="flex flex-wrap items-center justify-between gap-2 border-b px-3 py-2 text-xs"
              style={{
                borderColor: "var(--danger)",
                background: "var(--danger-soft)",
                color: "var(--danger)",
              }}
            >
              <span className="inline-flex items-center gap-1">
                <AlertTriangle size={13} />
                磁盘版本已变更（保存冲突）
              </span>
              <div className="flex gap-1.5">
                <button
                  type="button"
                  onClick={() => void loadFile(activePath, mode)}
                  className="rounded border px-2 py-0.5"
                  style={{ borderColor: "var(--border-default)", color: "var(--text-primary)" }}
                >
                  重新读取磁盘版
                </button>
                <button
                  type="button"
                  onClick={() => void saveFile(true)}
                  className="rounded px-2 py-0.5 font-medium"
                  style={{ background: "var(--danger)", color: "#fff" }}
                >
                  强制覆盖
                </button>
              </div>
            </div>
          )}

          {/* Body */}
          <div className="min-h-0 flex-1 overflow-auto p-2.5">
            {loading ? (
              <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                读取中...
              </div>
            ) : isImagePath(activePath) ? (
              <div className="space-y-2">
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    onClick={() => setImgZoom((z) => Math.max(25, z - 25))}
                    className="rounded border p-1"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    <ZoomOut size={12} />
                  </button>
                  <span className="tabular">{imgZoom}%</span>
                  <button
                    type="button"
                    onClick={() => setImgZoom((z) => Math.min(300, z + 25))}
                    className="rounded border p-1"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    <ZoomIn size={12} />
                  </button>
                </div>
                <div className="overflow-auto rounded border p-3" style={{ borderColor: "var(--border-subtle)" }}>
                  <img
                    src={rawWorkspaceFileUrl(workspace, activePath)}
                    alt={activePath}
                    style={{ width: `${imgZoom}%`, maxWidth: "none" }}
                  />
                </div>
              </div>
            ) : isBinary ? (
              <div className="p-6 text-center" style={{ color: "var(--text-muted)" }}>
                二进制文件暂不支持文本编辑，可使用原始链接下载查看。
                <div className="mt-2">
                  <a
                    href={rawWorkspaceFileUrl(workspace, activePath)}
                    target="_blank"
                    rel="noreferrer"
                    className="underline"
                    style={{ color: "var(--accent)" }}
                  >
                    打开原始文件
                  </a>
                </div>
              </div>
            ) : mode === "preview" && isMarkdownPath(activePath) ? (
              <RichMarkdown
                content={content}
                workspace={workspace}
                filePath={activePath}
                onOpenWorkspaceLink={(rel) => void loadFile(rel, "preview")}
                onToggleCheckbox={toggleMdCheckbox}
              />
            ) : mode === "table" && isCsvPath(activePath) ? (
              <CsvViewer content={content} isTsv={activePath.toLowerCase().endsWith(".tsv")} />
            ) : (
              <div className="flex h-full flex-col gap-2">
                {isLogFile && (
                  <input
                    value={logFilter}
                    onChange={(e) => setLogFilter(e.target.value)}
                    placeholder="过滤日志行（不修改原文件）..."
                    className="rounded border px-2 py-1 text-xs"
                    style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                  />
                )}
                <div className="min-h-0 flex-1 overflow-hidden rounded border" style={{ borderColor: "var(--border-subtle)" }}>
                  <CodeMirror
                    value={isLogFile && logFilter ? filteredLogText : content}
                    readOnly={Boolean(isLogFile && logFilter)}
                    theme={theme === "dark" ? oneDark : "light"}
                    extensions={langExtensions(activePath)}
                    onChange={(val) => {
                      if (!(isLogFile && logFilter)) setContent(val);
                    }}
                    height="100%"
                    basicSetup={{
                      lineNumbers: true,
                      foldGutter: true,
                      highlightActiveLine: true,
                    }}
                  />
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
