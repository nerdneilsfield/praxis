import type {
  DesktopBridgeCapabilities,
  DesktopProfileKind,
} from "./bridge";

export function desktopPlatformChrome(
  platform: string,
): Pick<DesktopBridgeCapabilities, "titleBarInset" | "titleBarOverlay"> {
  return {
    titleBarInset: platform === "darwin",
    titleBarOverlay: platform === "win32" || platform === "linux",
  };
}

export function desktopBridgeCapabilities(
  kind: DesktopProfileKind,
  platform: string,
): DesktopBridgeCapabilities {
  return {
    supportsRemoteEditor: kind === "local" || kind === "ssh",
    supportsNativeBrowser: true,
    ...desktopPlatformChrome(platform),
  };
}
