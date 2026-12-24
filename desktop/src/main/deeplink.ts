import fs from "node:fs";
import path from "node:path";

export type ParsedDeepLink =
  | { kind: "bots"; profile?: string }
  | { kind: "session"; sessionId: string; profile?: string }
  | { kind: "open"; workspace: string; profile?: string }
  | { kind: "profile"; profile: string };

const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;
const SCRIPT_EXT_RE = /\.(?:[cm]?js|ts)$/i;

function normalizeNonEmptyValue(raw: string | null | undefined): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed || CONTROL_CHAR_RE.test(trimmed)) {
    return null;
  }
  return trimmed;
}

function parseOptionalProfile(searchParams: URLSearchParams): {
  valid: boolean;
  profile?: string;
} {
  if (!searchParams.has("profile")) {
    return { valid: true };
  }
  const raw = searchParams.get("profile");
  if (raw === null) return { valid: true };
  if (CONTROL_CHAR_RE.test(raw)) return { valid: false };
  const trimmed = raw.trim();
  if (!trimmed) return { valid: true };
  return { valid: true, profile: trimmed };
}

export function parseDeepLink(rawUrl: string): ParsedDeepLink | null {
  if (typeof rawUrl !== "string") return null;
  const trimmed = rawUrl.trim();
  if (!trimmed || CONTROL_CHAR_RE.test(trimmed)) {
    return null;
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }

  if (parsed.protocol !== "praxis:") {
    return null;
  }
  if (parsed.username || parsed.password || parsed.port) {
    return null;
  }

  const host = parsed.hostname.toLowerCase();
  const profileParam = parseOptionalProfile(parsed.searchParams);
  if (!profileParam.valid) {
    return null;
  }

  if (host === "bots") {
    if (parsed.pathname && parsed.pathname !== "/") return null;
    return profileParam.profile
      ? { kind: "bots", profile: profileParam.profile }
      : { kind: "bots" };
  }

  if (host === "session") {
    let decodedPath: string;
    try {
      decodedPath = decodeURIComponent(parsed.pathname);
    } catch {
      return null;
    }
    const segment = decodedPath.replace(/^\/+|\/+$/g, "");
    if (!segment || segment.includes("/")) {
      return null;
    }
    const sessionId = normalizeNonEmptyValue(segment);
    if (!sessionId) return null;
    return profileParam.profile
      ? { kind: "session", sessionId, profile: profileParam.profile }
      : { kind: "session", sessionId };
  }

  if (host === "open") {
    const workspace = normalizeNonEmptyValue(
      parsed.searchParams.get("workspace"),
    );
    if (!workspace) return null;
    return profileParam.profile
      ? { kind: "open", workspace, profile: profileParam.profile }
      : { kind: "open", workspace };
  }

  if (host === "profile") {
    let decodedPath: string;
    try {
      decodedPath = decodeURIComponent(parsed.pathname);
    } catch {
      return null;
    }
    const segment = decodedPath.replace(/^\/+|\/+$/g, "");
    if (!segment || segment.includes("/")) {
      return null;
    }
    const profile = normalizeNonEmptyValue(segment);
    if (!profile) return null;
    return { kind: "profile", profile };
  }

  return null;
}

function defaultExistsDir(candidate: string): boolean {
  try {
    return fs.statSync(candidate).isDirectory();
  } catch {
    return false;
  }
}

export function extractLaunchTargets(
  argv: readonly string[],
  cwd = process.cwd(),
  defaultApp = Boolean(process.defaultApp),
): { deepLinks: ParsedDeepLink[]; workspaceDir?: string } {
  const deepLinks: ParsedDeepLink[] = [];
  let workspaceDir: string | undefined;
  let afterDoubleDash = false;

  for (let i = 1; i < argv.length; i++) {
    const arg = argv[i];
    if (typeof arg !== "string") continue;
    const trimmed = arg.trim();
    if (!trimmed) continue;

    if (!afterDoubleDash && trimmed === "--") {
      afterDoubleDash = true;
      continue;
    }

    if (!afterDoubleDash && trimmed.startsWith("-")) {
      continue;
    }

    if (trimmed.toLowerCase().startsWith("praxis://")) {
      const parsed = parseDeepLink(trimmed);
      if (parsed) {
        deepLinks.push(parsed);
      }
      continue;
    }

    // Skip Electron dev script entrypoint (e.g. `electron .` or `electron dist/main/index.js`).
    if (defaultApp && i === 1 && (trimmed === "." || trimmed === "./" || SCRIPT_EXT_RE.test(trimmed))) {
      continue;
    }

    if (!workspaceDir && !CONTROL_CHAR_RE.test(trimmed)) {
      const candidate = path.resolve(cwd, trimmed);
      if (defaultExistsDir(candidate)) workspaceDir = candidate;
    }
  }

  return workspaceDir ? { deepLinks, workspaceDir } : { deepLinks };
}
