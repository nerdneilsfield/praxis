import React, { useMemo, useState } from "react";
import { Check, ChevronDown, ChevronRight, Copy } from "lucide-react";
import { useAppStore } from "../../stores/app";
import { copyText } from "@/utils/clipboard";

const JsonNode: React.FC<{
  name: string;
  path: string;
  value: unknown;
  depth: number;
  filter: string;
}> = ({ name, path, value, depth, filter }) => {
  const [open, setOpen] = useState(depth < 2);
  const [expandedVal, setExpandedVal] = useState(false);
  const [copied, setCopied] = useState(false);

  const isArray = Array.isArray(value);
  const isObj = value !== null && typeof value === "object";

  const copyPath = async (e: React.MouseEvent) => {
    e.stopPropagation();
    if (await copyText(path)) {
      setCopied(true);
      setTimeout(() => setCopied(false), 1200);
    } else {
      useAppStore.getState().pushToast("warn", "无法写入剪贴板");
    }
  };

  if (!isObj) {
    const str = JSON.stringify(value);
    if (filter && !name.toLowerCase().includes(filter) && !str.toLowerCase().includes(filter)) {
      return null;
    }
    const color =
      typeof value === "string"
        ? "var(--ok)"
        : typeof value === "number"
          ? "var(--signal)"
          : typeof value === "boolean"
            ? "var(--user-bar)"
            : "var(--text-muted)";
    return (
      <div
        className={`group mono flex gap-1.5 rounded px-1.5 py-1.5 text-[11px] hover:bg-[var(--bg-hover)] sm:py-0.5 ${
          expandedVal ? "items-start" : "items-center"
        }`}
        style={{ paddingLeft: `${depth * 14 + 6}px` }}
      >
        <span className="shrink-0" style={{ color: "var(--accent)" }}>{name}:</span>
        <span
          onClick={() => setExpandedVal((v) => !v)}
          className={
            expandedVal
              ? "min-w-0 flex-1 cursor-pointer whitespace-pre-wrap break-all"
              : "min-w-0 cursor-pointer truncate"
          }
          style={{ color }}
          title={expandedVal ? "点击收起折行" : "点击展开完整值"}
        >
          {str}
        </span>
        <button
          type="button"
          onClick={(e) => void copyPath(e)}
          className="ml-auto shrink-0 rounded p-1 opacity-0 hover:bg-[var(--bg-elevated)] group-hover:opacity-100 [@media(hover:none)]:opacity-75 sm:p-0.5"
          title={`复制路径 ${path}`}
        >
          {copied ? <Check size={10} style={{ color: "var(--ok)" }} /> : <Copy size={10} />}
        </button>
      </div>
    );
  }

  const entries = isArray
    ? (value as unknown[]).slice(0, 500).map((v, i) => [String(i), v] as const)
    : Object.entries(value as Record<string, unknown>).slice(0, 500);
  const totalCount = isArray
    ? (value as unknown[]).length
    : Object.keys(value as Record<string, unknown>).length;

  return (
    <div>
      <div
        className="group mono flex cursor-pointer items-center gap-1 rounded px-1.5 py-1.5 text-[11px] hover:bg-[var(--bg-hover)] sm:py-0.5"
        style={{ paddingLeft: `${depth * 14 + 4}px` }}
        onClick={() => setOpen((o) => !o)}
      >
        {open ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
        <span className="font-medium" style={{ color: "var(--accent)" }}>
          {name}
        </span>
        <span style={{ color: "var(--text-muted)" }}>
          {isArray ? `[${totalCount}]` : `{${totalCount}}`}
        </span>
        <button
          type="button"
          onClick={(e) => void copyPath(e)}
          className="ml-auto shrink-0 rounded p-1 opacity-0 hover:bg-[var(--bg-elevated)] group-hover:opacity-100 [@media(hover:none)]:opacity-75 sm:p-0.5"
          title={`复制路径 ${path}`}
        >
          {copied ? <Check size={10} style={{ color: "var(--ok)" }} /> : <Copy size={10} />}
        </button>
      </div>
      {open && (
        <div>
          {entries.map(([k, v]) => (
            <JsonNode
              key={k}
              name={isArray ? `[${k}]` : k}
              path={isArray ? `${path}[${k}]` : `${path}.${k}`}
              value={v}
              depth={depth + 1}
              filter={filter}
            />
          ))}
          {totalCount > 500 && (
            <div
              className="mono px-2 py-0.5 text-[10px]"
              style={{ paddingLeft: `${(depth + 1) * 14 + 6}px`, color: "var(--warn)" }}
            >
              ...已截断（共 {totalCount} 项，前 500 项显示）
            </div>
          )}
        </div>
      )}
    </div>
  );
};

export const JsonTreeViewer: React.FC<{ content: string }> = ({ content }) => {
  const [filter, setFilter] = useState("");
  const parsed = useMemo(() => {
    try {
      return { ok: true as const, data: JSON.parse(content) as unknown };
    } catch (err) {
      return { ok: false as const, error: err instanceof Error ? err.message : String(err) };
    }
  }, [content]);

  if (!parsed.ok) {
    return (
      <div className="rounded border p-3 text-xs" style={{ borderColor: "var(--danger)", color: "var(--danger)" }}>
        JSON 解析失败：{parsed.error}
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col gap-2">
      <input
        value={filter}
        onChange={(e) => setFilter(e.target.value)}
        placeholder="按字段名或值过滤 JSON 树..."
        className="rounded border px-2 py-1 text-xs"
        style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
      />
      <div
        className="min-h-0 flex-1 overflow-auto rounded border p-2"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-code)" }}
      >
        <JsonNode name="$" path="$" value={parsed.data} depth={0} filter={filter.trim().toLowerCase()} />
      </div>
    </div>
  );
};
