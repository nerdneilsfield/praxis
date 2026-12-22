export type SoundKind = "done" | "decision" | "error" | "forum" | "info";

interface AudioContextLike {
  state: AudioContextState;
  currentTime: number;
  destination: AudioDestinationNode;
  resume: () => Promise<void>;
  createOscillator: () => OscillatorNode;
  createGain: () => GainNode;
}

type AudioContextCtor = new () => AudioContextLike;

let sharedCtx: AudioContextLike | null = null;
let unlockInstalled = false;
const lastPlayedAt: Partial<Record<SoundKind, number>> = {};

const COOLDOWN_MS = 350;
const DEFAULT_VOLUME = 0.55;

function clampVolume(volume?: number): number {
  if (typeof volume !== "number" || Number.isNaN(volume)) return DEFAULT_VOLUME;
  return Math.max(0.05, Math.min(1.0, volume));
}

function getAudioContextCtor(): AudioContextCtor | null {
  if (typeof window === "undefined") return null;
  const w = window as unknown as {
    AudioContext?: AudioContextCtor;
    webkitAudioContext?: AudioContextCtor;
  };
  return w.AudioContext ?? w.webkitAudioContext ?? null;
}

function ensureAudioContext(): AudioContextLike | null {
  try {
    if (sharedCtx?.state === "closed") {
      sharedCtx = null;
    }
    if (sharedCtx) return sharedCtx;
    const Ctor = getAudioContextCtor();
    if (!Ctor) return null;
    sharedCtx = new Ctor();
    return sharedCtx;
  } catch {
    return null;
  }
}

/**
 * Registers gesture listeners (`pointerdown`, `touchend`, `keydown`, `click`)
 * to unlock Web Audio and keeps them active until `ctx.state === "running"`.
 */
export function installAudioUnlock(): void {
  if (unlockInstalled || typeof window === "undefined" || typeof document === "undefined") {
    return;
  }
  unlockInstalled = true;

  const removeListeners = () => {
    document.removeEventListener("pointerdown", unlock, true);
    document.removeEventListener("touchend", unlock, true);
    document.removeEventListener("keydown", unlock, true);
    document.removeEventListener("click", unlock, true);
  };

  const unlock = () => {
    try {
      const ctx = ensureAudioContext();
      if (!ctx) return;
      if (ctx.state === "running") {
        removeListeners();
        return;
      }
      if (typeof ctx.resume === "function") {
        void ctx
          .resume()
          .then(() => {
            if (ctx.state === "running") {
              removeListeners();
            }
          })
          .catch(() => {});
      }
    } catch {
      // Ignore audio unlock errors on restricted environments.
    }
  };

  document.addEventListener("pointerdown", unlock, { capture: true, passive: true });
  document.addEventListener("touchend", unlock, { capture: true, passive: true });
  document.addEventListener("keydown", unlock, { capture: true, passive: true });
  document.addEventListener("click", unlock, { capture: true, passive: true });
}

interface ToneStep {
  freq: number;
  offsetSec: number;
  durationSec: number;
  type: OscillatorType;
  gainScale: number;
  attackSec?: number;
}

function scheduleTone(ctx: AudioContextLike, baseTime: number, volume: number, step: ToneStep): void {
  const osc = ctx.createOscillator();
  const gain = ctx.createGain();
  const start = baseTime + step.offsetSec;
  const attack = Math.min(step.attackSec ?? 0.012, step.durationSec * 0.35);
  const peak = Math.max(0.002, volume * step.gainScale);
  const end = start + step.durationSec;

  osc.type = step.type;
  osc.frequency.setValueAtTime(step.freq, start);

  gain.gain.setValueAtTime(0.0001, start);
  gain.gain.linearRampToValueAtTime(peak, start + attack);
  gain.gain.exponentialRampToValueAtTime(0.0001, end);

  osc.connect(gain);
  gain.connect(ctx.destination);

  osc.start(start);
  osc.stop(end + 0.02);
}

const SOUND_PATTERNS: Record<SoundKind, ToneStep[]> = {
  // Gentle two-note rising wind chime (C5 -> G5, ~0.26s)
  done: [
    { freq: 523.25, offsetSec: 0, durationSec: 0.14, type: "sine", gainScale: 0.2, attackSec: 0.012 },
    { freq: 783.99, offsetSec: 0.08, durationSec: 0.18, type: "sine", gainScale: 0.22, attackSec: 0.012 },
  ],
  // Clear soft double-tap reminder (E5 -> A5, ~0.34s)
  decision: [
    { freq: 659.25, offsetSec: 0, durationSec: 0.13, type: "triangle", gainScale: 0.18, attackSec: 0.01 },
    { freq: 880.0, offsetSec: 0.16, durationSec: 0.18, type: "sine", gainScale: 0.22, attackSec: 0.01 },
  ],
  // Low steady two-tone alert (D4 -> B3, ~0.30s)
  error: [
    { freq: 293.66, offsetSec: 0, durationSec: 0.14, type: "triangle", gainScale: 0.2, attackSec: 0.012 },
    { freq: 246.94, offsetSec: 0.12, durationSec: 0.18, type: "triangle", gainScale: 0.18, attackSec: 0.012 },
  ],
  // Crisp mokugyo / water-drop tap (A5 -> D6, ~0.20s)
  forum: [
    { freq: 880.0, offsetSec: 0, durationSec: 0.08, type: "sine", gainScale: 0.18, attackSec: 0.006 },
    { freq: 1174.66, offsetSec: 0.065, durationSec: 0.135, type: "sine", gainScale: 0.2, attackSec: 0.006 },
  ],
  // Crisp single chime (G5, ~0.16s)
  info: [
    { freq: 783.99, offsetSec: 0, durationSec: 0.16, type: "sine", gainScale: 0.2, attackSec: 0.01 },
  ],
};

function schedulePattern(ctx: AudioContextLike, kind: SoundKind, volume: number): void {
  const steps = SOUND_PATTERNS[kind];
  const baseTime = ctx.currentTime + 0.01;
  for (const step of steps) {
    scheduleTone(ctx, baseTime, volume, step);
  }
}

/**
 * Plays a short, restrained Web Audio synthesized cue without external audio assets.
 * Silently degrades in unsupported environments (e.g., jsdom).
 */
export function playSound(kind: SoundKind, opts?: { volume?: number; force?: boolean }): void {
  try {
    const now = typeof performance !== "undefined" ? performance.now() : Date.now();
    const prev = lastPlayedAt[kind];
    if (!opts?.force && prev !== undefined && now - prev < COOLDOWN_MS) {
      return;
    }

    const ctx = ensureAudioContext();
    if (!ctx) return;

    const volume = clampVolume(opts?.volume);

    if (ctx.state !== "running") {
      if (!opts?.force) {
        return;
      }
      lastPlayedAt[kind] = now;
      if (typeof ctx.resume === "function") {
        void ctx
          .resume()
          .then(() => {
            if (ctx.state === "running") {
              schedulePattern(ctx, kind, volume);
            }
          })
          .catch(() => {});
      }
      return;
    }

    lastPlayedAt[kind] = now;
    schedulePattern(ctx, kind, volume);
  } catch {
    // Graceful no-op if Web Audio fails or is unavailable.
  }
}
