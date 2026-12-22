import { afterEach, describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { resolveBinary } from "./binary";
import { buildGatewayEnv, STRIPPED_GATEWAY_ENV_VARS } from "./gateway";
import {
  assertLocalFileAccess,
  LOCAL_ONLY_ERROR,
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
import { parseSshConfig } from "./sshConfig";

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
