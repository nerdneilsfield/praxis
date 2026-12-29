// AUTO-GENERATED from desktop/src/shared/bridge.ts. Run `bun run gen:bridge` in desktop/ to refresh.
// Single source for the Desktop Bridge contract shared with Web.
// Types only: web/src/types/desktop-bridge.d.ts is generated from this file
// by desktop/scripts/gen-bridge-types.mjs.
export type DesktopProfileKind = "local" | "ssh" | "direct" | "relay";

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

export interface DesktopBridgeCapabilities {
  readonly supportsRemoteEditor: boolean;
  readonly supportsNativeBrowser: boolean;
  readonly titleBarInset: boolean;
  readonly titleBarOverlay: boolean;
}

export interface PraxisDesktopBridge extends DesktopBridgeCapabilities {
  readonly isDesktop: true;
  readonly platform: "darwin" | "linux" | "win32" | string;
  readonly profileId: string;
  readonly profileName: string;
  readonly profileKind: DesktopProfileKind;
  readonly sshHost?: string;
  openHub(): Promise<void>;
  closeWindow(): Promise<void>;
  setBadgeCount(count: number): void;
  setBusyState(state: DesktopBusyState): void;
  notify(payload: { title: string; body: string; sessionId?: string }): void;
  pickDirectory(): Promise<string | null>;
  startFileDrag(path: string): Promise<void>;
  revealInFolder(path: string): Promise<{ ok: boolean; error?: string }>;
  openInEditor(
    path: string,
    opts?: DesktopOpenOptions,
  ): Promise<{ ok: boolean; error?: string }>;
  openInTerminal(path: string): Promise<{ ok: boolean; error?: string }>;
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
  /// Fires when the Hub renames this host; the Web top bar can update in place.
  onProfileNameChanged(listener: (name: string) => void): () => void;
}
