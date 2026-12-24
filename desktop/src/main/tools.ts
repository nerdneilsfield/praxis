import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { DesktopDetectedTool } from "../shared/types";
import { validateSshHost } from "./profiles";

function getElectron(): typeof import("electron") {
  // Lazy-load so pure helper functions remain unit-testable under Bun.
  return require("electron") as typeof import("electron");
}

interface EditorSpec {
  id: string;
  name: string;
  bin: string;
  supportsSshRemote: boolean;
  macAppCli?: string;
}

const EDITOR_SPECS: readonly EditorSpec[] = [
  {
    id: "cursor",
    name: "Cursor",
    bin: "cursor",
    supportsSshRemote: true,
    macAppCli: "/Applications/Cursor.app/Contents/Resources/app/bin/cursor",
  },
  {
    id: "code",
    name: "VS Code",
    bin: "code",
    supportsSshRemote: true,
    macAppCli: "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
  },
  {
    id: "windsurf",
    name: "Windsurf",
    bin: "windsurf",
    supportsSshRemote: true,
    macAppCli: "/Applications/Windsurf.app/Contents/Resources/app/bin/windsurf",
  },
  {
    id: "zed",
    name: "Zed",
    bin: "zed",
    supportsSshRemote: true,
    macAppCli: "/Applications/Zed.app/Contents/MacOS/cli",
  },
  {
    id: "subl",
    name: "Sublime Text",
    bin: "subl",
    supportsSshRemote: false,
    macAppCli: "/Applications/Sublime Text.app/Contents/SharedSupport/bin/subl",
  },
];

const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;
const TOOL_DETECT_TTL_MS = 60_000;

interface ToolDetectCacheEntry {
  key: string;
  expiresAt: number;
  tools: DesktopDetectedTool[];
}

let editorsCache: ToolDetectCacheEntry | null = null;
let terminalsCache: ToolDetectCacheEntry | null = null;

export function resolveExternalPath(
  rawPath: string,
  homeDir: string = os.homedir(),
): string {
  const trimmed = rawPath.trim();
  if (trimmed === "~") {
    return path.resolve(homeDir);
  }
  if (trimmed.startsWith("~/") || trimmed.startsWith("~\\")) {
    return path.resolve(homeDir, trimmed.slice(2));
  }
  return path.resolve(trimmed);
}

function isExecutableFile(candidate: string, platform: NodeJS.Platform): boolean {
  try {
    if (!fs.statSync(candidate).isFile()) {
      return false;
    }
    const mode = platform === "win32" ? fs.constants.F_OK : fs.constants.X_OK;
    fs.accessSync(candidate, mode);
    return true;
  } catch {
    return false;
  }
}

function existsPath(candidate: string): boolean {
  try {
    fs.accessSync(candidate, fs.constants.F_OK);
    return true;
  } catch {
    return false;
  }
}

export function findInPath(
  binName: string,
  platform: NodeJS.Platform,
): string | null {
  const rawPath = process.env.PATH ?? "";
  if (!rawPath) return null;
  const dirs = rawPath.split(path.delimiter).filter(Boolean);
  const exts =
    platform === "win32"
      ? [".exe", ".cmd", ".bat"]
      : [""];

  for (const dir of dirs) {
    for (const ext of exts) {
      const candidate = path.join(dir, `${binName}${ext}`);
      if (isExecutableFile(candidate, platform)) {
        return candidate;
      }
    }
  }
  return null;
}

export function detectEditors(
  platform: NodeJS.Platform = process.platform,
): DesktopDetectedTool[] {
  const key = `${platform}\0${process.env.PATH ?? ""}`;
  const now = Date.now();
  if (editorsCache && editorsCache.key === key && now < editorsCache.expiresAt) {
    return editorsCache.tools.map((tool) => ({ ...tool }));
  }

  const tools = EDITOR_SPECS.map((spec) => {
    const inPath = findInPath(spec.bin, platform);
    if (inPath) {
      return {
        id: spec.id,
        name: spec.name,
        command: inPath,
        available: true,
        supportsSshRemote: spec.supportsSshRemote,
      };
    }

    if (
      platform === "darwin" &&
      spec.macAppCli &&
      isExecutableFile(spec.macAppCli, platform)
    ) {
      return {
        id: spec.id,
        name: spec.name,
        command: spec.macAppCli,
        available: true,
        supportsSshRemote: spec.supportsSshRemote,
      };
    }

    return {
      id: spec.id,
      name: spec.name,
      command: spec.bin,
      available: false,
      supportsSshRemote: spec.supportsSshRemote,
    };
  });

  editorsCache = {
    key,
    expiresAt: now + TOOL_DETECT_TTL_MS,
    tools,
  };
  return tools.map((tool) => ({ ...tool }));
}

export function detectTerminals(
  platform: NodeJS.Platform = process.platform,
): DesktopDetectedTool[] {
  const key = `${platform}\0${process.env.PATH ?? ""}`;
  const now = Date.now();
  if (
    terminalsCache &&
    terminalsCache.key === key &&
    now < terminalsCache.expiresAt
  ) {
    return terminalsCache.tools.map((tool) => ({ ...tool }));
  }

  let tools: DesktopDetectedTool[] = [];

  if (platform === "darwin") {
    const ghostty =
      findInPath("ghostty", platform) ??
      (existsPath("/Applications/Ghostty.app") ? "Ghostty" : null);
    const iterm = existsPath("/Applications/iTerm.app") ? "iTerm" : null;
    const warp = existsPath("/Applications/Warp.app") ? "Warp" : null;
    const kitty =
      findInPath("kitty", platform) ??
      (existsPath("/Applications/kitty.app") ? "kitty" : null);

    tools = [
      {
        id: "ghostty",
        name: "Ghostty",
        command: ghostty ?? "ghostty",
        available: Boolean(ghostty),
      },
      {
        id: "iterm",
        name: "iTerm2",
        command: iterm ?? "iTerm",
        available: Boolean(iterm),
      },
      {
        id: "warp",
        name: "Warp",
        command: warp ?? "Warp",
        available: Boolean(warp),
      },
      {
        id: "kitty",
        name: "kitty",
        command: kitty ?? "kitty",
        available: Boolean(kitty),
      },
      {
        id: "terminal",
        name: "Terminal.app",
        command: "Terminal",
        available: true,
      },
    ];
  } else if (platform === "linux") {
    const linuxSpecs = [
      { id: "ghostty", name: "Ghostty", bin: "ghostty" },
      { id: "kitty", name: "kitty", bin: "kitty" },
      { id: "alacritty", name: "Alacritty", bin: "alacritty" },
      { id: "wezterm", name: "WezTerm", bin: "wezterm" },
      { id: "gnome-terminal", name: "GNOME Terminal", bin: "gnome-terminal" },
      { id: "konsole", name: "Konsole", bin: "konsole" },
      {
        id: "x-terminal-emulator",
        name: "System Terminal",
        bin: "x-terminal-emulator",
      },
    ];
    tools = linuxSpecs.map((spec) => {
      const found = findInPath(spec.bin, platform);
      return {
        id: spec.id,
        name: spec.name,
        command: found ?? spec.bin,
        available: Boolean(found),
      };
    });
  } else if (platform === "win32") {
    const wt = findInPath("wt", platform);
    const pwsh =
      findInPath("pwsh", platform) ??
      findInPath("powershell", platform) ??
      "powershell.exe";
    tools = [
      {
        id: "wt",
        name: "Windows Terminal",
        command: wt ?? "wt.exe",
        available: Boolean(wt),
      },
      {
        id: "powershell",
        name: "PowerShell",
        command: pwsh,
        available: true,
      },
    ];
  }

  terminalsCache = {
    key,
    expiresAt: now + TOOL_DETECT_TTL_MS,
    tools,
  };
  return tools.map((tool) => ({ ...tool }));
}

function validateRemotePath(rawPath: string): string {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    throw new Error("远端路径不能为空");
  }
  if (CONTROL_CHAR_RE.test(trimmed)) {
    throw new Error("远端路径不能包含控制字符");
  }
  return trimmed;
}

function formatLineCol(line?: number, column?: number): string {
  if (line === undefined || !Number.isInteger(line) || line <= 0) {
    return "";
  }
  const col =
    column !== undefined && Number.isInteger(column) && column > 0
      ? `:${column}`
      : "";
  return `:${line}${col}`;
}

export function buildEditorInvocation(
  editorId: string,
  command: string,
  targetPath: string,
  opts?: {
    line?: number;
    column?: number;
    sshHost?: string;
    isDirectory?: boolean;
  },
): { command: string; args: string[] } {
  const lineCol = formatLineCol(opts?.line, opts?.column);

  if (opts?.sshHost) {
    const sshHost = validateSshHost(opts.sshHost);
    const remotePath = validateRemotePath(targetPath);
    const uriPath = remotePath.startsWith("/") ? remotePath : `/${remotePath}`;

    if (editorId === "cursor" || editorId === "code" || editorId === "windsurf") {
      if (opts.isDirectory) {
        return {
          command,
          args: ["--folder-uri", `vscode-remote://ssh-remote+${sshHost}${uriPath}`],
        };
      }
      if (lineCol) {
        return {
          command,
          args: ["--remote", `ssh-remote+${sshHost}`, "--goto", `${remotePath}${lineCol}`],
        };
      }
      return {
        command,
        args: ["--remote", `ssh-remote+${sshHost}`, remotePath],
      };
    }

    if (editorId === "zed") {
      const zedLine =
        opts.line !== undefined && Number.isInteger(opts.line) && opts.line > 0
          ? `:${opts.line}`
          : "";
      return {
        command,
        args: [`ssh://${sshHost}${uriPath}${zedLine}`],
      };
    }

    throw new Error(`编辑器 ${editorId} 不支持 Remote-SSH`);
  }

  if (editorId === "cursor" || editorId === "code" || editorId === "windsurf") {
    return {
      command,
      args: lineCol ? ["--goto", `${targetPath}${lineCol}`] : [targetPath],
    };
  }

  if (editorId === "zed" || editorId === "subl") {
    return {
      command,
      args: [lineCol ? `${targetPath}${lineCol}` : targetPath],
    };
  }

  return { command, args: [targetPath] };
}

function defaultSpawnDetached(
  cmd: string,
  args: string[],
  cwd?: string,
  options?: { interactive?: boolean },
): Promise<boolean> {
  return new Promise((resolve) => {
    try {
      const isWin32 = process.platform === "win32";
      const windowsHide = isWin32 && options?.interactive === true ? false : true;

      let spawnCmd = cmd;
      let spawnArgs = args;
      let windowsVerbatimArguments = false;

      if (isWin32 && /\.(cmd|bat)$/i.test(cmd)) {
        const parts = [cmd, ...args];
        for (const part of parts) {
          if (CONTROL_CHAR_RE.test(part) || part.includes('"')) {
            resolve(false);
            return;
          }
        }
        const quotedCommandLine = parts.map((part) => `"${part}"`).join(" ");
        spawnCmd = process.env.ComSpec || "cmd.exe";
        spawnArgs = ["/d", "/s", "/c", `"${quotedCommandLine}"`];
        windowsVerbatimArguments = true;
      }

      const child = spawn(spawnCmd, spawnArgs, {
        cwd,
        detached: true,
        stdio: "ignore",
        windowsHide,
        windowsVerbatimArguments,
      });
      let settled = false;
      const done = (ok: boolean) => {
        if (settled) return;
        settled = true;
        resolve(ok);
      };
      child.once("error", () => done(false));
      child.once("spawn", () => {
        child.unref();
        done(true);
      });
    } catch {
      resolve(false);
    }
  });
}

function prioritizeTool(
  tools: DesktopDetectedTool[],
  preferredId: string | undefined,
): DesktopDetectedTool[] {
  const pref = preferredId?.trim();
  if (!pref || pref === "auto") return tools;
  const idx = tools.findIndex((t) => t.id === pref);
  if (idx <= 0) return tools;
  return [tools[idx]!, ...tools.slice(0, idx), ...tools.slice(idx + 1)];
}

export async function openPathInEditor(
  targetPath: string,
  opts?: {
    line?: number;
    column?: number;
    sshHost?: string;
    preferredEditor?: string;
    isDirectory?: boolean;
    platform?: NodeJS.Platform;
    spawner?: (cmd: string, args: string[]) => Promise<boolean>;
    revealFallback?: (p: string) => void;
  },
): Promise<{ ok: boolean; error?: string }> {
  const trimmed = targetPath.trim();
  if (!trimmed) {
    return { ok: false, error: "路径不能为空" };
  }

  const platform = opts?.platform ?? process.platform;
  const spawner = opts?.spawner ?? ((cmd, args) => defaultSpawnDetached(cmd, args));

  if (opts?.sshHost) {
    let sshHost: string;
    let remotePath: string;
    try {
      sshHost = validateSshHost(opts.sshHost);
      remotePath = validateRemotePath(trimmed);
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }

    const candidates = prioritizeTool(
      detectEditors(platform).filter((e) => e.available && e.supportsSshRemote),
      opts.preferredEditor,
    );
    if (candidates.length === 0) {
      return {
        ok: false,
        error: "未检测到支持 Remote-SSH 的本机编辑器（Cursor / VS Code / Windsurf / Zed）",
      };
    }

    for (const editor of candidates) {
      const inv = buildEditorInvocation(editor.id, editor.command, remotePath, {
        line: opts.line,
        column: opts.column,
        sshHost,
        isDirectory: opts.isDirectory,
      });
      if (await spawner(inv.command, inv.args)) {
        return { ok: true };
      }
    }

    return {
      ok: false,
      error: "启动支持 Remote-SSH 的本机编辑器失败",
    };
  }

  const resolved = resolveExternalPath(trimmed);
  const candidates = prioritizeTool(
    detectEditors(platform).filter((e) => e.available),
    opts?.preferredEditor,
  );

  for (const editor of candidates) {
    const inv = buildEditorInvocation(editor.id, editor.command, resolved, {
      line: opts?.line,
      column: opts?.column,
      isDirectory: opts?.isDirectory,
    });
    if (await spawner(inv.command, inv.args)) {
      return { ok: true };
    }
  }

  // Fallback strictly to revealing in folder — never call shell.openPath.
  const reveal =
    opts?.revealFallback ??
    ((p: string) => {
      getElectron().shell.showItemInFolder(p);
    });
  reveal(resolved);
  return { ok: true };
}

function singleQuotePosix(value: string): string {
  return `'${value.replace(/'/g, "'\\''")}'`;
}

function escapePowershellSingleQuote(value: string): string {
  return value.replace(/'/g, "''");
}

function buildTerminalInvocation(
  terminal: DesktopDetectedTool,
  target: string,
  platform: NodeJS.Platform,
  sshHost?: string,
): { command: string; args: string[]; cwd?: string } | null {
  if (sshHost) {
    const remoteCmd = `cd ${singleQuotePosix(target)} && exec $SHELL -l`;
    const sshShellLine = `ssh -t ${singleQuotePosix(sshHost)} ${singleQuotePosix(remoteCmd)}`;

    if (platform === "darwin") {
      switch (terminal.id) {
        case "ghostty":
          return {
            command: "open",
            args: ["-a", "Ghostty", "--args", "-e", "ssh", "-t", sshHost, remoteCmd],
          };
        case "kitty":
          return {
            command:
              terminal.command === "kitty"
                ? "/Applications/kitty.app/Contents/MacOS/kitty"
                : terminal.command,
            args: ["ssh", "-t", sshHost, remoteCmd],
          };
        case "iterm":
          return {
            command: "osascript",
            args: [
              "-e",
              "on run argv",
              "-e",
              'tell application "iTerm" to create window with default profile command (item 1 of argv)',
              "-e",
              'tell application "iTerm" to activate',
              "-e",
              "end run",
              "--",
              sshShellLine,
            ],
          };
        case "terminal":
          return {
            command: "osascript",
            args: [
              "-e",
              "on run argv",
              "-e",
              'tell application "Terminal"',
              "-e",
              "do script (item 1 of argv)",
              "-e",
              "activate",
              "-e",
              "end tell",
              "-e",
              "end run",
              "--",
              sshShellLine,
            ],
          };
        default:
          return null;
      }
    }

    if (platform === "linux") {
      switch (terminal.id) {
        case "ghostty":
        case "alacritty":
        case "konsole":
        case "x-terminal-emulator":
          return { command: terminal.command, args: ["-e", "ssh", "-t", sshHost, remoteCmd] };
        case "kitty":
          return { command: terminal.command, args: ["ssh", "-t", sshHost, remoteCmd] };
        case "wezterm":
          return {
            command: terminal.command,
            args: ["start", "--", "ssh", "-t", sshHost, remoteCmd],
          };
        case "gnome-terminal":
          return {
            command: terminal.command,
            args: ["--", "ssh", "-t", sshHost, remoteCmd],
          };
        default:
          return null;
      }
    }

    if (platform === "win32") {
      if (terminal.id === "wt") {
        return { command: terminal.command, args: ["ssh", "-t", sshHost, remoteCmd] };
      }
      if (terminal.id === "powershell") {
        return {
          command: terminal.command,
          args: [
            "-NoExit",
            "-Command",
            `& ssh -t '${escapePowershellSingleQuote(sshHost)}' '${escapePowershellSingleQuote(remoteCmd)}'`,
          ],
        };
      }
    }

    return null;
  }

  if (platform === "darwin") {
    switch (terminal.id) {
      case "ghostty":
        return { command: "open", args: ["-a", "Ghostty", target] };
      case "iterm":
        return { command: "open", args: ["-a", "iTerm", target] };
      case "warp":
        return { command: "open", args: ["-a", "Warp", target] };
      case "kitty":
        return terminal.command === "kitty"
          ? { command: "open", args: ["-a", "kitty", "--args", "--directory", target] }
          : { command: terminal.command, args: ["--directory", target] };
      case "terminal":
        return { command: "open", args: ["-a", "Terminal", target] };
      default:
        return null;
    }
  }

  if (platform === "linux") {
    switch (terminal.id) {
      case "ghostty":
        return { command: terminal.command, args: [`--working-directory=${target}`] };
      case "kitty":
        return { command: terminal.command, args: ["--directory", target] };
      case "alacritty":
        return { command: terminal.command, args: ["--working-directory", target] };
      case "wezterm":
        return { command: terminal.command, args: ["start", "--cwd", target] };
      case "gnome-terminal":
        return { command: terminal.command, args: [`--working-directory=${target}`] };
      case "konsole":
        return { command: terminal.command, args: ["--workdir", target] };
      case "x-terminal-emulator":
        return { command: terminal.command, args: [], cwd: target };
      default:
        return null;
    }
  }

  if (platform === "win32") {
    if (terminal.id === "wt") {
      return { command: terminal.command, args: ["-d", target] };
    }
    if (terminal.id === "powershell") {
      return {
        command: terminal.command,
        args: [
          "-NoExit",
          "-Command",
          `Set-Location -LiteralPath '${escapePowershellSingleQuote(target)}'`,
        ],
      };
    }
  }

  return null;
}

export async function openInExternalTerminal(
  targetPath: string,
  opts?: {
    sshHost?: string;
    preferredTerminal?: string;
    platform?: NodeJS.Platform;
  },
): Promise<{ ok: boolean; error?: string }> {
  const trimmed = targetPath.trim();
  if (!trimmed) {
    return { ok: false, error: "路径不能为空" };
  }

  const platform = opts?.platform ?? process.platform;
  let sshHost: string | undefined;
  let resolvedTarget: string;

  if (opts?.sshHost) {
    try {
      sshHost = validateSshHost(opts.sshHost);
      resolvedTarget = validateRemotePath(trimmed);
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  } else {
    resolvedTarget = resolveExternalPath(trimmed);
    try {
      if (fs.statSync(resolvedTarget).isFile()) {
        resolvedTarget = path.dirname(resolvedTarget);
      }
    } catch {
      // Let terminal or spawn handle missing/inaccessible directory.
    }
  }

  const candidates = prioritizeTool(
    detectTerminals(platform).filter((t) => t.available),
    opts?.preferredTerminal,
  );
  if (candidates.length === 0) {
    return { ok: false, error: "未检测到可用的外部终端" };
  }

  for (const terminal of candidates) {
    const inv = buildTerminalInvocation(terminal, resolvedTarget, platform, sshHost);
    if (!inv) continue;
    if (
      await defaultSpawnDetached(inv.command, inv.args, inv.cwd, {
        interactive: true,
      })
    ) {
      return { ok: true };
    }
  }

  return { ok: false, error: "启动外部终端失败" };
}
