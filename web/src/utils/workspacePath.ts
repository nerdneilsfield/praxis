export interface ResolvedFileTarget {
  path: string;
  line: number | null;
}

function safeDecodeUri(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

function normalizeSlashes(raw: string): string {
  return raw.replace(/\\/g, "/");
}

function stripFileScheme(raw: string): string {
  if (/^file:\/\/localhost\//i.test(raw)) {
    const rest = raw.slice("file://localhost".length);
    return rest.startsWith("/~/") ? rest.slice(1) : rest;
  }
  if (/^file:\/\//i.test(raw)) {
    const rest = raw.slice("file://".length);
    return rest.startsWith("/~/") ? rest.slice(1) : rest;
  }
  return raw;
}

export function isDrivePath(path: string): boolean {
  return /^[a-z]:[\\/]/i.test(path);
}

function normalizeAbsolutePath(absPath: string): string {
  const drive = isDrivePath(absPath) ? absPath.slice(0, 2).toUpperCase() : "";
  const parts = normalizeSlashes(absPath.slice(drive.length)).split("/");
  const out: string[] = [];
  for (const p of parts) {
    if (!p || p === ".") continue;
    if (p === "..") out.pop();
    else out.push(p);
  }
  return `${drive}/${out.join("/")}`;
}

/**
 * Normalize a file path (relative, `~/...`, workspace-prefixed absolute, or `file://` URL)
 * against `workspace` and optional `baseDir` (for relative links inside a file).
 *
 * - Relative paths resolve against `baseDir` without adding a leading `/`.
 * - Absolute paths inside `workspace` are converted to workspace-relative paths.
 * - External drive, `/` and `~/` paths keep their prefix so callers can pass them as read-only paths.
 */
export function normalizeWorkspacePath(
  raw: string,
  workspace?: string,
  baseDir = "",
  decodeUri = false,
): string {
  let s = raw.trim();
  if (!s) return "";
  const hasFileScheme = /^file:\/\//i.test(s);
  if (hasFileScheme) {
    s = stripFileScheme(s);
  }
  if (decodeUri || hasFileScheme) {
    s = safeDecodeUri(s);
  }
  s = normalizeSlashes(s);
  if (hasFileScheme && /^\/[a-z]:\//i.test(s)) s = s.slice(1);

  if (s === "~" || s.startsWith("~/")) {
    const parts = s.slice(1).split("/");
    const out: string[] = [];
    for (const p of parts) {
      if (!p || p === ".") continue;
      if (p === "..") {
        if (out.length > 0 && out[out.length - 1] !== "..") out.pop();
        else out.push("..");
      } else {
        out.push(p);
      }
    }
    return out.length > 0 ? `~/${out.join("/")}` : "~";
  }

  if (s.startsWith("/") || isDrivePath(s)) {
    const abs = normalizeAbsolutePath(s);
    const ws = workspace ? normalizeAbsolutePath(workspace).replace(/\/+$/, "") : "";
    if (workspace && abs.startsWith(`${ws}/`)) {
      return abs.slice(ws.length + 1);
    }
    return abs;
  }

  const joined = baseDir ? `${normalizeSlashes(baseDir)}/${s}` : s;
  if (baseDir.startsWith("/") || baseDir.startsWith("~/") || isDrivePath(baseDir)) {
    return normalizeWorkspacePath(joined, workspace);
  }
  const parts = joined.split("/");
  const out: string[] = [];
  for (const p of parts) {
    if (!p || p === ".") continue;
    if (p === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") out.pop();
      else out.push("..");
    } else {
      out.push(p);
    }
  }
  return out.join("/");
}

export function isRasterImagePath(path: string): boolean {
  return /\.(png|jpe?g|gif|webp|bmp|ico|avif)$/i.test(path);
}
export function isSvgPath(path: string): boolean {
  return /\.svg$/i.test(path);
}

export function isExternalWorkspacePath(path: string): boolean {
  const p = path.trim();
  return isDrivePath(p) || p.startsWith("/") || p === "~" || p.startsWith("~/") || p === ".." || p.startsWith("../");
}

/**
 * Parse a Markdown link href or `/open` argument into `{ path, line }`.
 * Supports surrounding quotes, `file:///...`, `#L12`, `#L12-L20`, and `:12` suffixes.
 */
export function parseWorkspaceLinkTarget(
  raw: string,
  workspace?: string,
  baseDir = "",
  decodeUri = false,
): ResolvedFileTarget {
  let trimmed = raw.trim();
  let line: number | null = null;

  // Handle quoted `/open "path with spaces":42` form.
  if (trimmed.startsWith('"') || trimmed.startsWith("'")) {
    const quote = trimmed[0];
    const endQuote = trimmed.indexOf(quote, 1);
    if (endQuote > 1) {
      const quoted = trimmed.slice(1, endQuote);
      const after = trimmed.slice(endQuote + 1).trim();
      const lineMatch = /^:(\d+)(?::\d+)?$/.exec(after);
      if (lineMatch) {
        line = Number(lineMatch[1]);
        trimmed = quoted;
      } else if (!after) {
        trimmed = quoted;
      }
    }
  }

  // Extract `#L12`, `#L12-L34`, `#L12C5`, or `#12` before stripping hash/query.
  const hashIdx = trimmed.indexOf("#");
  if (hashIdx >= 0) {
    const hash = trimmed.slice(hashIdx + 1);
    const m = /^L?(\d+)(?:C\d+)?(?:-L?\d+(?:C\d+)?)?$/i.exec(hash);
    if (m && line === null) line = Number(m[1]);
    trimmed = trimmed.slice(0, hashIdx);
  }
  const queryIdx = trimmed.indexOf("?");
  if (queryIdx >= 0) {
    trimmed = trimmed.slice(0, queryIdx);
  }

  // Extract trailing `:line` (or `:line:col`) if no line was found yet.
  if (line === null) {
    const m = /^(.+?):(\d+)(?::\d+)?$/.exec(trimmed);
    if (m) {
      trimmed = m[1];
      line = Number(m[2]);
    }
  }

  return {
    path: normalizeWorkspacePath(trimmed, workspace, baseDir, decodeUri),
    line,
  };
}
