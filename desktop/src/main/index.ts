import { app, safeStorage } from "electron";
import { registerIpcHandlers } from "./ipc";
import { installApplicationMenu } from "./menu";
import { ProfileStore } from "./profiles";
import { DesktopWindowManager } from "./window";

let windowManager: DesktopWindowManager | null = null;
let shuttingDown = false;

const gotLock = app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
} else {
  app.on("second-instance", () => {
    const win = windowManager?.getMainWindow();
    if (win) {
      if (win.isMinimized()) win.restore();
      win.show();
      win.focus();
    }
  });

  app.whenReady().then(async () => {
    app.setName("Praxis Desktop");

    const store = new ProfileStore({
      storageDir: app.getPath("userData"),
      platform: process.platform,
      safeStorage: {
        isEncryptionAvailable: () => safeStorage.isEncryptionAvailable(),
        encryptString: (text) => safeStorage.encryptString(text),
        decryptString: (buf) => safeStorage.decryptString(buf),
        getSelectedStorageBackend: () =>
          typeof safeStorage.getSelectedStorageBackend === "function"
            ? safeStorage.getSelectedStorageBackend()
            : "unknown",
      },
    });

    const winMgr = new DesktopWindowManager(store);
    windowManager = winMgr;

    registerIpcHandlers(store, winMgr);
    installApplicationMenu(winMgr);

    await winMgr.openHub();

    app.on("activate", () => {
      if (!winMgr.getMainWindow()) {
        void winMgr.openHub();
      }
    });
  });

  app.on("before-quit", (event) => {
    if (shuttingDown || !windowManager) return;
    shuttingDown = true;
    event.preventDefault();
    void windowManager.shutdown().finally(() => {
      app.exit(0);
    });
  });

  app.on("window-all-closed", () => {
    if (process.platform !== "darwin") {
      app.quit();
    }
  });
}
