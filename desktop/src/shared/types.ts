export type DesktopProfileKind = "local" | "ssh" | "direct";

export type DesktopShortcutAction =
  | { type: "close-tab" }
  | { type: "new-tab" }
  | { type: "switch-tab"; index: number }
  | { type: "focus-session"; sessionId: string };

export interface PraxisDesktopBridge {
  readonly isDesktop: true;
  readonly platform: "darwin" | "linux" | "win32" | string;
  readonly profileId: string;
  readonly profileName: string;
  readonly profileKind: DesktopProfileKind;
  openHub(): Promise<void>;
  closeWindow(): Promise<void>;
  setBadgeCount(count: number): void;
  notify(payload: { title: string; body: string; sessionId?: string }): void;
  pickDirectory(): Promise<string | null>;
  revealInFolder(path: string): Promise<{ ok: boolean; error?: string }>;
  openInEditor(path: string): Promise<{ ok: boolean; error?: string }>;
  onAction(listener: (action: DesktopShortcutAction) => void): () => void;
}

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

export interface HubErrorBanner {
  profileId?: string;
  message: string;
  stderr?: string;
}

export interface HubState {
  platform: string;
  profiles: ConnectionProfile[];
  sshHosts: SshHostEntry[];
  safeStorageAvailable: boolean;
  safeStorageWarning?: string;
  lastError?: HubErrorBanner;
}

export interface PraxisHubBridge {
  getState(): Promise<HubState>;
  saveProfile(
    input: ProfileInput,
  ): Promise<{ ok: boolean; profile?: ConnectionProfile; error?: string }>;
  deleteProfile(id: string): Promise<{ ok: boolean; error?: string }>;
  connectProfile(id: string): Promise<HubConnectResult>;
  quickConnectLocal(workspace?: string): Promise<HubConnectResult>;
  refreshSshHosts(): Promise<SshHostEntry[]>;
  pickDirectory(): Promise<string | null>;
  pickBinary(): Promise<string | null>;
}
