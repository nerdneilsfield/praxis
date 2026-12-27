import type { Menu, MenuItemConstructorOptions, Tray } from "electron";
import type { DesktopProfileKind } from "../shared/types";

export interface TrayHostSummary {
  profileId: string;
  name: string;
  kind: DesktopProfileKind;
  busyCount: number;
  decisionCount: number;
  gatewayCrashed: boolean;
  hibernated?: boolean;
  memoryMb?: number;
  /// Sessions of this host waiting for a decision, for direct tray targeting.
  waitingSessions?: { sessionId: string; title: string }[];
}

export interface TrayCallbacks {
  onShowMain: () => void;
  onOpenHub: () => void;
  onFocusProfile: (profileId: string) => void;
  onFocusSession?: (profileId: string, sessionId: string) => void;
  onTileProfileWindows?: () => void;
  onHibernateAllIdle?: () => void;
  onQuit: () => void;
}

function getElectron(): typeof import("electron") {
  // Lazy-load so DesktopTrayManager can be imported in Bun tests without Electron.
  return require("electron") as typeof import("electron");
}

function formatHostLabel(host: TrayHostSummary): string {
  const tags: string[] = [];
  if (host.hibernated) {
    tags.push("已休眠 · 点击唤醒");
    if (host.gatewayCrashed) {
      tags.push("网关已崩溃");
    }
  } else {
    if (host.gatewayCrashed) {
      tags.push("网关已崩溃");
    }
    if (host.busyCount > 0) {
      tags.push(`${host.busyCount} 运行中`);
    }
    if (host.decisionCount > 0) {
      tags.push(`${host.decisionCount} 待审批`);
    }
    const waiting = host.waitingSessions?.length ?? 0;
    if (waiting > 0) {
      tags.push(`${waiting} 待处理`);
    }
    if (tags.length === 0) {
      tags.push("空闲");
    }
    if (typeof host.memoryMb === "number") {
      tags.push(`${host.memoryMb} MB`);
    }
  }
  return `${host.name} (${host.kind}) — ${tags.join(" · ")}`;
}

const TRAY_UPDATE_DEBOUNCE_MS = 100;

export class DesktopTrayManager {
  private tray: Tray | null = null;
  private contextMenu: Menu | null = null;
  private callbacks: TrayCallbacks | null = null;
  private registeredShortcut: string | null = null;
  private registeredTrigger: (() => void) | null = null;
  private lastSignature: string | null = null;
  private updateTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingUpdate: {
    hosts: TrayHostSummary[];
    globalShortcut: string;
  } | null = null;

  init(iconPath: string, callbacks: TrayCallbacks): void {
    this.callbacks = callbacks;
    if (this.tray) return;

    try {
      const { Tray: ElectronTray, nativeImage } = getElectron();
      const image = nativeImage.createFromPath(iconPath).resize({
        width: 18,
        height: 18,
      });
      const tray = new ElectronTray(image);
      tray.setToolTip("Praxis");
      tray.on("click", () => {
        if (process.platform === "darwin") {
          if (this.contextMenu) {
            tray.popUpContextMenu(this.contextMenu);
          }
          return;
        }
        this.callbacks?.onShowMain();
      });
      this.tray = tray;
    } catch {
      // Do not crash the main process if Tray creation fails on headless/unsupported desktops.
      this.tray = null;
    }

    this.update([], "");
  }

  update(hosts: TrayHostSummary[], globalShortcut: string): void {
    if (!this.tray) return;

    if (this.lastSignature === null) {
      this.applyUpdate(hosts, globalShortcut);
      return;
    }

    this.pendingUpdate = { hosts, globalShortcut };
    if (this.updateTimer) return;

    this.updateTimer = setTimeout(() => {
      this.updateTimer = null;
      const latest = this.pendingUpdate;
      this.pendingUpdate = null;
      if (!latest || !this.tray) return;
      this.applyUpdate(latest.hosts, latest.globalShortcut);
    }, TRAY_UPDATE_DEBOUNCE_MS);
    this.updateTimer.unref?.();
  }

  private applyUpdate(hosts: TrayHostSummary[], globalShortcut: string): void {
    if (!this.tray) return;

    let totalBusy = 0;
    let totalDecisions = 0;
    let crashedCount = 0;

    for (const host of hosts) {
      totalBusy += host.busyCount;
      totalDecisions += host.decisionCount;
      if (host.gatewayCrashed) crashedCount += 1;
    }

    const tooltipParts = ["Praxis"];
    if (totalBusy > 0) tooltipParts.push(`${totalBusy} 运行中`);
    if (totalDecisions > 0) tooltipParts.push(`${totalDecisions} 待审批`);
    if (crashedCount > 0) tooltipParts.push(`${crashedCount} 网关异常`);
    const tooltip =
      tooltipParts.length > 1
        ? `${tooltipParts[0]} — ${tooltipParts.slice(1).join(" · ")}`
        : "Praxis";

    const hostItems = hosts.map((host) => ({
      profileId: host.profileId,
      label: formatHostLabel(host),
      waiting: host.waitingSessions ?? [],
    }));
    const hasHibernatable = hosts.some(
      (h) => !h.hibernated && h.busyCount === 0 && h.decisionCount === 0,
    );
    const trimmedShortcut = globalShortcut.trim();

    const signature = JSON.stringify([
      tooltip,
      hostItems.map(
        (h) =>
          `${h.profileId}\0${h.label}\0${h.waiting
            .map((w) => `${w.sessionId}:${w.title}`)
            .join(",")}`,
      ),
      hasHibernatable,
      hosts.length,
      trimmedShortcut,
    ]);
    if (signature === this.lastSignature) {
      return;
    }
    this.lastSignature = signature;

    const { Menu: ElectronMenu } = getElectron();
    this.tray.setToolTip(tooltip);

    const template: MenuItemConstructorOptions[] = [];

    if (hostItems.length > 0) {
      for (const host of hostItems) {
        const focusHost = () => this.callbacks?.onFocusProfile(host.profileId);
        if (host.waiting.length === 0) {
          template.push({ label: host.label, click: focusHost });
          continue;
        }
        template.push({
          label: host.label,
          submenu: [
            { label: "切换到此主机", click: focusHost },
            { type: "separator" },
            ...host.waiting.map((item) => ({
              label: `待处理：${item.title || item.sessionId.slice(0, 8)}`,
              click: () =>
                this.callbacks?.onFocusSession?.(host.profileId, item.sessionId),
            })),
          ],
        });
      }
      template.push({ type: "separator" });
    }

    if (hostItems.length >= 2 && this.callbacks?.onTileProfileWindows) {
      template.push({
        label: "并排显示最近两台主机",
        click: () => this.callbacks?.onTileProfileWindows?.(),
      });
    }

    template.push({
      label: "休眠所有空闲后台窗口",
      enabled: hasHibernatable,
      click: () => this.callbacks?.onHibernateAllIdle?.(),
    });

    template.push({
      label: "打开连接中心",
      click: () => this.callbacks?.onOpenHub(),
    });

    if (trimmedShortcut) {
      template.push({
        label: `全局快捷键: ${trimmedShortcut}`,
        enabled: false,
      });
    }

    template.push({ type: "separator" });
    template.push({
      label: "退出 Praxis",
      click: () => this.callbacks?.onQuit(),
    });

    const menu = ElectronMenu.buildFromTemplate(template);
    this.contextMenu = menu;
    this.tray.setContextMenu(menu);
  }

  registerGlobalShortcut(
    accelerator: string,
    onTrigger: () => void,
  ): { ok: boolean; error?: string } {
    const { globalShortcut } = getElectron();
    const prevAccelerator = this.registeredShortcut;
    const prevTrigger = this.registeredTrigger;
    const trimmed = accelerator.trim();

    if (trimmed === (prevAccelerator ?? "")) {
      if (!trimmed) {
        return { ok: true };
      }
      if (
        typeof globalShortcut.isRegistered !== "function" ||
        globalShortcut.isRegistered(trimmed)
      ) {
        this.registeredTrigger = onTrigger;
        return { ok: true };
      }
    }

    if (prevAccelerator) {
      try {
        globalShortcut.unregister(prevAccelerator);
      } catch {
        // Ignore unregister failures during shutdown or re-registration.
      }
      this.registeredShortcut = null;
      this.registeredTrigger = null;
    }

    if (!trimmed) {
      return { ok: true };
    }

    const rollback = () => {
      if (!prevAccelerator) return;
      try {
        const restoreCallback = prevTrigger ?? onTrigger;
        if (globalShortcut.register(prevAccelerator, restoreCallback)) {
          this.registeredShortcut = prevAccelerator;
          this.registeredTrigger = restoreCallback;
        }
      } catch {
        // Ignore rollback failures if previous shortcut is no longer available.
      }
    };

    try {
      const ok = globalShortcut.register(trimmed, onTrigger);
      if (!ok) {
        rollback();
        return {
          ok: false,
          error: `注册全局快捷键失败: ${trimmed}（可能已被其他应用占用）`,
        };
      }
      this.registeredShortcut = trimmed;
      this.registeredTrigger = onTrigger;
      return { ok: true };
    } catch (err) {
      rollback();
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  dispose(): void {
    if (this.updateTimer) {
      clearTimeout(this.updateTimer);
      this.updateTimer = null;
    }
    this.pendingUpdate = null;
    this.lastSignature = null;

    if (this.registeredShortcut) {
      try {
        getElectron().globalShortcut.unregister(this.registeredShortcut);
      } catch {
        // Ignore unregister failures during shutdown.
      }
      this.registeredShortcut = null;
      this.registeredTrigger = null;
    }

    if (this.tray) {
      this.tray.destroy();
      this.tray = null;
    }
    this.contextMenu = null;
  }
}
