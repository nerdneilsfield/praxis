import { expect, test } from "bun:test";
import {
  EMPTY_TERMINAL_SIZE_CLAIM,
  blurTerminalSizeClaim,
  claimTerminalSize,
  focusTerminalSizeClaim,
  isTerminalSizeClaimCurrent,
  planTerminalSizeClaim,
  terminalSizeNeedsClaim,
} from "./terminalSizeClaim";

test("attaching and background layout changes fit locally without resizing the PTY", () => {
  const attached = planTerminalSizeClaim(EMPTY_TERMINAL_SIZE_CLAIM, {
    size: { cols: 120, rows: 40 },
  });
  expect(attached.send).toBeNull();
  expect(attached.state).toEqual(EMPTY_TERMINAL_SIZE_CLAIM);

  const background = planTerminalSizeClaim(
    { focused: false, lastSent: { cols: 80, rows: 24 }, generation: 2 },
    { size: { cols: 40, rows: 30 }, force: true },
  );
  // Even a forced claim carries no authority unless this panel is focused.
  expect(background.send).toBeNull();
});

test("focus or tap claims the current size even when unchanged", () => {
  const first = claimTerminalSize(EMPTY_TERMINAL_SIZE_CLAIM, { cols: 80, rows: 24 });
  expect(first.state.focused).toBe(true);
  expect(first.state.lastSent).toEqual({ cols: 80, rows: 24 });
  expect(first.send).toEqual({ cols: 80, rows: 24 });

  const again = claimTerminalSize(first.state, { cols: 80, rows: 24 });
  expect(again.send).toEqual({ cols: 80, rows: 24 });
  expect(again.state.generation).toBe(first.state.generation + 1);
});

test("the focused viewport sends only genuine size changes", () => {
  const focused = focusTerminalSizeClaim(EMPTY_TERMINAL_SIZE_CLAIM);
  const grown = planTerminalSizeClaim(focused, {
    size: { cols: 100, rows: 30 },
  });
  expect(grown.send).toEqual({ cols: 100, rows: 30 });

  const same = planTerminalSizeClaim(grown.state, {
    size: { cols: 100, rows: 30 },
  });
  expect(same.send).toBeNull();
  expect(same.state).toEqual(grown.state);
});

test("blur cancels old timers and background changes no longer send", () => {
  const claimed = claimTerminalSize(EMPTY_TERMINAL_SIZE_CLAIM, { cols: 90, rows: 28 });
  const pendingGeneration = claimed.state.generation;
  const blurred = blurTerminalSizeClaim(claimed.state);
  expect(blurred.focused).toBe(false);
  expect(isTerminalSizeClaimCurrent(blurred, pendingGeneration)).toBe(false);

  const late = planTerminalSizeClaim(blurred, {
    size: { cols: 120, rows: 40 },
  });
  expect(late.send).toBeNull();
  expect(late.state.lastSent).toEqual({ cols: 90, rows: 28 });
});

test("a refocused panel reclaims its new viewport and ignores invalid sizes", () => {
  const claimed = claimTerminalSize(EMPTY_TERMINAL_SIZE_CLAIM, { cols: 80, rows: 24 });
  const blurred = blurTerminalSizeClaim(claimed.state);
  const refocused = focusTerminalSizeClaim(blurred);
  const resized = planTerminalSizeClaim(refocused, {
    size: { cols: 50, rows: 20 },
  });
  expect(resized.send).toEqual({ cols: 50, rows: 20 });
  expect(resized.state.focused).toBe(true);

  const invalid = planTerminalSizeClaim(resized.state, {
    size: { cols: 0, rows: 20 },
    force: true,
  });
  expect(invalid.send).toBeNull();
  expect(invalid.state).toEqual(resized.state);
});

test("input reclaims when a background fit changed the local grid", () => {
  const claimed = claimTerminalSize(EMPTY_TERMINAL_SIZE_CLAIM, {
    cols: 80,
    rows: 24,
  }).state;
  expect(terminalSizeNeedsClaim(claimed, { cols: 80, rows: 24 })).toBe(false);
  expect(terminalSizeNeedsClaim(claimed, { cols: 100, rows: 30 })).toBe(true);

  const blurred = blurTerminalSizeClaim(claimed);
  expect(terminalSizeNeedsClaim(blurred, { cols: 80, rows: 24 })).toBe(true);
  expect(terminalSizeNeedsClaim(claimed, { cols: 0, rows: 24 })).toBe(false);
});

test("window blur drops ownership and a later focus claim uses the new size", () => {
  const focused = claimTerminalSize(EMPTY_TERMINAL_SIZE_CLAIM, {
    cols: 80,
    rows: 24,
  }).state;
  const blurred = blurTerminalSizeClaim(focused);
  const background = planTerminalSizeClaim(blurred, {
    size: { cols: 120, rows: 40 },
  });
  expect(background.send).toBeNull();
  expect(background.state).toEqual(blurred);

  const reclaimed = claimTerminalSize(background.state, { cols: 120, rows: 40 });
  expect(reclaimed.send).toEqual({ cols: 120, rows: 40 });
  expect(reclaimed.state.focused).toBe(true);
});
