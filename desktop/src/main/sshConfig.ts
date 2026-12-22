import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { SshHostEntry } from "../shared/types";

const WILDCARD_RE = /[*?!]/;

export function parseSshConfig(content: string): SshHostEntry[] {
  const entries = new Map<string, SshHostEntry>();
  let activeAliases: string[] = [];
  let inMatchBlock = false;

  for (const rawLine of content.split(/\r?\n/)) {
    const stripped = stripComment(rawLine).trim();
    if (!stripped) continue;

    const match = stripped.match(/^([A-Za-z][A-Za-z0-9]*)(?:\s*=\s*|\s+)(.+)$/);
    if (!match) continue;

    const keyword = match[1].toLowerCase();
    const rest = match[2].trim();

    if (keyword === "match") {
      inMatchBlock = true;
      activeAliases = [];
      continue;
    }

    if (keyword === "host") {
      inMatchBlock = false;
      const patterns = rest.split(/\s+/).filter(Boolean);
      activeAliases = [];
      for (const pattern of patterns) {
        if (WILDCARD_RE.test(pattern)) continue;
        if (/[\s\x00-\x1f\x7f]/.test(pattern)) continue;
        activeAliases.push(pattern);
        if (!entries.has(pattern)) {
          entries.set(pattern, { alias: pattern });
        }
      }
      continue;
    }

    if (inMatchBlock || activeAliases.length === 0) continue;

    if (keyword === "hostname") {
      for (const alias of activeAliases) {
        const entry = entries.get(alias);
        if (entry && !entry.hostName) entry.hostName = rest;
      }
    } else if (keyword === "user") {
      for (const alias of activeAliases) {
        const entry = entries.get(alias);
        if (entry && !entry.user) entry.user = rest;
      }
    } else if (keyword === "port") {
      for (const alias of activeAliases) {
        const entry = entries.get(alias);
        if (entry && !entry.port) entry.port = rest;
      }
    }
  }

  return Array.from(entries.values());
}

export function readSshConfig(
  configPath = path.join(os.homedir(), ".ssh", "config"),
): SshHostEntry[] {
  try {
    const content = fs.readFileSync(configPath, "utf8");
    return parseSshConfig(content);
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === "ENOENT") {
      return [];
    }
    return [];
  }
}

function stripComment(line: string): string {
  let inQuotes = false;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (ch === '"') {
      inQuotes = !inQuotes;
    } else if (ch === "#" && !inQuotes) {
      return line.slice(0, i);
    }
  }
  return line;
}
