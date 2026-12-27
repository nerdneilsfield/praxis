import { expect, test } from "bun:test";
import { contextMeter } from "./contextMeter";

test("unknown context, a measured zero and an overfull prompt remain distinct", () => {
  expect(contextMeter({}, undefined, 400_000).pct).toBeNull();
  const zero = contextMeter(undefined, { measured_input_tokens: 0 }, 80_000);
  expect([zero.pct, zero.label]).toEqual([0, "实测"]);
  const full = contextMeter({ estimated_tokens: 42_000, measured_input_tokens: 39_000,
    effective_context_window: 40_000 }, undefined, 80_000);
  expect([full.pct, full.fill, full.label]).toEqual([105, 1, "估算"]);
});
