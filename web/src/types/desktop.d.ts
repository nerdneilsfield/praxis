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

declare global {
  interface Window {
    praxisDesktop?: PraxisDesktopBridge;
  }
}
