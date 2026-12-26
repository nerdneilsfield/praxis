import { expect, test } from "bun:test";
import { desktopBridgeCapabilities, desktopPlatformChrome } from "./capabilities";

test("derives desktop bridge capabilities from profile kind and platform", () => {
  expect(desktopBridgeCapabilities("local", "darwin")).toEqual({
    supportsRemoteEditor: true,
    supportsNativeBrowser: true,
    titleBarInset: true,
    titleBarOverlay: false,
  });
  expect(desktopBridgeCapabilities("ssh", "win32")).toEqual({
    supportsRemoteEditor: true,
    supportsNativeBrowser: true,
    titleBarInset: false,
    titleBarOverlay: true,
  });
  expect(desktopBridgeCapabilities("direct", "linux")).toEqual({
    supportsRemoteEditor: false,
    supportsNativeBrowser: true,
    titleBarInset: false,
    titleBarOverlay: true,
  });
  expect(desktopPlatformChrome("linux")).toEqual({
    titleBarInset: false,
    titleBarOverlay: true,
  });
});
