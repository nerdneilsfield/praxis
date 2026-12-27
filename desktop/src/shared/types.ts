import type {
  DesktopDetectedTool,
  DesktopProfileKind,
  DesktopSettings,
  DesktopSettingsPayload,
} from "./bridge";

export * from "./bridge";

export interface ConnectionProfile {
  id: string;
  name: string;
  kind: DesktopProfileKind;
  workspace?: string;
  binaryPath?: string;
  preferredPort?: number;
  sshHost?: string;
  url?: string;
  hasStoredToken?: boolean;
  createdAt: number;
  lastUsedAt?: number;
}

export interface ProfileInput {
  id?: string;
  name: string;
  kind: DesktopProfileKind;
  workspace?: string;
  binaryPath?: string;
  sshHost?: string;
  url?: string;
  token?: string;
  clearToken?: boolean;
}

export interface SshHostEntry {
  alias: string;
  hostName?: string;
  user?: string;
  port?: string;
}

export interface HubConnectResult {
  ok: boolean;
  error?: string;
  stderr?: string;
}

export interface HubConnectOptions {
  newWindow?: boolean;
  /// Lay the newly focused host beside the previously focused host window.
  sideBySide?: boolean;
}

export interface HubRelayInviteInput {
  /// Hosted invite link (fragment carries the one-time invite).
  url: string;
  name?: string;
  /// Saved Relay profile whose persistent isolated partition receives the pair.
  profileId: string;
}

export interface HubErrorBanner {
  profileId?: string;
  message: string;
  stderr?: string;
}

export interface HubState {
  platform: string;
  profiles: ConnectionProfile[];
  activeProfileIds: string[];
  hibernatedProfileIds?: string[];
  profileMemoryMb?: Record<string, number>;
  sshHosts: SshHostEntry[];
  safeStorageAvailable: boolean;
  safeStorageWarning?: string;
  settings: DesktopSettings;
  editors: DesktopDetectedTool[];
  terminals: DesktopDetectedTool[];
  lastError?: HubErrorBanner;
}

export interface PraxisHubBridge {
  getState(): Promise<HubState>;
  saveProfile(
    input: ProfileInput,
  ): Promise<{ ok: boolean; profile?: ConnectionProfile; error?: string }>;
  deleteProfile(id: string): Promise<{ ok: boolean; error?: string }>;
  connectProfile(
    id: string,
    opts?: HubConnectOptions,
  ): Promise<HubConnectResult>;
  quickConnectLocal(
    workspace?: string,
    opts?: HubConnectOptions,
  ): Promise<HubConnectResult>;
  focusProfileWindow(id: string): Promise<boolean>;
  hibernateProfileWindow(id: string): Promise<{ ok: boolean; error?: string }>;
  refreshSshHosts(): Promise<SshHostEntry[]>;
  pickDirectory(): Promise<string | null>;
  pickBinary(): Promise<string | null>;
  getSettings(): Promise<DesktopSettingsPayload>;
  updateSettings(patch: Partial<DesktopSettings>): Promise<DesktopSettings>;
  openRelayInvite(input: HubRelayInviteInput): Promise<HubConnectResult>;
  tileProfileWindows(leftId?: string, rightId?: string): Promise<boolean>;
}
