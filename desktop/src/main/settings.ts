import fs from "node:fs";
import path from "node:path";
import type { DesktopSettings } from "../shared/types";

export const DEFAULT_DESKTOP_SETTINGS: DesktopSettings = {
  autoConnectLastProfile: false,
  minimizeToTrayOnClose: true,
  globalShortcut: "CommandOrControl+Shift+P",
  preferredEditor: "auto",
  preferredTerminal: "auto",
  preventSleepWhenBusy: true,
  openAtLogin: false,
  idleHibernateMinutes: 30,
};

export interface WindowBounds {
  x?: number;
  y?: number;
  width: number;
  height: number;
  maximized?: boolean;
}

interface StoredSettingsFile {
  version: 1;
  settings: DesktopSettings;
  windowBounds: Record<string, WindowBounds>;
}

const MAX_STRING_SETTING_LENGTH = 128;
const MAX_IDLE_HIBERNATE_MINUTES = 1440;
const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;

export class SettingsStore {
  private readonly filePath: string;
  private cachedFile: StoredSettingsFile | null = null;
  private cachedStat: { mtimeMs: number; size: number } | null = null;

  constructor(storageDir: string) {
    this.filePath = path.join(storageDir, "settings.json");
  }

  getSettings(): DesktopSettings {
    return { ...this.readFile().settings };
  }

  updateSettings(patch: Partial<DesktopSettings>): DesktopSettings {
    if (!patch || typeof patch !== "object" || Array.isArray(patch)) {
      throw new Error("无效的设置更新参数");
    }

    const data = this.readFile();
    const next: DesktopSettings = { ...data.settings };

    if (patch.autoConnectLastProfile !== undefined) {
      next.autoConnectLastProfile = assertBoolean(
        patch.autoConnectLastProfile,
        "autoConnectLastProfile",
      );
    }
    if (patch.minimizeToTrayOnClose !== undefined) {
      next.minimizeToTrayOnClose = assertBoolean(
        patch.minimizeToTrayOnClose,
        "minimizeToTrayOnClose",
      );
    }
    if (patch.preventSleepWhenBusy !== undefined) {
      next.preventSleepWhenBusy = assertBoolean(
        patch.preventSleepWhenBusy,
        "preventSleepWhenBusy",
      );
    }
    if (patch.openAtLogin !== undefined) {
      next.openAtLogin = assertBoolean(patch.openAtLogin, "openAtLogin");
    }
    if (patch.globalShortcut !== undefined) {
      next.globalShortcut = normalizeSettingString(
        patch.globalShortcut,
        "globalShortcut",
        true,
      );
    }
    if (patch.preferredEditor !== undefined) {
      next.preferredEditor = normalizeSettingString(
        patch.preferredEditor,
        "preferredEditor",
        false,
      );
    }
    if (patch.preferredTerminal !== undefined) {
      next.preferredTerminal = normalizeSettingString(
        patch.preferredTerminal,
        "preferredTerminal",
        false,
      );
    }
    if (patch.idleHibernateMinutes !== undefined) {
      next.idleHibernateMinutes = normalizeIdleHibernateMinutes(
        patch.idleHibernateMinutes,
      );
    }

    const nextData: StoredSettingsFile = {
      version: 1,
      settings: next,
      windowBounds: { ...data.windowBounds },
    };
    this.writeFile(nextData);
    return { ...next };
  }

  getWindowBounds(key: string): WindowBounds | undefined {
    const trimmedKey = key.trim();
    if (!trimmedKey) return undefined;
    const bounds = this.readFile().windowBounds[trimmedKey];
    return bounds ? { ...bounds } : undefined;
  }

  saveWindowBounds(key: string, bounds: WindowBounds): void {
    const trimmedKey = key.trim();
    if (!trimmedKey) {
      throw new Error("窗口位置键不能为空");
    }
    const normalized = validateWindowBounds(bounds);
    const data = this.readFile();
    const nextData: StoredSettingsFile = {
      version: 1,
      settings: { ...data.settings },
      windowBounds: {
        ...data.windowBounds,
        [trimmedKey]: normalized,
      },
    };
    this.writeFile(nextData);
  }

  private readFile(): StoredSettingsFile {
    let stat: fs.Stats;
    try {
      stat = fs.statSync(this.filePath);
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") {
        this.cachedFile = null;
        this.cachedStat = null;
        return defaultStoredFile();
      }
      throw err;
    }

    if (
      this.cachedFile &&
      this.cachedStat &&
      stat.mtimeMs === this.cachedStat.mtimeMs &&
      stat.size === this.cachedStat.size
    ) {
      return this.cachedFile;
    }

    let raw: string;
    try {
      raw = fs.readFileSync(this.filePath, "utf8");
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") {
        this.cachedFile = null;
        this.cachedStat = null;
        return defaultStoredFile();
      }
      throw err;
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch (err) {
      if (err instanceof SyntaxError) {
        this.backupCorruptFile();
        this.cachedFile = null;
        this.cachedStat = null;
        return defaultStoredFile();
      }
      throw err;
    }

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      this.backupCorruptFile();
      this.cachedFile = null;
      this.cachedStat = null;
      return defaultStoredFile();
    }

    const record = parsed as Record<string, unknown>;
    const settings = sanitizeSettings(record.settings);
    const windowBounds: Record<string, WindowBounds> = {};
    if (
      record.windowBounds &&
      typeof record.windowBounds === "object" &&
      !Array.isArray(record.windowBounds)
    ) {
      for (const [k, val] of Object.entries(record.windowBounds)) {
        if (!k.trim()) continue;
        const sanitized = sanitizeWindowBounds(val);
        if (sanitized) {
          windowBounds[k] = sanitized;
        }
      }
    }

    const data: StoredSettingsFile = {
      version: 1,
      settings,
      windowBounds,
    };
    this.cachedFile = data;
    this.cachedStat = { mtimeMs: stat.mtimeMs, size: stat.size };
    return data;
  }

  private backupCorruptFile(): void {
    try {
      fs.renameSync(this.filePath, `${this.filePath}.corrupt-${Date.now()}`);
    } catch {
      // Best-effort backup; ignore rename errors so recovery can proceed.
    }
  }

  private writeFile(data: StoredSettingsFile): void {
    const dir = path.dirname(this.filePath);
    fs.mkdirSync(dir, { recursive: true });
    const tmpPath = `${this.filePath}.tmp-${process.pid}-${Date.now()}`;
    fs.writeFileSync(tmpPath, JSON.stringify(data, null, 2), {
      encoding: "utf8",
      mode: 0o600,
    });
    fs.renameSync(tmpPath, this.filePath);
    const stat = fs.statSync(this.filePath);
    this.cachedFile = data;
    this.cachedStat = { mtimeMs: stat.mtimeMs, size: stat.size };
  }
}

function defaultStoredFile(): StoredSettingsFile {
  return {
    version: 1,
    settings: { ...DEFAULT_DESKTOP_SETTINGS },
    windowBounds: {},
  };
}

function assertBoolean(value: unknown, field: string): boolean {
  if (typeof value !== "boolean") {
    throw new Error(`${field} 必须为布尔值`);
  }
  return value;
}

function normalizeIdleHibernateMinutes(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new Error("idleHibernateMinutes 必须为有限数字");
  }
  return Math.min(
    MAX_IDLE_HIBERNATE_MINUTES,
    Math.max(0, Math.round(value)),
  );
}

function normalizeSettingString(
  value: unknown,
  field: string,
  allowEmpty: boolean,
): string {
  if (typeof value !== "string") {
    throw new Error(`${field} 必须为字符串`);
  }
  const trimmed = value.trim();
  if (!allowEmpty && trimmed.length === 0) {
    throw new Error(`${field} 不能为空`);
  }
  if (trimmed.length > MAX_STRING_SETTING_LENGTH) {
    throw new Error(`${field} 长度不能超过 ${MAX_STRING_SETTING_LENGTH} 个字符`);
  }
  if (CONTROL_CHAR_RE.test(trimmed)) {
    throw new Error(`${field} 不能包含控制字符`);
  }
  return trimmed;
}

function validateWindowBounds(bounds: WindowBounds): WindowBounds {
  if (!bounds || typeof bounds !== "object" || Array.isArray(bounds)) {
    throw new Error("无效的窗口位置数据");
  }
  if (
    typeof bounds.width !== "number" ||
    !Number.isFinite(bounds.width) ||
    bounds.width <= 0 ||
    typeof bounds.height !== "number" ||
    !Number.isFinite(bounds.height) ||
    bounds.height <= 0
  ) {
    throw new Error("窗口宽高必须为正数");
  }
  const normalized: WindowBounds = {
    width: Math.round(bounds.width),
    height: Math.round(bounds.height),
  };
  if (bounds.x !== undefined) {
    if (typeof bounds.x !== "number" || !Number.isFinite(bounds.x)) {
      throw new Error("窗口 x 坐标必须为有限数字");
    }
    normalized.x = Math.round(bounds.x);
  }
  if (bounds.y !== undefined) {
    if (typeof bounds.y !== "number" || !Number.isFinite(bounds.y)) {
      throw new Error("窗口 y 坐标必须为有限数字");
    }
    normalized.y = Math.round(bounds.y);
  }
  if (bounds.maximized !== undefined) {
    if (typeof bounds.maximized !== "boolean") {
      throw new Error("maximized 必须为布尔值");
    }
    normalized.maximized = bounds.maximized;
  }
  return normalized;
}

function sanitizeSettings(raw: unknown): DesktopSettings {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { ...DEFAULT_DESKTOP_SETTINGS };
  }
  const r = raw as Record<string, unknown>;
  return {
    autoConnectLastProfile:
      typeof r.autoConnectLastProfile === "boolean"
        ? r.autoConnectLastProfile
        : DEFAULT_DESKTOP_SETTINGS.autoConnectLastProfile,
    minimizeToTrayOnClose:
      typeof r.minimizeToTrayOnClose === "boolean"
        ? r.minimizeToTrayOnClose
        : DEFAULT_DESKTOP_SETTINGS.minimizeToTrayOnClose,
    globalShortcut: sanitizeStringField(
      r.globalShortcut,
      DEFAULT_DESKTOP_SETTINGS.globalShortcut,
      true,
    ),
    preferredEditor: sanitizeStringField(
      r.preferredEditor,
      DEFAULT_DESKTOP_SETTINGS.preferredEditor,
      false,
    ),
    preferredTerminal: sanitizeStringField(
      r.preferredTerminal,
      DEFAULT_DESKTOP_SETTINGS.preferredTerminal,
      false,
    ),
    preventSleepWhenBusy:
      typeof r.preventSleepWhenBusy === "boolean"
        ? r.preventSleepWhenBusy
        : DEFAULT_DESKTOP_SETTINGS.preventSleepWhenBusy,
    openAtLogin:
      typeof r.openAtLogin === "boolean"
        ? r.openAtLogin
        : DEFAULT_DESKTOP_SETTINGS.openAtLogin,
    idleHibernateMinutes:
      typeof r.idleHibernateMinutes === "number" &&
      Number.isFinite(r.idleHibernateMinutes)
        ? Math.min(
            MAX_IDLE_HIBERNATE_MINUTES,
            Math.max(0, Math.round(r.idleHibernateMinutes)),
          )
        : DEFAULT_DESKTOP_SETTINGS.idleHibernateMinutes,
  };
}

function sanitizeStringField(
  raw: unknown,
  fallback: string,
  allowEmpty: boolean,
): string {
  if (typeof raw !== "string") return fallback;
  const trimmed = raw.trim();
  if (!allowEmpty && trimmed.length === 0) return fallback;
  if (trimmed.length > MAX_STRING_SETTING_LENGTH || CONTROL_CHAR_RE.test(trimmed)) {
    return fallback;
  }
  return trimmed;
}

function sanitizeWindowBounds(raw: unknown): WindowBounds | undefined {
  try {
    return validateWindowBounds(raw as WindowBounds);
  } catch {
    return undefined;
  }
}
