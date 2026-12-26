import type { PraxisDesktopBridge } from "./desktop-bridge";

export * from "./desktop-bridge";

declare global {
  interface Window {
    praxisDesktop?: PraxisDesktopBridge;
  }
}
