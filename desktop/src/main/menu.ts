import { app, Menu, type MenuItemConstructorOptions } from "electron";
import type { DesktopWindowManager } from "./window";

export function installApplicationMenu(winMgr: DesktopWindowManager): void {
  const isMac = process.platform === "darwin";

  const tabSwitchItems: MenuItemConstructorOptions[] = Array.from(
    { length: 9 },
    (_, i) => ({
      label: `切换到标签 ${i + 1}`,
      accelerator: `CmdOrCtrl+${i + 1}`,
      click: () => {
        winMgr.sendActionToFocused({ type: "switch-tab", index: i + 1 });
      },
    }),
  );

  const template: MenuItemConstructorOptions[] = [
    ...(isMac
      ? [
          {
            role: "appMenu" as const,
            submenu: [
              { role: "about" as const, label: "关于 Praxis Desktop" },
              { type: "separator" as const },
              { role: "services" as const },
              { type: "separator" as const },
              { role: "hide" as const },
              { role: "hideOthers" as const },
              { role: "unhide" as const },
              { type: "separator" as const },
              { role: "quit" as const, label: "退出 Praxis Desktop" },
            ],
          },
        ]
      : []),
    {
      label: "工作区",
      submenu: [
        {
          label: "新建 / 打开连接中心",
          accelerator: "CmdOrCtrl+Shift+H",
          click: () => {
            void winMgr.openHub();
          },
        },
        {
          label: "Bots",
          accelerator: "CmdOrCtrl+Shift+B",
          click: () => {
            void winMgr.handleDeepLink({ kind: "bots" });
          },
        },
        {
          label: "并排显示最近两台主机窗口",
          click: () => {
            winMgr.tileProfileWindows();
          },
        },
        {
          label: "用系统浏览器打开当前工作台",
          click: () => { void winMgr.openInSystemBrowser(); },
        },
        {
          label: "重启当前主机网关",
          click: () => {
            void winMgr.restartFocusedGateway();
          },
        },
        { type: "separator" },
        {
          label: "新建标签页",
          accelerator: isMac ? "Cmd+T" : "Ctrl+Shift+T",
          click: () => {
            winMgr.sendActionToFocused({ type: "new-tab" });
          },
        },
        {
          label: "关闭标签页",
          accelerator: isMac ? "Cmd+W" : "Ctrl+Shift+W",
          click: () => {
            if (winMgr.isFocusedProfileWindow()) {
              winMgr.sendActionToFocused({ type: "close-tab" });
            } else {
              void winMgr.closeFocusedWindow();
            }
          },
        },
        { type: "separator" },
        ...tabSwitchItems,
        ...(!isMac
          ? [
              { type: "separator" as const },
              { role: "quit" as const, label: "退出" },
            ]
          : []),
      ],
    },
    {
      label: "编辑",
      submenu: [
        { role: "undo" },
        { role: "redo" },
        { type: "separator" },
        { role: "cut" },
        { role: "copy" },
        { role: "paste" },
        { role: "selectAll" },
      ],
    },
    {
      label: "视图",
      submenu: [
        { role: "reload" },
        { role: "forceReload" },
        ...(app.isPackaged ? [] : [{ role: "toggleDevTools" as const }]),
        { type: "separator" },
        { role: "resetZoom" },
        { role: "zoomIn" },
        { role: "zoomOut" },
        { type: "separator" },
        { role: "togglefullscreen" },
      ],
    },
    {
      label: "窗口",
      submenu: [
        { role: "minimize" },
        { role: "zoom" },
        ...(isMac
          ? [{ type: "separator" as const }, { role: "front" as const }]
          : [{ role: "close" as const }]),
      ],
    },
  ];

  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}
