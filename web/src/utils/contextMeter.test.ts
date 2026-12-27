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

test("an empty response uses the snapshot and an explicit reset clears the reading", () => {
  const snapshot = { measured_input_tokens: 30, context_window: 60 };
  expect(contextMeter({}, snapshot, null).pct).toBe(50);
  expect(contextMeter({ measured_input_tokens: null }, snapshot, 60).pct).toBeNull();
});
