const RESUME_DEBOUNCE_MS = 1_500;

export interface PowerMonitorLike {
  on(event: "resume" | "suspend", listener: () => void): void;
  removeListener(event: "resume" | "suspend", listener: () => void): void;
}

export interface PowerSaveBlockerLike {
  start(type: "prevent-app-suspension" | "prevent-display-sleep"): number;
  stop(id: number): void;
  isStarted(id: number): boolean;
}

export interface PowerManagerOptions {
  onResume: () => void;
  onSuspend?: () => void;
  resumeDebounceMs?: number;
  powerMonitor?: PowerMonitorLike;
  powerSaveBlocker?: PowerSaveBlockerLike;
}

function getElectron(): typeof import("electron") {
  // Lazy-load so PowerManager can be imported and unit-tested under Bun without Electron.
  return require("electron") as typeof import("electron");
}

export class PowerManager {
  private readonly onResumeCallback: () => void;
  private readonly onSuspendCallback?: () => void;
  private readonly resumeDebounceMs: number;
  private readonly injectedPowerMonitor?: PowerMonitorLike;
  private readonly injectedPowerSaveBlocker?: PowerSaveBlockerLike;

  private started = false;
  private resumeTimer: ReturnType<typeof setTimeout> | null = null;
  private blockerId: number | null = null;

  private readonly handleResume = (): void => {
    if (this.resumeTimer) {
      clearTimeout(this.resumeTimer);
    }
    this.resumeTimer = setTimeout(() => {
      this.resumeTimer = null;
      this.onResumeCallback();
    }, this.resumeDebounceMs);
  };

  private readonly handleSuspend = (): void => {
    if (this.resumeTimer) {
      clearTimeout(this.resumeTimer);
      this.resumeTimer = null;
    }
    this.onSuspendCallback?.();
  };

  constructor(options: PowerManagerOptions) {
    this.onResumeCallback = options.onResume;
    this.onSuspendCallback = options.onSuspend;
    this.resumeDebounceMs = options.resumeDebounceMs ?? RESUME_DEBOUNCE_MS;
    this.injectedPowerMonitor = options.powerMonitor;
    this.injectedPowerSaveBlocker = options.powerSaveBlocker;
  }

  private getPowerMonitor(): PowerMonitorLike {
    return this.injectedPowerMonitor ?? getElectron().powerMonitor;
  }

  private getPowerSaveBlocker(): PowerSaveBlockerLike {
    return this.injectedPowerSaveBlocker ?? getElectron().powerSaveBlocker;
  }

  start(): void {
    if (this.started) return;
    this.started = true;
    const monitor = this.getPowerMonitor();
    monitor.on("resume", this.handleResume);
    monitor.on("suspend", this.handleSuspend);
  }

  updateBusy(totalBusyCount: number, preventSleepEnabled: boolean): void {
    const blocker = this.getPowerSaveBlocker();
    const shouldBlock = preventSleepEnabled && totalBusyCount > 0;

    if (shouldBlock) {
      if (this.blockerId === null || !blocker.isStarted(this.blockerId)) {
        this.blockerId = blocker.start("prevent-app-suspension");
      }
      return;
    }

    if (this.blockerId !== null) {
      try {
        if (blocker.isStarted(this.blockerId)) {
          blocker.stop(this.blockerId);
        }
      } finally {
        this.blockerId = null;
      }
    }
  }

  dispose(): void {
    if (this.resumeTimer) {
      clearTimeout(this.resumeTimer);
      this.resumeTimer = null;
    }

    if (this.blockerId !== null) {
      try {
        const blocker = this.getPowerSaveBlocker();
        if (blocker.isStarted(this.blockerId)) {
          blocker.stop(this.blockerId);
        }
      } finally {
        this.blockerId = null;
      }
    }

    if (this.started) {
      this.started = false;
      const monitor = this.getPowerMonitor();
      monitor.removeListener("resume", this.handleResume);
      monitor.removeListener("suspend", this.handleSuspend);
    }
  }
}
