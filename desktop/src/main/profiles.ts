import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import type {
  ConnectionProfile,
  DesktopProfileKind,
  ProfileInput,
} from "../shared/types";

export const PORT_MIN = 39100;
export const PORT_MAX = 39999;

export interface SafeStorageLike {
  isEncryptionAvailable(): boolean;
  encryptString(plainText: string): Buffer;
  decryptString(encrypted: Buffer): string;
  getSelectedStorageBackend?: () => string;
}

export interface ProfileStoreOptions {
  storageDir: string;
  platform?: NodeJS.Platform;
  safeStorage?: SafeStorageLike;
}

interface StoredFileShape {
  version: 1;
  profiles: ConnectionProfile[];
  encryptedTokens: Record<string, string>;
}

export function assertPlatformSupportsKind(
  kind: DesktopProfileKind,
  platform: NodeJS.Platform,
): void {
  if (kind === "local" && platform === "win32") {
    throw new Error(
      "Windows 不支持本机（local）连接，请改用 SSH（WSL2 需启用 sshd）或直接 URL 连接",
    );
  }
}

export function validateSshHost(raw: string | undefined): string {
  const host = (raw ?? "").trim();
  if (!host) {
    throw new Error("请填写 SSH 主机名或 ~/.ssh/config 别名");
  }
  if (/[\s\x00-\x1f\x7f]/.test(host)) {
    throw new Error("SSH 主机名不能包含空白、换行或控制字符");
  }
  if (host.startsWith("-")) {
    throw new Error("SSH 主机名不能以 '-' 开头");
  }
  return host;
}

export function validateDirectUrl(raw: string | undefined): string {
  const value = (raw ?? "").trim();
  if (!value) {
    throw new Error("请填写服务器 URL");
  }
  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    throw new Error("URL 格式无效，请输入完整的 http:// 或 https:// 地址");
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error("仅允许 http:// 或 https:// 协议");
  }
  if (parsed.username !== "" || parsed.password !== "") {
    throw new Error("禁止在 URL 中内嵌用户名或密码，请使用下方的 Token 字段");
  }
  const normalized = parsed.toString();
  if (parsed.pathname === "/" && !parsed.search && !parsed.hash) {
    return normalized.replace(/\/$/, "");
  }
  return normalized;
}

export function checkSafeStorage(
  safeStorage: SafeStorageLike | undefined,
  platform: NodeJS.Platform,
): { ok: boolean; reason?: string } {
  if (!safeStorage) {
    return {
      ok: false,
      reason: "系统安全存储未就绪，请留空 Token 并在连接后通过 Web 登录页输入",
    };
  }
  if (platform === "linux") {
    const backend = safeStorage.getSelectedStorageBackend?.();
    if (backend === "basic_text") {
      return {
        ok: false,
        reason:
          "Linux 当前仅提供 basic_text 明文存储后端，已拒绝落盘保存 Token；请配置系统密钥环或直接在 Web 登录页登录",
      };
    }
  }
  if (!safeStorage.isEncryptionAvailable()) {
    return {
      ok: false,
      reason: "当前系统密钥环加密不可用，已拒绝保存 Token；请在 Web 登录页直接登录",
    };
  }
  return { ok: true };
}

export function allocatePreferredPort(
  existing: readonly ConnectionProfile[],
  currentPort?: number,
): number {
  const used = new Set<number>();
  for (const p of existing) {
    if (
      typeof p.preferredPort === "number" &&
      p.preferredPort >= PORT_MIN &&
      p.preferredPort <= PORT_MAX
    ) {
      used.add(p.preferredPort);
    }
  }
  if (
    typeof currentPort === "number" &&
    Number.isInteger(currentPort) &&
    currentPort >= PORT_MIN &&
    currentPort <= PORT_MAX &&
    !used.has(currentPort)
  ) {
    return currentPort;
  }
  for (let port = PORT_MIN; port <= PORT_MAX; port++) {
    if (!used.has(port)) {
      return port;
    }
  }
  return PORT_MIN;
}

export class ProfileStore {
  private readonly filePath: string;
  private readonly platform: NodeJS.Platform;
  private readonly safeStorage?: SafeStorageLike;

  constructor(options: ProfileStoreOptions) {
    this.filePath = path.join(options.storageDir, "profiles.json");
    this.platform = options.platform ?? process.platform;
    this.safeStorage = options.safeStorage;
  }

  getSafeStorageStatus(): { available: boolean; warning?: string } {
    const status = checkSafeStorage(this.safeStorage, this.platform);
    return {
      available: status.ok,
      warning: status.reason,
    };
  }

  listProfiles(): ConnectionProfile[] {
    const data = this.readFile();
    return data.profiles
      .filter((p) => !(this.platform === "win32" && p.kind === "local"))
      .map((p) => ({
        ...p,
        hasStoredToken: Boolean(data.encryptedTokens[p.id]),
      }))
      .sort((a, b) => (b.lastUsedAt ?? b.createdAt) - (a.lastUsedAt ?? a.createdAt));
  }

  getProfileForConnect(id: string): ConnectionProfile {
    const data = this.readFile();
    const profile = data.profiles.find((p) => p.id === id);
    if (!profile) {
      throw new Error("未找到指定的连接配置");
    }
    assertPlatformSupportsKind(profile.kind, this.platform);

    if (
      (profile.kind === "local" || profile.kind === "ssh") &&
      (typeof profile.preferredPort !== "number" ||
        profile.preferredPort < PORT_MIN ||
        profile.preferredPort > PORT_MAX)
    ) {
      const others = data.profiles.filter((p) => p.id !== profile.id);
      profile.preferredPort = allocatePreferredPort(others);
      this.writeFile(data);
    }

    if (profile.kind === "ssh") {
      profile.sshHost = validateSshHost(profile.sshHost);
    } else if (profile.kind === "direct") {
      profile.url = validateDirectUrl(profile.url);
    }

    return {
      ...profile,
      hasStoredToken: Boolean(data.encryptedTokens[profile.id]),
    };
  }

  saveProfile(input: ProfileInput): ConnectionProfile {
    assertPlatformSupportsKind(input.kind, this.platform);

    const data = this.readFile();
    const existing = input.id
      ? data.profiles.find((p) => p.id === input.id)
      : undefined;
    if (input.id && !existing) {
      throw new Error("要更新的连接配置不存在");
    }

    const others = data.profiles.filter((p) => p.id !== existing?.id);
    const id = existing?.id ?? crypto.randomUUID();
    const now = Date.now();
    const workspace = normalizeOptional(input.workspace);
    const binaryPath = normalizeOptional(input.binaryPath);

    let sshHost: string | undefined;
    let url: string | undefined;
    let preferredPort: number | undefined;
    let defaultName = "Praxis";

    if (input.kind === "local") {
      preferredPort = allocatePreferredPort(others, existing?.preferredPort);
      defaultName = workspace ? path.basename(workspace) || "本机" : "本机";
    } else if (input.kind === "ssh") {
      sshHost = validateSshHost(input.sshHost);
      preferredPort = allocatePreferredPort(others, existing?.preferredPort);
      defaultName = sshHost;
    } else {
      url = validateDirectUrl(input.url);
      defaultName = new URL(url).host;
    }

    const name = normalizeOptional(input.name) ?? defaultName;

    if (input.kind === "direct") {
      const trimmedToken = input.token?.trim();
      if (trimmedToken) {
        const storageStatus = checkSafeStorage(this.safeStorage, this.platform);
        if (!storageStatus.ok || !this.safeStorage) {
          throw new Error(storageStatus.reason ?? "无法加密存储 Token");
        }
        const cipher = this.safeStorage.encryptString(trimmedToken);
        data.encryptedTokens[id] = cipher.toString("base64");
      } else if (input.clearToken) {
        delete data.encryptedTokens[id];
      }
    } else {
      delete data.encryptedTokens[id];
    }

    const saved: ConnectionProfile = {
      id,
      name,
      kind: input.kind,
      workspace,
      binaryPath: input.kind === "direct" ? undefined : binaryPath,
      preferredPort,
      sshHost,
      url,
      createdAt: existing?.createdAt ?? now,
      lastUsedAt: existing?.lastUsedAt,
    };

    if (existing) {
      const idx = data.profiles.findIndex((p) => p.id === id);
      data.profiles[idx] = saved;
    } else {
      data.profiles.push(saved);
    }

    this.writeFile(data);
    return {
      ...saved,
      hasStoredToken: Boolean(data.encryptedTokens[id]),
    };
  }

  ensureQuickLocalProfile(workspace?: string): ConnectionProfile {
    assertPlatformSupportsKind("local", this.platform);
    const normalizedWs = normalizeOptional(workspace);
    const data = this.readFile();
    const match = data.profiles.find(
      (p) => p.kind === "local" && normalizeOptional(p.workspace) === normalizedWs,
    );
    if (match) {
      return this.getProfileForConnect(match.id);
    }
    const label = normalizedWs
      ? `本机 (${path.basename(normalizedWs) || normalizedWs})`
      : "本机 Praxis";
    return this.saveProfile({
      name: label,
      kind: "local",
      workspace: normalizedWs,
    });
  }

  deleteProfile(id: string): boolean {
    const data = this.readFile();
    const before = data.profiles.length;
    data.profiles = data.profiles.filter((p) => p.id !== id);
    delete data.encryptedTokens[id];
    if (data.profiles.length === before) {
      return false;
    }
    this.writeFile(data);
    return true;
  }

  touchProfile(id: string): void {
    const data = this.readFile();
    const found = data.profiles.find((p) => p.id === id);
    if (!found) return;
    found.lastUsedAt = Date.now();
    this.writeFile(data);
  }

  getDecryptedToken(id: string): string | null {
    const data = this.readFile();
    const encoded = data.encryptedTokens[id];
    if (!encoded) return null;

    const storageStatus = checkSafeStorage(this.safeStorage, this.platform);
    if (!storageStatus.ok || !this.safeStorage) {
      return null;
    }
    try {
      const buf = Buffer.from(encoded, "base64");
      const token = this.safeStorage.decryptString(buf);
      return token.trim() ? token : null;
    } catch {
      return null;
    }
  }

  private readFile(): StoredFileShape {
    let raw: string;
    try {
      raw = fs.readFileSync(this.filePath, "utf8");
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") {
        return emptyStoredFile();
      }
      throw err;
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch (err) {
      if (err instanceof SyntaxError) {
        this.backupCorruptFile();
        return emptyStoredFile();
      }
      throw err;
    }

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      this.backupCorruptFile();
      return emptyStoredFile();
    }

    const record = parsed as Record<string, unknown>;
    const profiles = Array.isArray(record.profiles)
      ? record.profiles.filter(isValidStoredProfile)
      : [];

    const encryptedTokens: Record<string, string> = {};
    if (
      record.encryptedTokens &&
      typeof record.encryptedTokens === "object" &&
      !Array.isArray(record.encryptedTokens)
    ) {
      for (const [key, val] of Object.entries(record.encryptedTokens)) {
        if (typeof val === "string") {
          encryptedTokens[key] = val;
        }
      }
    }

    return {
      version: 1,
      profiles,
      encryptedTokens,
    };
  }

  private backupCorruptFile(): void {
    try {
      fs.renameSync(this.filePath, `${this.filePath}.corrupt-${Date.now()}`);
    } catch {
      // Best-effort backup; ignore rename errors so recovery can proceed.
    }
  }

  private writeFile(data: StoredFileShape): void {
    const dir = path.dirname(this.filePath);
    fs.mkdirSync(dir, { recursive: true });
    const tmpPath = `${this.filePath}.tmp-${process.pid}-${Date.now()}`;
    fs.writeFileSync(tmpPath, JSON.stringify(data, null, 2), {
      encoding: "utf8",
      mode: 0o600,
    });
    fs.renameSync(tmpPath, this.filePath);
  }
}

function emptyStoredFile(): StoredFileShape {
  return { version: 1, profiles: [], encryptedTokens: {} };
}

function isValidStoredProfile(entry: unknown): entry is ConnectionProfile {
  if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
    return false;
  }
  const candidate = entry as Partial<ConnectionProfile>;
  const hasValidId =
    typeof candidate.id === "string" && candidate.id.trim().length > 0;
  const hasValidKind =
    candidate.kind === "local" ||
    candidate.kind === "ssh" ||
    candidate.kind === "direct";
  return hasValidId && hasValidKind;
}

function normalizeOptional(value: string | undefined): string | undefined {
  const trimmed = value?.trim();
  return trimmed ? trimmed : undefined;
}
