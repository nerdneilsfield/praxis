import { afterEach, describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { resolveBinary } from "./binary";
import {
  applyPortProxyAuthHeaders,
  clampBounds,
  validateBrowserUrl,
} from "./browserView";
import { extractLaunchTargets, parseDeepLink } from "./deeplink";
import {
  browserGatewayUrl,
  buildGatewayEnv,
  formatGatewayExitMessage,
  ManagedGateway,
  STRIPPED_GATEWAY_ENV_VARS,
} from "./gateway";
import {
  assertLocalFileAccess,
  LOCAL_ONLY_ERROR,
  localDragFile,
  openPathInAllowlistedEditor,
  resolveExternalPath,
} from "./ipc";
import {
  PORT_MAX,
  PORT_MIN,
  ProfileStore,
  type SafeStorageLike,
  validateDirectUrl,
  validateSshHost,
} from "./profiles";
import { DEFAULT_DESKTOP_SETTINGS, SettingsStore } from "./settings";
import { parseSshConfig } from "./sshConfig";
import {
  buildEditorInvocation,
  detectEditors,
  findInPath,
} from "./tools";
import {
  confirmUnsavedHibernate,
  isIdleHibernationCandidate,
  resolveNextBusyState,
} from "./window";

const tempDirs: string[] = [];

function makeTempDir(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "praxis-desktop-test-"));
  tempDirs.push(dir);
  return dir;
}

function makeMockSafeStorage(
  overrides: Partial<SafeStorageLike> = {},
): SafeStorageLike {
  return {
    isEncryptionAvailable: () => true,
    encryptString: (text) => Buffer.from(`enc:${text}`, "utf8"),
    decryptString: (buf) => {
      const str = buf.toString("utf8");
      if (!str.startsWith("enc:")) throw new Error("bad cipher");
      return str.slice(4);
    },
    getSelectedStorageBackend: () => "gnome_libsecret",
    ...overrides,
  };
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop();
    if (dir) fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("native drag uses an existing file and never resolves a relative renderer path against cwd", () => {
  const dir = makeTempDir();
  const file = path.join(dir, "报告 #1.txt");
  fs.writeFileSync(file, "hello");
  expect(localDragFile(file)).toBe(file);
  expect(() => localDragFile(dir)).toThrow();
  expect(() => localDragFile("package.json")).toThrow();
  expect(() => localDragFile(path.join(dir, "missing"))).toThrow();
});

describe("profiles & platform rules", () => {
  test("rejects creating and loading local profile on win32", () => {
    const dir = makeTempDir();
    const linuxStore = new ProfileStore({
      storageDir: dir,
      platform: "linux",
      safeStorage: makeMockSafeStorage(),
    });
    const localProfile = linuxStore.saveProfile({
      name: "本地开发",
      kind: "local",
      workspace: "/tmp/ws",
    });
    expect(localProfile.preferredPort).toBeGreaterThanOrEqual(PORT_MIN);
    expect(localProfile.preferredPort).toBeLessThanOrEqual(PORT_MAX);

    const winStore = new ProfileStore({
      storageDir: dir,
      platform: "win32",
      safeStorage: makeMockSafeStorage(),
    });
    expect(() =>
      winStore.saveProfile({ name: "local", kind: "local" }),
    ).toThrow(/Windows 不支持本机/);
    expect(() => winStore.getProfileForConnect(localProfile.id)).toThrow(
      /Windows 不支持本机/,
    );
    expect(winStore.listProfiles()).toHaveLength(0);
  });

  test("BinaryResolver resolves praxis-remote.exe on win32 without scanning PATH", () => {
    const resolved = resolveBinary({
      platform: "win32",
      isPackaged: true,
      resourcesPath: "/opt/Praxis/resources",
      existsSync: (p) =>
        p === path.join("/opt/Praxis/resources", "bin", "praxis-remote.exe"),
    });
    expect(resolved).toBe(
      path.join("/opt/Praxis/resources", "bin", "praxis-remote.exe"),
    );

    expect(() =>
      resolveBinary({
        platform: "win32",
        isPackaged: true,
        resourcesPath: "/opt/Praxis/resources",
        existsSync: () => false,
      }),
    ).toThrow(/不扫描系统 PATH/);
  });

  test("sshConfig filters wildcard patterns (*, ?, !)", () => {
    const cfg = `
# Global defaults
Host *
  ServerAliveInterval 60

Host dev-? *.internal !bastion-prod gpu-01 gpu-02
  HostName 10.0.1.20
  User ubuntu
  Port 2222

Match host foo exec "true"
  User ignored

Host lab-mac
  HostName 192.168.1.50
`;
    const entries = parseSshConfig(cfg);
    expect(entries).toEqual([
      { alias: "gpu-01", hostName: "10.0.1.20", user: "ubuntu", port: "2222" },
      { alias: "gpu-02", hostName: "10.0.1.20", user: "ubuntu", port: "2222" },
      { alias: "lab-mac", hostName: "192.168.1.50" },
    ]);
  });

  test("direct URL rejects embedded credentials and unsupported protocols", () => {
    expect(() => validateDirectUrl("https://user:secret@example.com")).toThrow(
      /禁止在 URL 中内嵌用户名或密码/,
    );
    expect(() => validateDirectUrl("https://user@example.com")).toThrow(
      /禁止在 URL 中内嵌用户名或密码/,
    );
    expect(() => validateDirectUrl("file:///etc/passwd")).toThrow(
      /仅允许 http:\/\/ 或 https:\/\//,
    );
    expect(validateDirectUrl("https://praxis.example.com/")).toBe(
      "https://praxis.example.com",
    );
  });

  test("sshHost rejects whitespace, newlines, control chars, and leading dash", () => {
    expect(() => validateSshHost("host name")).toThrow(/不能包含空白/);
    expect(() => validateSshHost("host\nProxyCommand=id")).toThrow(/不能包含空白/);
    expect(() => validateSshHost("host\x00")).toThrow(/控制字符/);
    expect(() => validateSshHost("-oProxyCommand=id")).toThrow(/不能以 '-' 开头/);
    expect(validateSshHost("  gpu-box  ")).toBe("gpu-box");
  });

  test("Linux basic_text safeStorage refuses saving direct token in plaintext", () => {
    const dir = makeTempDir();
    const store = new ProfileStore({
      storageDir: dir,
      platform: "linux",
      safeStorage: makeMockSafeStorage({
        getSelectedStorageBackend: () => "basic_text",
      }),
    });

    expect(store.getSafeStorageStatus().available).toBe(false);
    expect(() =>
      store.saveProfile({
        name: "Remote",
        kind: "direct",
        url: "https://praxis.example.com",
        token: "secret-token",
      }),
    ).toThrow(/basic_text/);

    // Saving without token still succeeds (user logs in via LoginView).
    const profile = store.saveProfile({
      name: "Remote",
      kind: "direct",
      url: "https://praxis.example.com",
    });
    expect(profile.hasStoredToken).toBe(false);
  });

  test("non-local window IPC guard rejects hub, ssh, and direct contexts", () => {
    expect(assertLocalFileAccess({ mode: "hub" })).toEqual({
      ok: false,
      error: LOCAL_ONLY_ERROR,
    });
    expect(
      assertLocalFileAccess({
        mode: "profile",
        origin: "http://127.0.0.1:39100",
        profile: {
          id: "1",
          name: "gpu",
          kind: "ssh",
          sshHost: "gpu",
          createdAt: 1,
        },
      }),
    ).toEqual({
      ok: false,
      error: LOCAL_ONLY_ERROR,
    });
    expect(
      assertLocalFileAccess({
        mode: "profile",
        origin: "https://praxis.example.com",
        profile: {
          id: "2",
          name: "direct",
          kind: "direct",
          url: "https://praxis.example.com",
          createdAt: 1,
        },
      }),
    ).toEqual({
      ok: false,
      error: LOCAL_ONLY_ERROR,
    });
    expect(
      assertLocalFileAccess({
        mode: "profile",
        origin: "http://127.0.0.1:39100",
        profile: {
          id: "3",
          name: "local",
          kind: "local",
          createdAt: 1,
        },
      }),
    ).toEqual({ ok: true });
  });

  test("gateway env strips inherited PRAXIS_* overrides and injects fresh token", () => {
    const dirtyEnv: NodeJS.ProcessEnv = { PATH: "/usr/bin" };
    for (const key of STRIPPED_GATEWAY_ENV_VARS) {
      dirtyEnv[key] = "polluted";
    }
    const clean = buildGatewayEnv(dirtyEnv, "deadbeef".repeat(8));
    for (const key of STRIPPED_GATEWAY_ENV_VARS) {
      if (key === "PRAXIS_WEB_TOKEN") {
        expect(clean[key]).toBe("deadbeef".repeat(8));
      } else {
        expect(clean[key]).toBeUndefined();
      }
    }
  });

  test("openPathInAllowlistedEditor tries cursor/code/zed and falls back to reveal", async () => {
    const tried: string[] = [];
    const revealed: string[] = [];
    const res = await openPathInAllowlistedEditor(
      "/tmp/demo.txt",
      async (cmd) => {
        tried.push(cmd);
        return false;
      },
      (p) => {
        revealed.push(p);
      },
    );
    expect(res).toEqual({ ok: true });
    expect(tried).toEqual(["cursor", "code", "zed"]);
    expect(revealed).toEqual([path.resolve("/tmp/demo.txt")]);
  });

  test("corrupt or non-object profiles.json is backed up and self-heals", () => {
    for (const badContent of ["", "null", "[]", '{"version":1,"profiles":[']) {
      const dir = makeTempDir();
      const filePath = path.join(dir, "profiles.json");
      fs.writeFileSync(filePath, badContent, "utf8");

      const store = new ProfileStore({
        storageDir: dir,
        platform: "darwin",
        safeStorage: makeMockSafeStorage(),
      });

      expect(store.listProfiles()).toEqual([]);
      expect(fs.existsSync(filePath)).toBe(false);

      const backups = fs
        .readdirSync(dir)
        .filter((name) => name.startsWith("profiles.json.corrupt-"));
      expect(backups).toHaveLength(1);
      expect(fs.readFileSync(path.join(dir, backups[0]!), "utf8")).toBe(
        badContent,
      );

      // Saving a new profile heals profiles.json cleanly.
      const saved = store.saveProfile({
        name: "Recovered",
        kind: "local",
        workspace: "/tmp/recovered",
      });
      expect(store.listProfiles().map((p) => p.id)).toEqual([saved.id]);
      expect(fs.existsSync(filePath)).toBe(true);
    }
  });

  test("profiles.json sanitizes non-object encryptedTokens and malformed profile entries", () => {
    const dir = makeTempDir();
    const filePath = path.join(dir, "profiles.json");
    fs.writeFileSync(
      filePath,
      JSON.stringify({
        version: 1,
        profiles: [
          null,
          "bad",
          { name: "missing-id", kind: "local" },
          { id: "   ", kind: "local" },
          { id: "bad-kind", kind: "unknown" },
          {
            id: "valid-1",
            name: "Valid Direct",
            kind: "direct",
            url: "https://praxis.example.com",
            createdAt: 100,
          },
        ],
        encryptedTokens: ["not-an-object"],
      }),
      "utf8",
    );

    const store = new ProfileStore({
      storageDir: dir,
      platform: "darwin",
      safeStorage: makeMockSafeStorage(),
    });

    const list = store.listProfiles();
    expect(list).toHaveLength(1);
    expect(list[0]?.id).toBe("valid-1");
    expect(list[0]?.hasStoredToken).toBe(false);
    expect(store.getDecryptedToken("valid-1")).toBeNull();
  });

  test("resolveExternalPath expands ~ and ~/ and ~\\ using homeDir", async () => {
    const home = path.resolve("/Users/demo-home");
    expect(resolveExternalPath("~", home)).toBe(home);
    expect(resolveExternalPath("  ~/  ", home)).toBe(home);
    expect(resolveExternalPath("~/docs/image.png", home)).toBe(
      path.resolve(home, "docs/image.png"),
    );
    expect(resolveExternalPath("~\\docs\\image.png", home)).toBe(
      path.resolve(home, "docs\\image.png"),
    );
    expect(resolveExternalPath("~other/file.txt", home)).toBe(
      path.resolve("~other/file.txt"),
    );

    const revealed: string[] = [];
    await openPathInAllowlistedEditor(
      "~/praxis-output.log",
      async () => false,
      (p) => {
        revealed.push(p);
      },
    );
    expect(revealed).toEqual([path.resolve(os.homedir(), "praxis-output.log")]);
  });
});

describe("SettingsStore", () => {
  test("returns default settings when file does not exist and persists validated updates", () => {
    const dir = makeTempDir();
    const store = new SettingsStore(dir);

    expect(store.getSettings()).toEqual(DEFAULT_DESKTOP_SETTINGS);

    const updated = store.updateSettings({
      autoConnectLastProfile: true,
      minimizeToTrayOnClose: false,
      globalShortcut: "  CommandOrControl+Alt+P  ",
      preferredEditor: "cursor",
      preferredTerminal: "ghostty",
      preventSleepWhenBusy: false,
      openAtLogin: true,
    });
    expect(updated).toEqual({
      autoConnectLastProfile: true,
      minimizeToTrayOnClose: false,
      globalShortcut: "CommandOrControl+Alt+P",
      preferredEditor: "cursor",
      preferredTerminal: "ghostty",
      preventSleepWhenBusy: false,
      openAtLogin: true,
      idleHibernateMinutes: 30,
    });

    const reloaded = new SettingsStore(dir);
    expect(reloaded.getSettings()).toEqual(updated);

    expect(() =>
      store.updateSettings({
        autoConnectLastProfile: "yes" as unknown as boolean,
      }),
    ).toThrow(/必须为布尔值/);
    expect(() => store.updateSettings({ preferredEditor: "   " })).toThrow(
      /不能为空/,
    );
    expect(() =>
      store.updateSettings({ globalShortcut: "Ctrl+\nP" }),
    ).toThrow(/控制字符/);
  });

  test("persists window bounds per key and heals corrupt settings.json", () => {
    const dir = makeTempDir();
    const store = new SettingsStore(dir);

    store.saveWindowBounds("hub", {
      x: 100.4,
      y: 200.6,
      width: 1200.2,
      height: 800.8,
      maximized: false,
    });
    store.saveWindowBounds("prof-1", {
      width: 1440,
      height: 900,
      maximized: true,
    });

    expect(store.getWindowBounds("hub")).toEqual({
      x: 100,
      y: 201,
      width: 1200,
      height: 801,
      maximized: false,
    });
    expect(store.getWindowBounds("prof-1")).toEqual({
      width: 1440,
      height: 900,
      maximized: true,
    });
    expect(() =>
      store.saveWindowBounds("hub", { width: 0, height: 600 }),
    ).toThrow(/正数/);

    fs.writeFileSync(path.join(dir, "settings.json"), "{broken", "utf8");
    expect(store.getSettings()).toEqual(DEFAULT_DESKTOP_SETTINGS);
    expect(store.getWindowBounds("hub")).toBeUndefined();
  });

  test("validates and clamps idleHibernateMinutes to [0, 1440] integer", () => {
    const dir = makeTempDir();
    const store = new SettingsStore(dir);

    expect(store.getSettings().idleHibernateMinutes).toBe(30);

    expect(store.updateSettings({ idleHibernateMinutes: 30 }).idleHibernateMinutes).toBe(30);
    expect(store.updateSettings({ idleHibernateMinutes: -10 }).idleHibernateMinutes).toBe(0);
    expect(store.updateSettings({ idleHibernateMinutes: 9999 }).idleHibernateMinutes).toBe(1440);
    expect(store.updateSettings({ idleHibernateMinutes: 15.6 }).idleHibernateMinutes).toBe(16);

    expect(() =>
      store.updateSettings({
        idleHibernateMinutes: Number.NaN,
      }),
    ).toThrow(/有限数字/);
    expect(() =>
      store.updateSettings({
        idleHibernateMinutes: "30" as unknown as number,
      }),
    ).toThrow(/有限数字/);

    fs.writeFileSync(
      path.join(dir, "settings.json"),
      JSON.stringify({
        version: 1,
        settings: { idleHibernateMinutes: 5000 },
        windowBounds: {},
      }),
      "utf8",
    );
    expect(new SettingsStore(dir).getSettings().idleHibernateMinutes).toBe(1440);
  });
});

describe("browserView helpers", () => {
  test("validateBrowserUrl normalizes missing schemes and rejects unsafe protocols", () => {
    expect(validateBrowserUrl("localhost:3000")).toBe("http://localhost:3000/");
    expect(validateBrowserUrl("127.0.0.1:8080/api")).toBe("http://127.0.0.1:8080/api");
    expect(validateBrowserUrl("0.0.0.0:3000")).toBe("http://0.0.0.0:3000/");
    expect(validateBrowserUrl("[::1]:3000")).toBe("http://[::1]:3000/");
    expect(validateBrowserUrl("example.com")).toBe("https://example.com/");
    expect(validateBrowserUrl("example.com:8080")).toBe("https://example.com:8080/");
    expect(validateBrowserUrl("docs.rs/tokio/latest")).toBe("https://docs.rs/tokio/latest");
    expect(validateBrowserUrl("http://localhost:5173")).toBe("http://localhost:5173/");
    expect(validateBrowserUrl("https://praxis.example.com/app")).toBe(
      "https://praxis.example.com/app",
    );

    expect(() => validateBrowserUrl("")).toThrow(/不能为空/);
    expect(() => validateBrowserUrl("file:///etc/passwd")).toThrow(/http:\/\/ 或 https:\/\//);
    expect(() => validateBrowserUrl("javascript:alert(1)")).toThrow(/http:\/\/ 或 https:\/\//);
    expect(() => validateBrowserUrl("data:text/html,<h1>x</h1>")).toThrow(/http:\/\/ 或 https:\/\//);
    expect(() => validateBrowserUrl("ftp://example.com")).toThrow(/http:\/\/ 或 https:\/\//);
    expect(() => validateBrowserUrl("not-a-domain")).toThrow(/无效的 URL/);
  });

  test("clampBounds keeps coordinates non-negative integers within content size", () => {
    expect(
      clampBounds(
        { x: -10.4, y: 20.6, width: 1400.2, height: 900.8 },
        { width: 1200, height: 800 },
      ),
    ).toEqual({
      x: 0,
      y: 21,
      width: 1200,
      height: 779,
    });

    expect(
      clampBounds(
        { x: 1500, y: 900, width: 200, height: 200 },
        { width: 1200, height: 800 },
      ),
    ).toEqual({
      x: 1200,
      y: 800,
      width: 0,
      height: 0,
    });

    expect(
      clampBounds(
        { x: Number.NaN, y: 10, width: -50, height: Number.POSITIVE_INFINITY },
        { width: 800, height: 600 },
      ),
    ).toEqual({
      x: 0,
      y: 10,
      width: 0,
      height: 0,
    });
  });

  test("applyPortProxyAuthHeaders injects auth only on matching origin and /api/ports/*", () => {
    const auth = {
      origin: "http://127.0.0.1:39100",
      authorization: "Bearer secret-token",
    };

    expect(
      applyPortProxyAuthHeaders(
        "http://127.0.0.1:39100/api/ports/3000/index.html",
        { Accept: "text/html" },
        auth,
      ),
    ).toEqual({
      Accept: "text/html",
      Authorization: "Bearer secret-token",
    });

    // Preserves upstream Authorization header when already present.
    expect(
      applyPortProxyAuthHeaders(
        "http://127.0.0.1:39100/api/ports/3000/api",
        { authorization: "Bearer upstream" },
        auth,
      ),
    ).toBeNull();

    // Never leaks to third-party origins or other /api/* paths.
    expect(
      applyPortProxyAuthHeaders(
        "https://evil.example.com/api/ports/3000/",
        {},
        auth,
      ),
    ).toBeNull();
    expect(
      applyPortProxyAuthHeaders(
        "http://127.0.0.1:39100/api/sessions",
        {},
        auth,
      ),
    ).toBeNull();

    // Cookie mode appends to existing Cookie header without replacing it.
    expect(
      applyPortProxyAuthHeaders(
        "https://praxis.example.com/api/ports/8080/",
        { cookie: "upstream=1" },
        {
          origin: "https://praxis.example.com",
          cookie: "praxis_web_8443=abc",
        },
      ),
    ).toEqual({
      Cookie: "upstream=1; praxis_web_8443=abc",
    });

    // Normalizes ws:/wss: to http:/https: when comparing against auth.origin.
    expect(
      applyPortProxyAuthHeaders(
        "ws://127.0.0.1:39100/api/ports/3000/ws",
        { Upgrade: "websocket" },
        auth,
      ),
    ).toEqual({
      Upgrade: "websocket",
      Authorization: "Bearer secret-token",
    });

    expect(
      applyPortProxyAuthHeaders(
        "wss://praxis.example.com:443/api/ports/8080/ws",
        {},
        {
          origin: "https://praxis.example.com",
          cookie: "praxis_web_8443=abc",
        },
      ),
    ).toEqual({
      Cookie: "praxis_web_8443=abc",
    });

    // Rejects mismatched scheme or non-target origin for WebSockets.
    expect(
      applyPortProxyAuthHeaders(
        "wss://127.0.0.1:39100/api/ports/3000/ws",
        {},
        auth,
      ),
    ).toBeNull();

    expect(
      applyPortProxyAuthHeaders(
        "ws://evil.example.com/api/ports/3000/ws",
        {},
        auth,
      ),
    ).toBeNull();
  });
});

describe("tools.buildEditorInvocation", () => {
  test("builds local editor invocations with optional line and column", () => {
    expect(
      buildEditorInvocation("cursor", "/usr/local/bin/cursor", "/tmp/a.ts", {
        line: 42,
        column: 7,
      }),
    ).toEqual({
      command: "/usr/local/bin/cursor",
      args: ["--goto", "/tmp/a.ts:42:7"],
    });

    expect(
      buildEditorInvocation("zed", "zed", "/tmp/b.rs", { line: 10 }),
    ).toEqual({
      command: "zed",
      args: ["/tmp/b.rs:10"],
    });
  });

  test("builds Remote-SSH invocations and rejects invalid sshHost or unsupported editor", () => {
    expect(
      buildEditorInvocation("code", "code", "/srv/app/main.rs", {
        sshHost: "gpu-01",
        line: 18,
        column: 3,
      }),
    ).toEqual({
      command: "code",
      args: ["--remote", "ssh-remote+gpu-01", "--goto", "/srv/app/main.rs:18:3"],
    });

    expect(
      buildEditorInvocation("cursor", "cursor", "/srv/app", {
        sshHost: "gpu-01",
        isDirectory: true,
      }),
    ).toEqual({
      command: "cursor",
      args: ["--folder-uri", "vscode-remote://ssh-remote+gpu-01/srv/app"],
    });

    expect(
      buildEditorInvocation("zed", "zed", "/srv/app/lib.rs", {
        sshHost: "gpu-01",
        line: 9,
      }),
    ).toEqual({
      command: "zed",
      args: ["ssh://gpu-01/srv/app/lib.rs:9"],
    });

    expect(() =>
      buildEditorInvocation("code", "code", "/srv/app", {
        sshHost: "-oProxyCommand=id",
      }),
    ).toThrow(/不能以 '-' 开头/);

    expect(() =>
      buildEditorInvocation("code", "code", "/srv/app", {
        sshHost: "bad host",
      }),
    ).toThrow(/不能包含空白/);

    expect(() =>
      buildEditorInvocation("subl", "subl", "/srv/app", {
        sshHost: "gpu-01",
      }),
    ).toThrow(/不支持 Remote-SSH/);
  });

  test("win32 findInPath and detectEditors skip extensionless scripts and prefer .exe/.cmd", () => {
    const dir1 = makeTempDir();
    const dir2 = makeTempDir();

    // Extensionless POSIX shell scripts (as in VS Code/Cursor/Windsurf bin/ dirs)
    fs.writeFileSync(path.join(dir1, "code"), "#!/bin/sh\n", "utf8");
    fs.writeFileSync(path.join(dir1, "cursor"), "#!/bin/sh\n", "utf8");
    fs.writeFileSync(path.join(dir1, "subl"), "#!/bin/sh\n", "utf8");

    // Same dir has code.cmd alongside extensionless code
    fs.writeFileSync(path.join(dir1, "code.cmd"), "@echo off\r\n", "utf8");
    // Later dir has cursor.cmd
    fs.writeFileSync(path.join(dir2, "cursor.cmd"), "@echo off\r\n", "utf8");
    // Both .cmd and .exe exist -> .exe wins
    fs.writeFileSync(path.join(dir1, "zed.cmd"), "@echo off\r\n", "utf8");
    fs.writeFileSync(path.join(dir1, "zed.exe"), "", "utf8");

    const prevPath = process.env.PATH;
    process.env.PATH = `${dir1}${path.delimiter}${dir2}`;
    try {
      expect(findInPath("code", "win32")).toBe(path.join(dir1, "code.cmd"));
      expect(findInPath("cursor", "win32")).toBe(path.join(dir2, "cursor.cmd"));
      expect(findInPath("zed", "win32")).toBe(path.join(dir1, "zed.exe"));
      expect(findInPath("subl", "win32")).toBeNull();

      const editors = detectEditors("win32");
      const byId = new Map(editors.map((e) => [e.id, e]));
      expect(byId.get("code")).toMatchObject({
        available: true,
        command: path.join(dir1, "code.cmd"),
      });
      expect(byId.get("cursor")).toMatchObject({
        available: true,
        command: path.join(dir2, "cursor.cmd"),
      });
      expect(byId.get("zed")).toMatchObject({
        available: true,
        command: path.join(dir1, "zed.exe"),
      });
      expect(byId.get("subl")).toMatchObject({
        available: false,
        command: "subl",
      });
    } finally {
      process.env.PATH = prevPath;
    }
  });
});

describe("deeplink", () => {
  test("parses valid bots, session, open, and profile URLs and rejects invalid ones", () => {
    expect(parseDeepLink("praxis://bots")).toEqual({ kind: "bots" });
    expect(parseDeepLink("praxis://bots?profile=My%20Host")).toEqual({
      kind: "bots",
      profile: "My Host",
    });
    expect(parseDeepLink("praxis://bots/extra")).toBeNull();
    expect(parseDeepLink("praxis://session/sess-123")).toEqual({
      kind: "session",
      sessionId: "sess-123",
    });
    expect(parseDeepLink("praxis://session/sess-123?profile=gpu-box")).toEqual({
      kind: "session",
      sessionId: "sess-123",
      profile: "gpu-box",
    });
    expect(
      parseDeepLink("praxis://open?workspace=%2Ftmp%2Frepo&profile=local"),
    ).toEqual({
      kind: "open",
      workspace: "/tmp/repo",
      profile: "local",
    });
    expect(parseDeepLink("praxis://profile/my-server")).toEqual({
      kind: "profile",
      profile: "my-server",
    });

    expect(parseDeepLink("https://example.com/session/1")).toBeNull();
    expect(parseDeepLink("praxis://user@session/1")).toBeNull();
    expect(parseDeepLink("praxis://session/")).toBeNull();
    expect(parseDeepLink("praxis://session/a/b")).toBeNull();
    expect(parseDeepLink("praxis://open")).toBeNull();
    expect(parseDeepLink("praxis://profile/")).toBeNull();
    expect(parseDeepLink("praxis://session/abc\x00")).toBeNull();
    expect(parseDeepLink("praxis://unknown/abc")).toBeNull();
  });

  test("launch directories resolve from the invoking instance and retain packaged dot", () => {
    const cwd = makeTempDir();
    fs.mkdirSync(path.join(cwd, "src"));
    expect(extractLaunchTargets(["praxis", "."], cwd, false).workspaceDir).toBe(cwd);
    expect(extractLaunchTargets(["praxis", "src"], cwd, false).workspaceDir).toBe(path.join(cwd, "src"));
    expect(extractLaunchTargets(["electron", ".", "src"], cwd, true).workspaceDir).toBe(path.join(cwd, "src"));
  });

  test("extractLaunchTargets separates deep links and directory arguments", () => {
    const wsDir = makeTempDir();
    const res = extractLaunchTargets([
      "/Applications/Electron",
      "dist/main/index.js",
      "--ozone-platform=wayland",
      "praxis://session/abc?profile=local",
      wsDir,
      "praxis://invalid/foo",
    ]);
    expect(res).toEqual({
      deepLinks: [{ kind: "session", sessionId: "abc", profile: "local" }],
      workspaceDir: path.resolve(wsDir),
    });
  });
});

describe("ManagedGateway crash monitoring", () => {
  function writeMockGatewayExecutable(
    dir: string,
    name: string,
    jsBody: string,
  ): string {
    const jsPath = path.join(dir, `${name}.js`);
    fs.writeFileSync(jsPath, jsBody, "utf8");
    if (process.platform === "win32") {
      const cmdPath = path.join(dir, `${name}.cmd`);
      fs.writeFileSync(cmdPath, `@echo off\r\n"${process.execPath}" "${jsPath}"\r\n`, "utf8");
      return cmdPath;
    }
    const shPath = path.join(dir, `${name}.sh`);
    fs.writeFileSync(shPath, `#!/bin/sh\nexec "${process.execPath}" "${jsPath}"\n`, {
      encoding: "utf8",
      mode: 0o755,
    });
    return shPath;
  }

  test("triggers onUnexpectedExit and buffers logs on crash, but not on stop()", async () => {
    const dir = makeTempDir();
    const crashBin = writeMockGatewayExecutable(
      dir,
      "mock-crash-gateway",
      `
console.log(JSON.stringify({ url: "http://127.0.0.1:39123", pair_code: "p1", port: 39123 }));
console.error("fatal boom from mock gateway");
setTimeout(() => process.exit(2), 40);
`,
    );

    const profile = {
      id: "prof-crash",
      name: "Crash Test",
      kind: "local" as const,
      createdAt: Date.now(),
    };

    const gw1 = new ManagedGateway();
    let unexpectedInfo: { code: number | null; stderr: string } | null = null;
    const exitPromise = new Promise<void>((resolve) => {
      void gw1
        .start(profile, crashBin, {
          onUnexpectedExit: (info) => {
            unexpectedInfo = { code: info.code, stderr: info.stderr };
            resolve();
          },
        })
        .then((ready) => {
          expect(ready.url).toBe("http://127.0.0.1:39123");
          expect(gw1.isRunning()).toBe(true);
        });
    });

    await exitPromise;
    expect(unexpectedInfo).not.toBeNull();
    expect(unexpectedInfo!.code).toBe(2);
    expect(unexpectedInfo!.stderr).toContain("fatal boom from mock gateway");
    expect(gw1.isRunning()).toBe(false);
    expect(gw1.getStatus(profile.id).state).toBe("crashed");
    expect(gw1.getLogs()).toContain("fatal boom from mock gateway");

    const cleanBin = writeMockGatewayExecutable(
      dir,
      "mock-clean-gateway",
      `
process.stdin.resume();
process.stdin.on("end", () => process.exit(0));
console.log(JSON.stringify({ url: "http://127.0.0.1:39124", pair_code: "p2", port: 39124 }));
`,
    );
    const gw2 = new ManagedGateway();
    let cleanUnexpectedExitCalled = false;
    const ready2 = await gw2.start(profile, cleanBin, {
      onUnexpectedExit: () => {
        cleanUnexpectedExitCalled = true;
      },
    });
    expect(ready2.url).toBe("http://127.0.0.1:39124");
    expect(gw2.isRunning()).toBe(true);
    expect(gw2.getWebToken()).toMatch(/^[0-9a-f]{64}$/);

    await gw2.stop();
    expect(cleanUnexpectedExitCalled).toBe(false);
    expect(gw2.isRunning()).toBe(false);
    expect(gw2.getWebToken()).toBeNull();
    expect(gw2.getStatus(profile.id).state).toBe("stopped");
  });

  test("formatGatewayExitMessage appends macOS Local Network hint on No route to host", () => {
    const macMsg = formatGatewayExitMessage(
      1,
      null,
      "ssh: connect to host 192.168.14.13 port 22: No route to host",
      "darwin",
    );
    expect(macMsg).toContain("本地网络");

    expect(
      formatGatewayExitMessage(
        1,
        null,
        "ssh: connect to host 192.168.14.13 port 22: No route to host",
        "linux",
      ),
    ).not.toContain("本地网络");
  });
});

describe("idle & manual hibernation unsaved-edits guard", () => {
  test("resolveNextBusyState tracks hasUnsavedEdits and detects state transitions", () => {
    const initial = {
      busyState: { busyCount: 0, decisionCount: 0, hasUnsavedEdits: false },
      hasUnsavedEdits: false,
    };

    const dirty = resolveNextBusyState(initial, {
      busyCount: 0,
      decisionCount: 0,
      hasUnsavedEdits: true,
    });
    expect(dirty.changed).toBe(true);
    expect(dirty.hasUnsavedEdits).toBe(true);
    expect(dirty.busyState.hasUnsavedEdits).toBe(true);

    // Omitting hasUnsavedEdits preserves existing flag
    const preserved = resolveNextBusyState(dirty, {
      busyCount: 0,
      decisionCount: 0,
    });
    expect(preserved.changed).toBe(false);
    expect(preserved.hasUnsavedEdits).toBe(true);

    const cleared = resolveNextBusyState(dirty, {
      busyCount: 0,
      decisionCount: 0,
      hasUnsavedEdits: false,
    });
    expect(cleared.changed).toBe(true);
    expect(cleared.hasUnsavedEdits).toBe(false);
  });

  test("isIdleHibernationCandidate skips windows with unsaved edits", () => {
    const now = 1_000_000;
    const thresholdMs = 60_000;
    const baseEntry = {
      window: { isDestroyed: () => false, isFocused: () => false },
      previewWindows: [],
      busyState: { busyCount: 0, decisionCount: 0 },
      lastFocusedAt: now - 120_000,
    };

    expect(
      isIdleHibernationCandidate(
        { ...baseEntry, hasUnsavedEdits: true },
        now,
        thresholdMs,
      ),
    ).toBe(false);

    expect(
      isIdleHibernationCandidate(
        { ...baseEntry, hasUnsavedEdits: false },
        now,
        thresholdMs,
      ),
    ).toBe(true);
  });

  test("confirmUnsavedHibernate prompts when dirty, focuses on cancel, and allows proceed", () => {
    const dummyWin = {} as Electron.BrowserWindow;
    let promptCalls = 0;
    let focusedId: string | null = null;

    const cleanRes = confirmUnsavedHibernate(
      {
        profile: { id: "p-clean", name: "Clean" },
        window: dummyWin,
        hasUnsavedEdits: false,
      },
      {
        showMessageBoxSync: () => {
          promptCalls += 1;
          return 0;
        },
        focusWindow: (id) => {
          focusedId = id;
          return true;
        },
      },
    );
    expect(cleanRes).toEqual({ ok: true });
    expect(promptCalls).toBe(0);

    const cancelRes = confirmUnsavedHibernate(
      {
        profile: { id: "p-dirty", name: "Dirty Host" },
        window: dummyWin,
        hasUnsavedEdits: true,
      },
      {
        showMessageBoxSync: () => {
          promptCalls += 1;
          return 0;
        },
        focusWindow: (id) => {
          focusedId = id;
          return true;
        },
      },
    );
    expect(promptCalls).toBe(1);
    expect(focusedId as string | null).toBe("p-dirty");
    expect(cancelRes.ok).toBe(false);
    expect(cancelRes.error).toContain("未保存");

    focusedId = null;
    const proceedRes = confirmUnsavedHibernate(
      {
        profile: { id: "p-dirty", name: "Dirty Host" },
        window: dummyWin,
        hasUnsavedEdits: true,
      },
      {
        showMessageBoxSync: () => {
          promptCalls += 1;
          return 1;
        },
        focusWindow: (id) => {
          focusedId = id;
          return true;
        },
      },
    );
    expect(promptCalls).toBe(2);
    expect(focusedId).toBeNull();
    expect(proceedRes).toEqual({ ok: true });
  });
});

test("managed browser links pair on the matching gateway without exposing the bearer", async () => {
  let calls = 0;
  const server = Bun.serve({
    hostname: "127.0.0.1", port: 0,
    fetch(req) {
      calls++;
      if (new URL(req.url).pathname !== "/api/auth/pair-code" || req.method !== "POST" ||
          req.headers.get("authorization") !== "Bearer test-secret") return new Response(null, { status: 401 });
      return Response.json({ code: "short-lived" });
    },
  });
  try {
    const origin = server.url.origin;
    const target = origin + "/?session=123#message";
    const paired = new URL(await browserGatewayUrl(origin, target, "test-secret"));
    expect(paired.searchParams.get("pair")).toBe("short-lived");
    expect(paired.searchParams.get("desktop_target")).toBe(target);
    expect(paired.href).not.toContain("test-secret");
    const external = "https://example.com/";
    expect(await browserGatewayUrl(origin, external, "test-secret")).toBe(external);
    expect(calls).toBe(1);
  } finally {
    server.stop(true);
  }
});
