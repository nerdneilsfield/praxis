import React, { useEffect, useMemo, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  File,
  FileAudio,
  FileCode2,
  FileImage,
  FileJson,
  FileSpreadsheet,
  FileText,
  Folder,
  FolderOpen,
  Globe,
  Search,
  X,
} from "lucide-react";
import { fileDrag } from "../../utils/fileDrag";

export interface FileTreeProps {
  workspace: string;
  files: string[];
  activePath: string | null;
  dirtyPaths: Set<string>;
  gitStatusMap: Record<string, string>;
  filter: string;
  onFilterChange: (next: string) => void;
  revealFolder?: { path: string; nonce: number } | null;
  onSelectFile: (path: string) => void;
  loading?: boolean;
  placeholder?: string;
}

interface TreeNode {
  name: string;
  path: string;
  kind: "dir" | "file";
  children: TreeNode[];
  hasModified: boolean;
  hasDirty: boolean;
}

interface FlatRow {
  node: TreeNode;
  depth: number;
  expanded: boolean;
}

const MAX_VISIBLE_ROWS = 2000;

function ancestorDirs(relPath: string): string[] {
  const clean = relPath.replace(/^\/+|\/+$/g, "");
  if (!clean) return [];
  const parts = clean.split("/");
  const out: string[] = [];
  for (let i = 0; i < parts.length - 1; i++) {
    out.push(parts.slice(0, i + 1).join("/"));
  }
  return out;
}

function buildTree(
  files: string[],
  gitStatusMap: Record<string, string>,
  dirtyPaths: Set<string>,
): TreeNode[] {
  const rootChildren: TreeNode[] = [];
  const dirMap = new Map<string, TreeNode>();
  const seenFiles = new Set<string>();

  const ensureDir = (dirPath: string): TreeNode => {
    const existing = dirMap.get(dirPath);
    if (existing) return existing;
    const idx = dirPath.lastIndexOf("/");
    const name = idx >= 0 ? dirPath.slice(idx + 1) : dirPath;
    const node: TreeNode = {
      name,
      path: dirPath,
      kind: "dir",
      children: [],
      hasModified: false,
      hasDirty: false,
    };
    dirMap.set(dirPath, node);
    if (idx >= 0) {
      const parent = ensureDir(dirPath.slice(0, idx));
      parent.children.push(node);
    } else {
      rootChildren.push(node);
    }
    return node;
  };

  for (const raw of files) {
    const clean = raw.replace(/^\/+/, "");
    if (!clean) continue;
    if (clean.endsWith("/")) {
      ensureDir(clean.slice(0, -1));
      continue;
    }
    if (seenFiles.has(clean)) continue;
    seenFiles.add(clean);

    const idx = clean.lastIndexOf("/");
    const name = idx >= 0 ? clean.slice(idx + 1) : clean;
    const isMod = Boolean(gitStatusMap[clean]);
    const isDirty = dirtyPaths.has(clean);
    const fileNode: TreeNode = {
      name,
      path: clean,
      kind: "file",
      children: [],
      hasModified: isMod,
      hasDirty: isDirty,
    };

    if (idx >= 0) {
      const parent = ensureDir(clean.slice(0, idx));
      parent.children.push(fileNode);
    } else {
      rootChildren.push(fileNode);
    }
  }

  const sortAndPropagate = (nodes: TreeNode[]): { mod: boolean; dirty: boolean } => {
    nodes.sort((a, b) => {
      if (a.kind !== b.kind) return a.kind === "dir" ? -1 : 1;
      return a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
    });
    let anyMod = false;
    let anyDirty = false;
    for (const node of nodes) {
      if (node.kind === "dir") {
        const sub = sortAndPropagate(node.children);
        node.hasModified = sub.mod;
        node.hasDirty = sub.dirty;
      }
      if (node.hasModified) anyMod = true;
      if (node.hasDirty) anyDirty = true;
    }
    return { mod: anyMod, dirty: anyDirty };
  };

  sortAndPropagate(rootChildren);
  return rootChildren;
}

function filterTree(nodes: TreeNode[], queryLower: string): TreeNode[] {
  const out: TreeNode[] = [];
  for (const node of nodes) {
    if (node.kind === "file") {
      if (node.path.toLowerCase().includes(queryLower)) {
        out.push(node);
      }
    } else {
      const matchingChildren = filterTree(node.children, queryLower);
      if (matchingChildren.length > 0) {
        out.push({
          ...node,
          children: matchingChildren,
        });
      }
    }
  }
  return out;
}

function fileIcon(path: string, isActive: boolean): React.ReactNode {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  const activeColor = "var(--signal)";

  if (["md", "markdown", "mdx"].includes(ext)) {
    return <FileText size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--accent)" }} />;
  }
  if (["json", "yaml", "yml", "toml"].includes(ext)) {
    return <FileJson size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--warn)" }} />;
  }
  if (["csv", "tsv"].includes(ext)) {
    return <FileSpreadsheet size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--ok)" }} />;
  }
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "ico"].includes(ext)) {
    return <FileImage size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--user-bar)" }} />;
  }
  if (["html", "htm"].includes(ext)) {
    return <Globe size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--signal)" }} />;
  }
  if (ext === "pdf") {
    return <FileText size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--danger)" }} />;
  }
  if (["mp3", "wav", "ogg", "m4a", "flac"].includes(ext)) {
    return <FileAudio size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--user-bar)" }} />;
  }
  if (
    [
      "rs",
      "ts",
      "tsx",
      "js",
      "jsx",
      "mjs",
      "cjs",
      "py",
      "go",
      "c",
      "cc",
      "cpp",
      "h",
      "hpp",
      "java",
      "kt",
      "swift",
      "rb",
      "sh",
      "zsh",
      "bash",
      "css",
      "scss",
      "sql",
      "xml",
    ].includes(ext)
  ) {
    return <FileCode2 size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--text-secondary)" }} />;
  }
  return <File size={12} className="shrink-0" style={{ color: isActive ? activeColor : "var(--text-muted)" }} />;
}

function gitBadgeMeta(code: string): { label: string; color: string; title: string } {
  const c = code.trim().toUpperCase().slice(0, 1);
  switch (c) {
    case "M":
      return { label: "M", color: "var(--warn)", title: "Git: 已修改 (Modified)" };
    case "A":
      return { label: "A", color: "var(--ok)", title: "Git: 新增 (Added)" };
    case "D":
      return { label: "D", color: "var(--danger)", title: "Git: 已删除 (Deleted)" };
    case "R":
      return { label: "R", color: "var(--accent)", title: "Git: 已重命名 (Renamed)" };
    case "?":
      return { label: "?", color: "var(--ok)", title: "Git: 未跟踪 (Untracked)" };
    default:
      return { label: c || "M", color: "var(--warn)", title: `Git: ${code}` };
  }
}

export const FileTree: React.FC<FileTreeProps> = ({
  workspace,
  files,
  activePath,
  dirtyPaths,
  gitStatusMap,
  filter,
  onFilterChange,
  revealFolder,
  onSelectFile,
  loading = false,
  placeholder = "过滤工作区文件...",
}) => {
  const [expandedDirs, setExpandedDirs] = useState<Set<string>>(() => {
    const initial = new Set<string>();
    if (activePath) {
      for (const dir of ancestorDirs(activePath)) initial.add(dir);
    }
    return initial;
  });

  // Auto-expand ancestors of activePath whenever activePath changes
  useEffect(() => {
    if (!activePath) return;
    const dirs = ancestorDirs(activePath);
    if (dirs.length === 0) return;
    setExpandedDirs((prev) => {
      let changed = false;
      const next = new Set(prev);
      for (const d of dirs) {
        if (!next.has(d)) {
          next.add(d);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [activePath]);

  // Honor explicit folder reveal requests (e.g. from clickable breadcrumbs)
  useEffect(() => {
    if (!revealFolder?.path) return;
    const target = revealFolder.path.replace(/^\/+|\/+$/g, "");
    if (!target) return;
    const toOpen = [...ancestorDirs(target), target];
    setExpandedDirs((prev) => {
      let changed = false;
      const next = new Set(prev);
      for (const d of toOpen) {
        if (!next.has(d)) {
          next.add(d);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [revealFolder?.nonce]);

  const fullTree = useMemo(
    () => buildTree(files, gitStatusMap, dirtyPaths),
    [files, gitStatusMap, dirtyPaths],
  );

  const trimmedQuery = filter.trim().toLowerCase();
  const displayTree = useMemo(
    () => (trimmedQuery ? filterTree(fullTree, trimmedQuery) : fullTree),
    [fullTree, trimmedQuery],
  );

  const { rows, truncatedCount } = useMemo(() => {
    const out: FlatRow[] = [];
    let totalVisible = 0;

    const walk = (nodes: TreeNode[], depth: number) => {
      for (const node of nodes) {
        totalVisible++;
        const isExpanded = node.kind === "dir" && (Boolean(trimmedQuery) || expandedDirs.has(node.path));
        if (out.length < MAX_VISIBLE_ROWS) {
          out.push({ node, depth, expanded: isExpanded });
        }
        if (node.kind === "dir" && isExpanded) {
          walk(node.children, depth + 1);
        }
      }
    };

    walk(displayTree, 0);
    return {
      rows: out,
      truncatedCount: Math.max(0, totalVisible - out.length),
    };
  }, [displayTree, expandedDirs, trimmedQuery]);

  const toggleDir = (dirPath: string) => {
    setExpandedDirs((prev) => {
      const next = new Set(prev);
      if (next.has(dirPath)) next.delete(dirPath);
      else next.add(dirPath);
      return next;
    });
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* Instant filter bar */}
      <div className="relative mb-2 shrink-0">
        <Search
          size={13}
          className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
          style={{ color: "var(--text-muted)" }}
        />
        <input
          type="search"
          value={filter}
          onChange={(e) => onFilterChange(e.target.value)}
          placeholder={placeholder}
          className="w-full rounded border py-1.5 pl-8 pr-7 text-xs"
          style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
        />
        {filter && (
          <button
            type="button"
            onClick={() => onFilterChange("")}
            className="absolute right-1.5 top-1/2 -translate-y-1/2 rounded p-0.5 hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-muted)" }}
            title="清除过滤"
            aria-label="清除过滤"
          >
            <X size={12} />
          </button>
        )}
      </div>

      {/* Tree rows */}
      <div className="min-h-0 flex-1 overflow-y-auto pr-0.5">
        {loading && files.length === 0 ? (
          <div className="px-2 py-4 text-center text-[11px]" style={{ color: "var(--text-muted)" }}>
            加载工作区文件树...
          </div>
        ) : rows.length === 0 ? (
          <div className="px-2 py-4 text-center text-[11px]" style={{ color: "var(--text-muted)" }}>
            {trimmedQuery ? "未找到匹配的文件" : "工作区暂无文件"}
          </div>
        ) : (
          <div className="space-y-px">
            {rows.map(({ node, depth, expanded }) => {
              const isActive = node.kind === "file" && node.path === activePath;
              const isDirty = node.kind === "file" && dirtyPaths.has(node.path);
              const gitCode = node.kind === "file" ? gitStatusMap[node.path] : undefined;
              const badge = gitCode ? gitBadgeMeta(gitCode) : null;

              return (
                <button
                  key={`${node.kind}:${node.path}`}
                  type="button"
                  onClick={() => {
                    if (node.kind === "dir") toggleDir(node.path);
                    else onSelectFile(node.path);
                  }}
                  {...(node.kind === "file" && fileDrag(workspace, node.path))}
                  title={isDirty ? `${node.path} · 拖出已保存的版本，不包含未保存的修改` : node.path}
                  className="group relative flex w-full items-center gap-1 rounded px-1.5 py-2 text-left text-[11px] hover:bg-[var(--bg-hover)] sm:py-1"
                  style={{
                    paddingLeft: `${depth * 13 + 6}px`,
                    background: isActive ? "var(--bg-active)" : "transparent",
                    color: isActive
                      ? "var(--text-primary)"
                      : node.kind === "dir"
                        ? "var(--text-secondary)"
                        : "var(--text-secondary)",
                    fontWeight: isActive ? 500 : undefined,
                  }}
                >
                  {/* Vertical indent guides */}
                  {depth > 0 &&
                    Array.from({ length: depth }, (_, lvl) => (
                      <span
                        key={lvl}
                        aria-hidden="true"
                        className="pointer-events-none absolute bottom-0 top-0 w-px"
                        style={{
                          left: `${lvl * 13 + 11}px`,
                          background: "var(--border-subtle)",
                          opacity: 0.65,
                        }}
                      />
                    ))}

                  {node.kind === "dir" ? (
                    <>
                      <span className="inline-flex w-3 shrink-0 items-center justify-center" style={{ color: "var(--text-muted)" }}>
                        {expanded ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
                      </span>
                      {expanded ? (
                        <FolderOpen size={12} className="shrink-0" style={{ color: "var(--accent)" }} />
                      ) : (
                        <Folder size={12} className="shrink-0" style={{ color: "var(--text-muted)" }} />
                      )}
                      <span className="mono min-w-0 flex-1 truncate">{node.name}</span>
                      {(node.hasModified || node.hasDirty) && (
                        <span
                          className="ml-1 inline-block h-1.5 w-1.5 shrink-0 rounded-full"
                          style={{ background: node.hasDirty ? "var(--signal)" : "var(--warn)" }}
                          title={node.hasDirty ? "包含未保存修改" : "包含 Git 变更文件"}
                        />
                      )}
                    </>
                  ) : (
                    <>
                      <span className="inline-block w-3 shrink-0" />
                      {fileIcon(node.path, isActive)}
                      <span className="mono min-w-0 flex-1 truncate">{node.name}</span>
                      {isDirty && (
                        <span
                          className="ml-1 inline-block h-1.5 w-1.5 shrink-0 rounded-full"
                          style={{ background: "var(--signal)" }}
                          title="未保存修改"
                        />
                      )}
                      {badge && (
                        <span
                          className="mono ml-1 shrink-0 text-[10px] font-semibold leading-none"
                          style={{ color: badge.color }}
                          title={badge.title}
                        >
                          {badge.label}
                        </span>
                      )}
                    </>
                  )}
                </button>
              );
            })}
            {truncatedCount > 0 && (
              <div
                className="px-2 py-1.5 text-center text-[10px]"
                style={{ color: "var(--text-muted)" }}
              >
                另有 {truncatedCount} 项已折叠隐藏，请使用上方过滤框精确定位
              </div>
            )}
          </div>
        )}
      </div>

      {/* Subtle footer count */}
      {files.length > 0 && (
        <div
          className="mt-1.5 flex shrink-0 items-center justify-between border-t pt-1 text-[10px]"
          style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
        >
          <span className="tabular">{files.length} 个文件</span>
          {Object.keys(gitStatusMap).length > 0 && (
            <span className="tabular" style={{ color: "var(--warn)" }}>
              {Object.keys(gitStatusMap).length} 变更
            </span>
          )}
        </div>
      )}
    </div>
  );
};

export default FileTree;
