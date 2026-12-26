import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const desktopRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);
const sourcePath = path.join(desktopRoot, "src", "shared", "bridge.ts");
const targetPath = path.resolve(
  desktopRoot,
  "..",
  "web",
  "src",
  "types",
  "desktop-bridge.d.ts",
);

const banner =
  "// AUTO-GENERATED from desktop/src/shared/bridge.ts. Run `bun run gen:bridge` in desktop/ to refresh.\n";

export function renderDesktopBridgeDeclaration() {
  return `${banner}${fs.readFileSync(sourcePath, "utf8")}`;
}

const invokedPath = process.argv[1] ? path.resolve(process.argv[1]) : "";
if (invokedPath === fileURLToPath(import.meta.url)) {
  const expected = renderDesktopBridgeDeclaration();
  if (process.argv.includes("--check")) {
    const actual = fs.existsSync(targetPath)
      ? fs.readFileSync(targetPath, "utf8")
      : "";
    if (actual !== expected) {
      console.error(
        `Desktop bridge declaration is stale: ${targetPath}\nRun \`bun run gen:bridge\` in desktop/.`,
      );
      process.exit(1);
    }
    console.log(`Desktop bridge declaration is up to date: ${targetPath}`);
  } else {
    fs.writeFileSync(targetPath, expected, "utf8");
    console.log(`Generated ${targetPath}`);
  }
}
