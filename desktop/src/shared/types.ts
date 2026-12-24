export type DesktopProfileKind = "local" | "ssh" | "direct";

export type DesktopGatewayState =
  | "running"
  | "starting"
  | "reconnecting"
  | "crashed"
  | "stopped";

export interface DesktopGatewayStatus {
  state: DesktopGatewayState;
  profileId: string;
  pid?: number;
  exitCode?: number | null;
  signal?: string | null;
  message?: string;
  updatedAt: number;
}

export interface DesktopGatewayDiagnostics {
  status: DesktopGatewayStatus;
  logs: string;
}

export interface DesktopDetectedTool {
  id: string;
  name: string;
  command: string;
  available: boolean;
  supportsSshRemote?: boolean;
}

export interface DesktopSettings {
  autoConnectLastProfile: boolean;
  minimizeToTrayOnClose: boolean;
  globalShortcut: string;
  preferredEditor: string;
  preferredTerminal: string;
  preventSleepWhenBusy: boolean;
  openAtLogin: boolean;
  idleHibernateMinutes: number;
}

export interface DesktopSettingsPayload {
  settings: DesktopSettings;
  editors: DesktopDetectedTool[];
  terminals: DesktopDetectedTool[];
}

export interface DesktopOpenOptions {
  line?: number;
  column?: number;
}

export interface DesktopBusySessionSummary {
  id: string;
  title: string;
  busy: boolean;
  waitingDecision: boolean;
}

export interface DesktopBusyState {
  busyCount: number;
  decisionCount: number;
  hasUnsavedEdits?: boolean;
  activeSessions?: DesktopBusySessionSummary[];
}

export interface DesktopProfileSummary {
  id: string;
  name: string;
  kind: DesktopProfileKind;
  sshHost?: string;
  url?: string;
  workspace?: string;
  active: boolean;
  hibernated?: boolean;
  memoryMb?: number;
  busyCount?: number;
}

export interface DesktopRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface DesktopBrowserState {
  visible: boolean;
  url: string;
  title: string;
  loading: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
  errorCount: number;
}

export interface DesktopBrowserConsoleEntry {
  level: "error" | "warn" | "info";
  message: string;
  source?: string;
  line?: number;
  timestamp: number;
}

export interface DesktopClipboardData {
  text: string;
  hasImage: boolean;
  imageDataUrl?: string;
}

export type DesktopShortcutAction =
  | { type: "close-tab" }
  | { type: "open-bots" }
  | { type: "new-tab" }
  | { type: "switch-tab"; index: number }
  | { type: "focus-session"; sessionId: string }
  | { type: "open-workspace"; workspace: string }
  | { type: "gateway-status"; status: DesktopGatewayStatus }
  | { type: "browser-state"; state: DesktopBrowserState };

export interface PraxisDesktopBridge {
  readonly isDesktop: true;
  readonly platform: "darwin" | "linux" | "win32" | string;
  readonly profileId: string;
  readonly profileName: string;
  readonly profileKind: DesktopProfileKind;
  readonly sshHost?: string;
  readonly supportsRemoteEditor: boolean;
  readonly supportsNativeBrowser: boolean;
  readonly titleBarInset: boolean;
  readonly titleBarOverlay: boolean;
  openHub(): Promise<void>;
  closeWindow(): Promise<void>;
  setBadgeCount(count: number): void;
  setBusyState(state: DesktopBusyState): void;
  notify(payload: { title: string; body: string; sessionId?: string }): void;
  pickDirectory(): Promise<string | null>;
  revealInFolder(path: string): Promise<{ ok: boolean; error?: string }>;
  openInEditor(
    path: string,
    opts?: DesktopOpenOptions,
  ): Promise<{ ok: boolean; error?: string }>;
  openInTerminal(path: string): Promise<{ ok: boolean; error?: string }>;
  getPathForFile(file: File): string | null;
  readClipboard(): Promise<DesktopClipboardData>;
  writeClipboardText(text: string): Promise<void>;
  listProfiles(): Promise<DesktopProfileSummary[]>;
  openProfileWindow(
    profileId: string,
  ): Promise<{ ok: boolean; error?: string }>;
  hibernateProfileWindow(
    profileId: string,
  ): Promise<{ ok: boolean; error?: string }>;
  browserOpen(
    url: string,
    bounds: DesktopRect,
  ): Promise<{ ok: boolean; state?: DesktopBrowserState; error?: string }>;
  browserSetBounds(bounds: DesktopRect): Promise<void>;
  browserHide(): Promise<void>;
  browserNavigate(
    url: string,
  ): Promise<{ ok: boolean; error?: string }>;
  browserBack(): Promise<void>;
  browserForward(): Promise<void>;
  browserReload(): Promise<void>;
  browserCaptureScreenshot(): Promise<{
    ok: boolean;
    dataUrl?: string;
    width?: number;
    height?: number;
    error?: string;
  }>;
  browserGetConsoleErrors(): Promise<DesktopBrowserConsoleEntry[]>;
  browserClearConsoleErrors(): Promise<void>;
  getGatewayDiagnostics(): Promise<DesktopGatewayDiagnostics>;
  restartGateway(): Promise<{ ok: boolean; error?: string }>;
  getSettings(): Promise<DesktopSettingsPayload>;
  updateSettings(patch: Partial<DesktopSettings>): Promise<DesktopSettings>;
  markReady(): void;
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

export interface HubConnectOptions {
  newWindow?: boolean;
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
}
