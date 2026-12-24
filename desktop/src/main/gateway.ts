import { spawn, type ChildProcessByStdio } from "node:child_process";
import crypto from "node:crypto";
import type { Readable, Writable } from "node:stream";
import type {
  ConnectionProfile,
  DesktopGatewayState,
  DesktopGatewayStatus,
} from "../shared/types";

export const GATEWAY_READY_TIMEOUT_MS = 20_000;
export const GATEWAY_STOP_TIMEOUT_MS = 2_000;
const STDERR_TAIL_MAX_BYTES = 4096;
const LOG_BUFFER_MAX_BYTES = 64 * 1024;
const DEFAULT_HEALTH_TIMEOUT_MS = 3_000;

export const STRIPPED_GATEWAY_ENV_VARS = [
  "PRAXIS_REMOTE",
  "PRAXIS_WEB_TOKEN",
  "PRAXIS_WEB_NO_AUTH",
  "PRAXIS_WEB_UNSAFE_NO_AUTH",
  "PRAXIS_WEB_TRUST_PROXY",
  "PRAXIS_WEB_TRUST_PROXIES",
  "PRAXIS_WEB_TRUST_CLIENT",
  "PRAXIS_WEB_TRUST_CLIENTS",
  "PRAXIS_LOG_STDOUT",
] as const;

export interface GatewayReadyPayload {
  url: string;
  pair_code?: string | null;
  port?: number;
}

export interface GatewayUnexpectedExitInfo {
  code: number | null;
  signal: NodeJS.Signals | null;
  stderr: string;
}

export interface GatewayStartOptions {
  timeoutMs?: number;
  onUnexpectedExit?: (info: GatewayUnexpectedExitInfo) => void;
}

export class GatewayStartError extends Error {
  readonly stderr: string;

  constructor(message: string, stderr = "") {
    super(message);
    this.name = "GatewayStartError";
    this.stderr = stderr;
  }
}

export function buildGatewayArgs(profile: ConnectionProfile): string[] {
  const port = profile.preferredPort ?? 39100;
  const webArgs = [
    "web",
    "--bind",
    `127.0.0.1:${port}`,
    "--fallback-ephemeral",
    "--no-qr",
    "--ready-json",
    "--exit-on-stdin-eof",
  ];
  const workspaceArgs = profile.workspace ? ["--workspace", profile.workspace] : [];

  if (profile.kind === "local") {
    return [...workspaceArgs, ...webArgs];
  }
  if (profile.kind === "ssh") {
    if (!profile.sshHost) {
      throw new Error("SSH 连接缺少 sshHost");
    }
    return ["--remote", profile.sshHost, ...workspaceArgs, ...webArgs];
  }
  throw new Error(`Profile 类型 ${profile.kind} 不使用托管网关子进程`);
}

/** Generate a short-lived link for the browser's separate cookie jar. */
export async function browserGatewayUrl(origin: string, target: string, token: string): Promise<string> {
  const url = new URL(target);
  if (url.origin !== origin) return target;
  const res = await fetch(new URL("/api/auth/pair-code", origin), {
    method: "POST",
    headers: { Authorization: `Bearer ${token}` },
    redirect: "error",
    signal: AbortSignal.timeout(8000),
  });
  if (!res.ok) throw new Error(`获取网关配对码失败 (HTTP ${res.status})`);
  const { code, no_auth } = await res.json() as { code?: string; no_auth?: boolean };
  if (no_auth) return target;
  if (!code) throw new Error("网关未返回配对码");
  const link = new URL("/", origin);
  link.searchParams.set("pair", code);
  url.searchParams.delete("pair");
  if (url.href !== link.origin + "/") link.searchParams.set("desktop_target", url.href);
  return link.href;
}

export function buildGatewayEnv(
  baseEnv: NodeJS.ProcessEnv = process.env,
  token: string = crypto.randomBytes(32).toString("hex"),
): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...baseEnv };
  for (const key of STRIPPED_GATEWAY_ENV_VARS) {
    delete env[key];
  }
  env.PRAXIS_WEB_TOKEN = token;
  return env;
}

function appendRingBuffer(
  current: Buffer,
  addition: Buffer,
  maxBytes: number,
): Buffer {
  const combined = Buffer.concat([current, addition]);
  return combined.length > maxBytes
    ? combined.subarray(combined.length - maxBytes)
    : combined;
}

export function formatGatewayExitMessage(
  code: number | null,
  signal: NodeJS.Signals | null,
  stderr: string,
  platform: NodeJS.Platform = process.platform,
): string {
  const base = `praxis 网关提前退出 (code=${code ?? "null"}, signal=${signal ?? "null"})`;
  if (platform === "darwin" && /no route to host/i.test(stderr)) {
    return `${base}。若终端可正常 SSH 但桌面端报 No route to host，通常是 macOS 拦截了本地网络访问：请在「系统设置 → 隐私与安全性 → 本地网络」开启 Praxis Desktop（如已开启请关闭重开），或从终端启动应用。`;
  }
  return base;
}

export class ManagedGateway {
  private child: ChildProcessByStdio<Writable, Readable, Readable> | null = null;
  private stopPromise: Promise<void> | null = null;
  private stopping = false;
  private stderrTail: Buffer = Buffer.alloc(0);
  private logBuffer: Buffer = Buffer.alloc(0);
  private _pid: number | undefined;
  private _lastUrl: string | null = null;
  private _webToken: string | null = null;
  private state: DesktopGatewayState = "stopped";
  private exitCode: number | null | undefined;
  private signal: NodeJS.Signals | null | undefined;
  private statusMessage: string | undefined;
  private updatedAt = Date.now();

  get pid(): number | undefined {
    return this._pid;
  }

  get lastUrl(): string | null {
    return this._lastUrl;
  }

  getWebToken(): string | null {
    return this._webToken;
  }

  isRunning(): boolean {
    return Boolean(
      this.child &&
        !this.stopping &&
        this.child.exitCode === null &&
        this.child.signalCode === null &&
        this.state === "running",
    );
  }

  getStatus(profileId: string): DesktopGatewayStatus {
    return {
      state: this.state,
      profileId,
      pid: this._pid,
      exitCode: this.exitCode,
      signal: this.signal,
      message: this.statusMessage,
      updatedAt: this.updatedAt,
    };
  }

  getLogs(): string {
    return this.logBuffer.toString("utf8").trim();
  }

  getStderrTail(): string {
    return this.stderrTail.toString("utf8").trim();
  }

  async start(
    profile: ConnectionProfile,
    binaryPath: string,
    options?: number | GatewayStartOptions,
  ): Promise<GatewayReadyPayload> {
    const resolvedOpts: GatewayStartOptions =
      typeof options === "number" ? { timeoutMs: options } : (options ?? {});
    const timeoutMs = resolvedOpts.timeoutMs ?? GATEWAY_READY_TIMEOUT_MS;

    if (this.child || this.stopPromise) {
      await this.stop();
    }

    const args = buildGatewayArgs(profile);
    const webToken = crypto.randomBytes(32).toString("hex");
    const env = buildGatewayEnv(process.env, webToken);

    this.stopping = false;
    this.stderrTail = Buffer.alloc(0);
    this.logBuffer = Buffer.alloc(0);
    this._lastUrl = null;
    this._webToken = webToken;
    this.exitCode = undefined;
    this.signal = undefined;
    this.statusMessage = undefined;
    this.state = "starting";
    this.updatedAt = Date.now();

    const child = spawn(binaryPath, args, {
      env,
      windowsHide: true,
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.child = child;
    this._pid = child.pid;

    const appendLog = (stream: "stdout" | "stderr", chunk: Buffer) => {
      const text = chunk.toString("utf8");
      const prefix = `[${new Date().toISOString()}] [${stream}] `;
      const formatted = text.endsWith("\n")
        ? `${prefix}${text}`
        : `${prefix}${text}\n`;
      this.logBuffer = appendRingBuffer(
        this.logBuffer,
        Buffer.from(formatted, "utf8"),
        LOG_BUFFER_MAX_BYTES,
      );
    };

    child.stderr.on("data", (chunk: Buffer) => {
      this.stderrTail = appendRingBuffer(
        this.stderrTail,
        chunk,
        STDERR_TAIL_MAX_BYTES,
      );
      appendLog("stderr", chunk);
    });

    return await new Promise<GatewayReadyPayload>((resolve, reject) => {
      let settled = false;
      let stdoutRemainder = "";

      const finish = (fn: () => void) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        child.removeListener("error", onStartError);
        fn();
      };

      const onStartError = (err: Error) => {
        const stderr = this.getStderrTail();
        if (this.child === child) {
          this.child = null;
          this._pid = undefined;
          this._lastUrl = null;
          this._webToken = null;
          this.state = "crashed";
          this.statusMessage = err.message;
          this.updatedAt = Date.now();
        }
        finish(() =>
          reject(
            new GatewayStartError(
              `启动 praxis 网关失败: ${err.message}`,
              stderr,
            ),
          ),
        );
      };

      const onExit = (code: number | null, signal: NodeJS.Signals | null) => {
        const stderr = this.getStderrTail();
        const isCurrent = this.child === child;
        if (isCurrent) {
          this.child = null;
          this._pid = undefined;
          this._lastUrl = null;
          this._webToken = null;
        }

        if (!settled) {
          const message = formatGatewayExitMessage(code, signal, stderr);
          if (isCurrent) {
            this.state = this.stopping ? "stopped" : "crashed";
            this.exitCode = code;
            this.signal = signal;
            this.statusMessage = message;
            this.updatedAt = Date.now();
          }
          finish(() => reject(new GatewayStartError(message, stderr)));
          return;
        }

        if (isCurrent && !this.stopping) {
          this.state = "crashed";
          this.exitCode = code;
          this.signal = signal;
          this.statusMessage = `praxis 网关意外退出 (code=${code ?? "null"}, signal=${signal ?? "null"})`;
          this.updatedAt = Date.now();
          resolvedOpts.onUnexpectedExit?.({ code, signal, stderr });
        }
      };

      const timer = setTimeout(() => {
        const stderr = this.getStderrTail();
        void this.stop();
        finish(() =>
          reject(
            new GatewayStartError(
              `等待 praxis 网关就绪超时 (${Math.round(timeoutMs / 1000)}s)`,
              stderr,
            ),
          ),
        );
      }, timeoutMs);

      child.once("error", onStartError);
      child.once("exit", onExit);

      child.stdout.on("data", (chunk: Buffer) => {
        appendLog("stdout", chunk);
        if (settled) return;

        stdoutRemainder += chunk.toString("utf8");
        const lines = stdoutRemainder.split(/\r?\n/);
        stdoutRemainder = lines.pop() ?? "";

        for (const line of lines) {
          const trimmed = line.trim();
          if (!trimmed) continue;
          try {
            const parsed = JSON.parse(trimmed) as Partial<GatewayReadyPayload>;
            if (typeof parsed.url === "string" && parsed.url.length > 0) {
              this._lastUrl = parsed.url;
              this.state = "running";
              this.updatedAt = Date.now();
              finish(() =>
                resolve({
                  url: parsed.url as string,
                  pair_code: parsed.pair_code ?? null,
                  port: parsed.port,
                }),
              );
              return;
            }
          } catch {
            // Ignore non-JSON log lines on stdout while waiting for ready JSON.
          }
        }
      });
    });
  }

  async checkHealth(timeoutMs = DEFAULT_HEALTH_TIMEOUT_MS): Promise<boolean> {
    if (!this.isRunning() || !this._lastUrl) {
      return false;
    }
    try {
      const origin = new URL(this._lastUrl).origin;
      const response = await fetch(`${origin}/api/auth/status`, {
        signal: AbortSignal.timeout(timeoutMs),
      });
      return response.status >= 200 && response.status < 500;
    } catch {
      return false;
    }
  }

  stop(): Promise<void> {
    if (this.stopPromise) {
      return this.stopPromise;
    }

    this.stopping = true;
    const child = this.child;
    this.child = null;
    this._pid = undefined;
    this._lastUrl = null;
    this._webToken = null;
    this.state = "stopped";
    this.statusMessage = undefined;
    this.updatedAt = Date.now();

    if (!child || child.exitCode !== null || child.signalCode !== null) {
      return Promise.resolve();
    }

    this.stopPromise = new Promise<void>((resolve) => {
      let done = false;
      const cleanup = () => {
        if (done) return;
        done = true;
        clearTimeout(killTimer);
        child.removeListener("exit", cleanup);
        child.removeListener("close", cleanup);
        resolve();
      };

      const killTimer = setTimeout(() => {
        try {
          child.kill();
        } catch {
          // Process already exited.
        }
        cleanup();
      }, GATEWAY_STOP_TIMEOUT_MS);

      child.once("exit", cleanup);
      child.once("close", cleanup);

      try {
        child.stdin.end();
      } catch {
        try {
          child.kill();
        } catch {
          // Process already exited.
        }
        cleanup();
      }
    }).finally(() => {
      this.stopPromise = null;
    });

    return this.stopPromise;
  }
}
