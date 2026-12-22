import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(__dirname, "..");

const VALID_TARGETS = new Set([
  "darwin-arm64",
  "darwin-x64",
  "linux-x64",
  "win32-x64",
]);

function parseArgs(argv) {
  let target = `${process.platform}-${process.arch}`;
  let from = "";
  let force = false;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--target" && i + 1 < argv.length) {
      target = argv[++i];
    } else if (arg.startsWith("--target=")) {
      target = arg.slice("--target=".length);
    } else if (arg === "--from" && i + 1 < argv.length) {
      from = argv[++i];
    } else if (arg.startsWith("--from=")) {
      from = arg.slice("--from=".length);
    } else if (arg === "--force" || arg === "-f") {
      force = true;
    } else if (arg === "--help" || arg === "-h") {
      console.log(
        "Usage: node scripts/stage-bin.mjs [--target <darwin-arm64|darwin-x64|linux-x64|win32-x64>] [--from <dir-or-archive>] [--force]",
      );
      process.exit(0);
    }
  }
  return { target, from, force };
}

function expectedDestName(target) {
  return target.startsWith("win32-") ? "praxis-remote.exe" : "praxis";
}

function candidateNamesForTarget(target) {
  if (target.startsWith("win32-")) {
    return ["praxis-remote.exe", "praxis.exe"];
  }
  return ["praxis"];
}

function findFileRecursive(rootDir, candidateNames) {
  const queue = [rootDir];
  while (queue.length > 0) {
    const current = queue.shift();
    const entries = fs.readdirSync(current, { withFileTypes: true });
    for (const name of candidateNames) {
      const hit = entries.find((e) => e.isFile() && e.name === name);
      if (hit) {
        return path.join(current, hit.name);
      }
    }
    for (const entry of entries) {
      if (entry.isDirectory()) {
        queue.push(path.join(current, entry.name));
      }
    }
  }
  return null;
}

function extractArchive(archivePath, extractDir) {
  const lower = archivePath.toLowerCase();
  if (lower.endsWith(".tar.gz") || lower.endsWith(".tgz")) {
    execFileSync("tar", ["-xzf", archivePath, "-C", extractDir], {
      stdio: "inherit",
    });
    return;
  }
  if (lower.endsWith(".zip")) {
    if (process.platform === "win32") {
      execFileSync(
        "powershell",
        [
          "-NoProfile",
          "-Command",
          `Expand-Archive -LiteralPath '${archivePath.replace(/'/g, "''")}' -DestinationPath '${extractDir.replace(/'/g, "''")}' -Force`,
        ],
        { stdio: "inherit" },
      );
    } else {
      execFileSync("unzip", ["-q", archivePath, "-d", extractDir], {
        stdio: "inherit",
      });
    }
    return;
  }
  throw new Error(`Unsupported archive format: ${archivePath}`);
}

function main() {
  const { target, from, force } = parseArgs(process.argv.slice(2));
  if (!VALID_TARGETS.has(target)) {
    throw new Error(
      `Unsupported --target "${target}". Expected one of: ${Array.from(VALID_TARGETS).join(", ")}`,
    );
  }

  const destName = expectedDestName(target);
  const candidates = candidateNamesForTarget(target);
  const destDir = path.join(desktopRoot, "resources", "bin");
  const destPath = path.join(destDir, destName);

  const defaultFrom = path.resolve(
    desktopRoot,
    "..",
    "target",
    "release",
    target.startsWith("win32-") ? "praxis.exe" : "praxis",
  );
  const sourcePath = path.resolve(from || defaultFrom);

  if (!fs.existsSync(sourcePath)) {
    throw new Error(`Source binary/directory/archive does not exist: ${sourcePath}`);
  }

  let tempDir = null;
  try {
    let locatedBinary = null;
    const stat = fs.statSync(sourcePath);

    if (stat.isDirectory()) {
      locatedBinary = findFileRecursive(sourcePath, candidates);
    } else if (
      sourcePath.toLowerCase().endsWith(".tar.gz") ||
      sourcePath.toLowerCase().endsWith(".tgz") ||
      sourcePath.toLowerCase().endsWith(".zip")
    ) {
      tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "praxis-stage-"));
      extractArchive(sourcePath, tempDir);
      locatedBinary = findFileRecursive(tempDir, candidates);
    } else if (stat.isFile()) {
      locatedBinary = sourcePath;
    }

    if (!locatedBinary) {
      throw new Error(
        `Could not locate ${candidates.join(" or ")} inside ${sourcePath}`,
      );
    }

    fs.mkdirSync(destDir, { recursive: true });
    for (const oldFile of fs.readdirSync(destDir)) {
      if (oldFile !== destName) {
        fs.rmSync(path.join(destDir, oldFile), { force: true });
      }
    }
    const srcStat = fs.statSync(locatedBinary);
    let unchanged = false;
    if (!force && fs.existsSync(destPath)) {
      const dstStat = fs.statSync(destPath);
      unchanged =
        dstStat.size === srcStat.size &&
        Math.trunc(dstStat.mtimeMs) === Math.trunc(srcStat.mtimeMs);
    }
    if (unchanged) {
      console.log(`Stage up-to-date: ${destPath} (${srcStat.size} bytes)`);
    } else {
      fs.copyFileSync(locatedBinary, destPath);
      fs.chmodSync(destPath, 0o755);
      fs.utimesSync(destPath, srcStat.atime, srcStat.mtime);
      console.log(`Staged ${locatedBinary} -> ${destPath} (0755)`);
    }
  } finally {
    if (tempDir) {
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  }
}

main();
