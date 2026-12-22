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
}

export interface DesktopClipboardData {
  text: string;
  hasImage: boolean;
  imageDataUrl?: string;
}

export type DesktopShortcutAction =
  | { type: "close-tab" }
  | { type: "new-tab" }
  | { type: "switch-tab"; index: number }
  | { type: "focus-session"; sessionId: string }
  | { type: "open-workspace"; workspace: string }
  | { type: "gateway-status"; status: DesktopGatewayStatus };

export interface PraxisDesktopBridge {
  readonly isDesktop: true;
  readonly platform: "darwin" | "linux" | "win32" | string;
  readonly profileId: string;
  readonly profileName: string;
  readonly profileKind: DesktopProfileKind;
  readonly sshHost?: string;
  readonly supportsRemoteEditor: boolean;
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
  getGatewayDiagnostics(): Promise<DesktopGatewayDiagnostics>;
  restartGateway(): Promise<{ ok: boolean; error?: string }>;
  getSettings(): Promise<DesktopSettingsPayload>;
  updateSettings(patch: Partial<DesktopSettings>): Promise<DesktopSettings>;
  markReady(): void;
  onAction(listener: (action: DesktopShortcutAction) => void): () => void;
}

declare global {
  interface Window {
    praxisDesktop?: PraxisDesktopBridge;
  }
}
