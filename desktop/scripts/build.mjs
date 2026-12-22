import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(__dirname, "..");
const distDir = path.join(desktopRoot, "dist");
const hubOutDir = path.join(distDir, "hub");

const startedAt = performance.now();
fs.rmSync(distDir, { recursive: true, force: true });
fs.mkdirSync(hubOutDir, { recursive: true });

const results = await Promise.all([
  Bun.build({
    entrypoints: [path.join(desktopRoot, "src", "main", "index.ts")],
    outdir: path.join(distDir, "main"),
    target: "node",
    format: "cjs",
    external: ["electron"],
    sourcemap: "none",
  }),
  Bun.build({
    entrypoints: [
      path.join(desktopRoot, "src", "preload", "index.ts"),
      path.join(desktopRoot, "src", "preload", "hub.ts"),
    ],
    outdir: path.join(distDir, "preload"),
    target: "node",
    format: "cjs",
    external: ["electron"],
    sourcemap: "none",
  }),
  Bun.build({
    entrypoints: [path.join(desktopRoot, "src", "hub", "hub.ts")],
    outdir: hubOutDir,
    target: "browser",
    format: "iife",
    minify: true,
    sourcemap: "none",
  }),
]);

for (const res of results) {
  if (!res.success) {
    for (const log of res.logs) {
      console.error(log);
    }
    process.exit(1);
  }
}

fs.copyFileSync(
  path.join(desktopRoot, "src", "hub", "index.html"),
  path.join(hubOutDir, "index.html"),
);
fs.copyFileSync(
  path.join(desktopRoot, "src", "hub", "hub.css"),
  path.join(hubOutDir, "hub.css"),
);

const elapsed = Math.round(performance.now() - startedAt);
console.log(`Built desktop bundles into dist/ in ${elapsed}ms`);
