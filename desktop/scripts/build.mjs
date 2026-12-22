import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(__dirname, "..");
const distDir = path.join(desktopRoot, "dist");
const hubOutDir = path.join(distDir, "hub");

const tscBin = path.join(
  desktopRoot,
  "node_modules",
  ".bin",
  process.platform === "win32" ? "tsc.cmd" : "tsc",
);

fs.rmSync(distDir, { recursive: true, force: true });
execFileSync(tscBin, ["-p", path.join(desktopRoot, "tsconfig.json")], {
  cwd: desktopRoot,
  stdio: "inherit",
});

// Remove test artifacts from dist output so packaged app stays minimal.
for (const entry of fs.readdirSync(path.join(distDir, "main"))) {
  if (entry.endsWith(".test.js")) {
    fs.rmSync(path.join(distDir, "main", entry), { force: true });
  }
}

fs.mkdirSync(hubOutDir, { recursive: true });
fs.copyFileSync(
  path.join(desktopRoot, "src", "hub", "index.html"),
  path.join(hubOutDir, "index.html"),
);
fs.copyFileSync(
  path.join(desktopRoot, "src", "hub", "hub.css"),
  path.join(hubOutDir, "hub.css"),
);

// Bundle hub.ts cleanly for browser/file:// renderer without CommonJS globals.
execFileSync(
  "bun",
  [
    "build",
    path.join(desktopRoot, "src", "hub", "hub.ts"),
    "--outfile",
    path.join(hubOutDir, "hub.js"),
    "--target",
    "browser",
    "--format",
    "iife",
  ],
  {
    cwd: desktopRoot,
    stdio: "inherit",
  },
);
