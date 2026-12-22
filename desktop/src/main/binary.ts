import fs from "node:fs";
import path from "node:path";

export interface BinaryResolveOptions {
  profileBinaryPath?: string;
  platform?: NodeJS.Platform;
  isPackaged?: boolean;
  desktopRoot?: string;
  resourcesPath?: string;
  existsSync?: (candidatePath: string) => boolean;
}

export function bundledBinaryName(platform: NodeJS.Platform): string {
  return platform === "win32" ? "praxis-remote.exe" : "praxis";
}

export function devBinaryName(platform: NodeJS.Platform): string {
  return platform === "win32" ? "praxis.exe" : "praxis";
}

function defaultExistsSync(candidatePath: string): boolean {
  try {
    return fs.statSync(candidatePath).isFile();
  } catch {
    return false;
  }
}

export function resolveBinary(options: BinaryResolveOptions = {}): string {
  const platform = options.platform ?? process.platform;
  const isPackaged = options.isPackaged ?? false;
  const desktopRoot = options.desktopRoot ?? path.resolve(__dirname, "../..");
  const resourcesPath =
    options.resourcesPath ?? process.resourcesPath ?? path.join(desktopRoot, "resources");
  const exists = options.existsSync ?? defaultExistsSync;

  const customPath = options.profileBinaryPath?.trim();
  if (customPath) {
    const resolvedCustom = path.resolve(customPath);
    if (!exists(resolvedCustom)) {
      throw new Error(`指定的 praxis 二进制文件不存在: ${resolvedCustom}`);
    }
    return resolvedCustom;
  }

  const checked: string[] = [];

  if (!isPackaged) {
    const devCandidate = path.resolve(
      desktopRoot,
      "..",
      "target",
      "debug",
      devBinaryName(platform),
    );
    checked.push(devCandidate);
    if (exists(devCandidate)) {
      return devCandidate;
    }
  }

  const bundledCandidate = isPackaged
    ? path.join(resourcesPath, "bin", bundledBinaryName(platform))
    : path.join(desktopRoot, "resources", "bin", bundledBinaryName(platform));
  checked.push(bundledCandidate);
  if (exists(bundledCandidate)) {
    return bundledCandidate;
  }

  throw new Error(
    `未找到可用的 praxis 二进制文件（已检查: ${checked.join(", ")}；桌面端不扫描系统 PATH）`,
  );
}
