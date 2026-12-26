import { expect, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";
import { renderDesktopBridgeDeclaration } from "../../../desktop/scripts/gen-bridge-types.mjs";

test("web desktop bridge declaration matches the desktop contract source", () => {
  const generatedPath = path.join(import.meta.dirname, "desktop-bridge.d.ts");
  expect(fs.readFileSync(generatedPath, "utf8")).toBe(
    renderDesktopBridgeDeclaration(),
  );
});
