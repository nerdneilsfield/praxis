export interface TerminalSize {
  cols: number;
  rows: number;
}

export interface TerminalSizeClaimState {
  focused: boolean;
  lastSent: TerminalSize | null;
  generation: number;
}

export const EMPTY_TERMINAL_SIZE_CLAIM: TerminalSizeClaimState = {
  focused: false,
  lastSent: null,
  generation: 0,
};

/** Marks this panel as the interacting end and invalidates pending resize timers. */
export function focusTerminalSizeClaim(
  state: TerminalSizeClaimState,
): TerminalSizeClaimState {
  return { ...state, focused: true, generation: state.generation + 1 };
}

/** Stops remote size updates and invalidates timers scheduled before blur. */
export function blurTerminalSizeClaim(
  state: TerminalSizeClaimState,
): TerminalSizeClaimState {
  if (!state.focused) return state;
  return { ...state, focused: false, generation: state.generation + 1 };
}

/**
 * Passive clients (attached, restored, refitted in the background) fit locally
 * without sending a resize. Only the focused end sends, and an unchanged
 * focused viewport is skipped unless it is an explicit focus/tap claim.
 */
export function planTerminalSizeClaim(
  state: TerminalSizeClaimState,
  input: { size: TerminalSize; force?: boolean },
): { state: TerminalSizeClaimState; send: TerminalSize | null } {
  const { cols, rows } = input.size;
  if (
    !Number.isFinite(cols) ||
    !Number.isFinite(rows) ||
    cols <= 0 ||
    rows <= 0
  ) {
    return { state, send: null };
  }
  if (!state.focused) {
    return { state, send: null };
  }
  const changed =
    !state.lastSent ||
    state.lastSent.cols !== cols ||
    state.lastSent.rows !== rows;
  if (!changed && !input.force) {
    return { state, send: null };
  }
  const size = { cols, rows };
  return {
    state: { ...state, lastSent: size },
    send: size,
  };
}

/** Explicit focus or pointer interaction claims the current measured size. */
export function claimTerminalSize(
  state: TerminalSizeClaimState,
  size: TerminalSize,
): { state: TerminalSizeClaimState; send: TerminalSize | null } {
  const focused = focusTerminalSizeClaim(state);
  return planTerminalSizeClaim(focused, { size, force: true });
}

export function isTerminalSizeClaimCurrent(
  state: TerminalSizeClaimState,
  generation: number,
): boolean {
  return state.generation === generation;
}

/** Input must reclaim when this panel is blurred or its local grid outgrew lastSent. */
export function terminalSizeNeedsClaim(
  state: TerminalSizeClaimState,
  size: TerminalSize,
): boolean {
  if (
    !Number.isFinite(size.cols) ||
    !Number.isFinite(size.rows) ||
    size.cols <= 0 ||
    size.rows <= 0
  ) {
    return false;
  }
  if (!state.focused) return true;
  return (
    !state.lastSent ||
    state.lastSent.cols !== size.cols ||
    state.lastSent.rows !== size.rows
  );
}
