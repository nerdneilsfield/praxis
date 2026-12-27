import fs from "node:fs";
import path from "node:path";
import { app, BrowserWindow, safeStorage } from "electron";
import type { DesktopSettings } from "../shared/types";
import {
  extractLaunchTargets,
  parseDeepLink,
  type ParsedDeepLink,
} from "./deeplink";
import { registerIpcHandlers } from "./ipc";
import { installApplicationMenu } from "./menu";
import { PowerManager } from "./power";
import { ProfileStore } from "./profiles";
import { SettingsStore } from "./settings";
import { DesktopTrayManager } from "./tray";
import { DesktopWindowManager } from "./window";

let windowManager: DesktopWindowManager | null = null;
let settingsStoreRef: SettingsStore | null = null;
let shuttingDown = false;

const pendingDeepLinks: ParsedDeepLink[] = [];
const pendingOpenDirs: string[] = [];

if (process.defaultApp && process.argv.length >= 2) {
  app.setAsDefaultProtocolClient("praxis", process.execPath, [
    path.resolve(process.argv[1]!),
  ]);
} else {
  app.setAsDefaultProtocolClient("praxis");
}

const gotLock = app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
} else {
  const tray = new DesktopTrayManager();
  let power: PowerManager | null = null;

  app.on("open-url", (event, url) => {
    event.preventDefault();
    const parsed = parseDeepLink(url);
    if (!parsed) return;
    if (windowManager && app.isReady()) {
      void windowManager.handleDeepLink(parsed);
    } else {
      pendingDeepLinks.push(parsed);
    }
  });

  app.on("open-file", (event, filePath) => {
    event.preventDefault();
    try {
      if (!fs.statSync(filePath).isDirectory()) return;
    } catch {
      return;
    }
    const resolved = path.resolve(filePath);
    if (windowManager && app.isReady()) {
      void windowManager.openLocalDirectory(resolved);
    } else {
      pendingOpenDirs.push(resolved);
    }
  });

  app.on("second-instance", (_event, commandLine, workingDirectory) => {
    const { deepLinks, workspaceDir } = extractLaunchTargets(commandLine, workingDirectory);
    const winMgr = windowManager;
    if (!winMgr || !app.isReady()) {
      pendingDeepLinks.push(...deepLinks);
      if (workspaceDir) {
        pendingOpenDirs.push(workspaceDir);
      }
      return;
    }
    if (deepLinks.length > 0 || workspaceDir) {
      void (async () => {
        for (const link of deepLinks) {
          await winMgr.handleDeepLink(link);
        }
        if (workspaceDir) {
          await winMgr.openLocalDirectory(workspaceDir);
        }
      })();
      return;
    }
    winMgr.focusBestWindow();
  });

  app.whenReady().then(async () => {
    app.setName("Praxis Desktop");

    const userDataDir = app.getPath("userData");
    const store = new ProfileStore({
      storageDir: userDataDir,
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

    const settingsStore = new SettingsStore(userDataDir);
    settingsStoreRef = settingsStore;

    let winMgr: DesktopWindowManager;

    const syncDesktopIntegrations = () => {
      if (!winMgr) return;
      const settings = settingsStore.getSettings();
      power?.updateBusy(
        winMgr.getTotalBusyCount(),
        settings.preventSleepWhenBusy,
      );
      tray.update(winMgr.getTrayHostSummaries(), settings.globalShortcut);
    };

    const applySettingsEffects = (
      settings: DesktopSettings,
      opts?: { throwOnShortcutError?: boolean },
    ) => {
      const shortcutRes = tray.registerGlobalShortcut(
        settings.globalShortcut,
        () => {
          winMgr.focusBestWindow();
        },
      );
      if (!shortcutRes.ok && opts?.throwOnShortcutError) {
        throw new Error(shortcutRes.error ?? "注册全局快捷键失败");
      }
      if (app.isPackaged) {
        try {
          app.setLoginItemSettings({ openAtLogin: settings.openAtLogin });
        } catch {
          // Ignore unsupported login-item settings errors.
        }
      }
      syncDesktopIntegrations();
    };

    power = new PowerManager({
      onResume: () => {
        void winMgr.handleSystemResume();
      },
    });
    power.start();

    winMgr = new DesktopWindowManager(store, settingsStore, {
      onStateChanged: syncDesktopIntegrations,
    });
    windowManager = winMgr;

    tray.init(path.join(app.getAppPath(), "assets", "icon.png"), {
      onShowMain: () => winMgr.focusBestWindow(),
      onOpenHub: () => {
        void winMgr.openHub();
      },
      onFocusProfile: (profileId) => {
        if (!winMgr.focusProfileWindow(profileId)) {
          void winMgr.connectProfile(profileId);
        }
      },
      onFocusSession: (profileId, sessionId) => {
        void winMgr.focusSession(profileId, sessionId);
      },
      onTileProfileWindows: () => {
        winMgr.tileProfileWindows();
      },
      onHibernateAllIdle: () => {
        winMgr.hibernateAllIdleWindows();
      },
      onQuit: () => {
        app.quit();
      },
    });

    registerIpcHandlers(store, settingsStore, winMgr, (settings, patch) => {
      applySettingsEffects(settings, {
        throwOnShortcutError: patch?.globalShortcut !== undefined,
      });
    });
    installApplicationMenu(winMgr);
    applySettingsEffects(settingsStore.getSettings());

    const argvTargets = extractLaunchTargets(process.argv);
    const initialDeepLinks = [
      ...argvTargets.deepLinks,
      ...pendingDeepLinks.splice(0),
    ];
    const initialDirs = [
      ...(argvTargets.workspaceDir ? [argvTargets.workspaceDir] : []),
      ...pendingOpenDirs.splice(0),
    ];

    if (initialDeepLinks.length > 0 || initialDirs.length > 0) {
      for (const link of initialDeepLinks) {
        await winMgr.handleDeepLink(link);
      }
      for (const dir of initialDirs) {
        await winMgr.openLocalDirectory(dir);
      }
    } else {
      const initialSettings = settingsStore.getSettings();
      const profiles = store.listProfiles();
      const lastUsed = profiles.find((p) => typeof p.lastUsedAt === "number");
      if (initialSettings.autoConnectLastProfile && lastUsed) {
        const res = await winMgr.connectProfile(lastUsed.id);
        if (!res.ok) {
          await winMgr.openHub(winMgr.getLastError());
        }
      } else {
        await winMgr.openHub();
      }
    }

    app.on("activate", () => {
      const hasVisible = BrowserWindow.getAllWindows().some(
        (w) => !w.isDestroyed() && w.isVisible(),
      );
      if (!hasVisible) {
        winMgr.focusBestWindow();
      }
    });
  });

  app.on("before-quit", (event) => {
    if (shuttingDown) return;
    shuttingDown = true;
    event.preventDefault();
    windowManager?.setQuitting(true);
    tray.dispose();
    power?.dispose();
    const shutdownPromise = windowManager
      ? windowManager.shutdown()
      : Promise.resolve();
    void shutdownPromise.finally(() => {
      app.exit(0);
    });
  });

  app.on("window-all-closed", () => {
    if (settingsStoreRef?.getSettings().minimizeToTrayOnClose) {
      return;
    }
    if (process.platform !== "darwin") {
      app.quit();
    }
  });
}
