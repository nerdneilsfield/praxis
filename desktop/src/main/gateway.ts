import { spawn, type ChildProcessByStdio } from "node:child_process";
import crypto from "node:crypto";
import readline from "node:readline";
import type { Readable, Writable } from "node:stream";
import type { ConnectionProfile } from "../shared/types";

export const GATEWAY_READY_TIMEOUT_MS = 20_000;
export const GATEWAY_STOP_TIMEOUT_MS = 2_000;
const STDERR_TAIL_MAX_BYTES = 4096;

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

export class ManagedGateway {
  private child: ChildProcessByStdio<Writable, Readable, Readable> | null = null;
  private stopPromise: Promise<void> | null = null;
  private stderrTail = Buffer.alloc(0);

  async start(
    profile: ConnectionProfile,
    binaryPath: string,
    timeoutMs = GATEWAY_READY_TIMEOUT_MS,
  ): Promise<GatewayReadyPayload> {
    if (this.child || this.stopPromise) {
      await this.stop();
    }

    const args = buildGatewayArgs(profile);
    const env = buildGatewayEnv();

    this.stderrTail = Buffer.alloc(0);

    const child = spawn(binaryPath, args, {
      env,
      windowsHide: true,
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.child = child;

    child.stderr.on("data", (chunk: Buffer) => {
      const combined = Buffer.concat([this.stderrTail, chunk]);
      this.stderrTail =
        combined.length > STDERR_TAIL_MAX_BYTES
          ? combined.subarray(combined.length - STDERR_TAIL_MAX_BYTES)
          : combined;
    });

    return await new Promise<GatewayReadyPayload>((resolve, reject) => {
      let settled = false;
      const rl = readline.createInterface({ input: child.stdout, crlfDelay: Infinity });

      const finish = (fn: () => void) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        rl.close();
        child.removeListener("error", onError);
        child.removeListener("exit", onExit);
        fn();
      };

      const onError = (err: Error) => {
        const stderr = this.getStderrTail();
        if (this.child === child) {
          this.child = null;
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
        if (this.child === child) {
          this.child = null;
        }
        finish(() =>
          reject(
            new GatewayStartError(
              `praxis 网关提前退出 (code=${code ?? "null"}, signal=${signal ?? "null"})`,
              stderr,
            ),
          ),
        );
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

      child.once("error", onError);
      child.once("exit", onExit);

      rl.on("line", (line) => {
        const trimmed = line.trim();
        if (!trimmed) return;
        try {
          const parsed = JSON.parse(trimmed) as Partial<GatewayReadyPayload>;
          if (typeof parsed.url === "string" && parsed.url.length > 0) {
            finish(() =>
              resolve({
                url: parsed.url as string,
                pair_code: parsed.pair_code ?? null,
                port: parsed.port,
              }),
            );
          }
        } catch {
          // Ignore non-JSON log lines on stdout while waiting for ready JSON.
        }
      });
    });
  }

  getStderrTail(): string {
    return this.stderrTail.toString("utf8").trim();
  }

  stop(): Promise<void> {
    if (this.stopPromise) {
      return this.stopPromise;
    }

    const child = this.child;
    if (!child) {
      return Promise.resolve();
    }
    this.child = null;

    if (child.exitCode !== null || child.signalCode !== null) {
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
