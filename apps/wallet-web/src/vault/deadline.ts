// The vault's auto-lock, as the worker enforces it (docs/WALLET.md, "The browser wallet"): signing locks
// after `idleMs` without use or 60 s hidden, and the vault closes after 15 min hidden. The page reports use
// and visibility; page timers are only a convenience (a hidden tab's are throttled), so the worker checks
// these deadlines itself before every message, on every resume and on every sync tick.
//
// Elapsed time is the larger of the wall clock's and the monotonic clock's differences, so neither a sleep
// (the monotonic clock may stop) nor a clock set back (the wall clock jumps) extends a session.

/** A moment on both clocks: `Date.now()` and `performance.now()`, in ms. */
export interface Moment {
  wall: number;
  mono: number;
}

export type Due = "none" | "lock" | "close";

export const HIDDEN_LOCK_MS = 60_000;
export const HIDDEN_CLOSE_MS = 15 * 60_000;
export const DEFAULT_IDLE_MS = 5 * 60_000;
export const MAX_IDLE_MS = 60 * 60_000;

function since(from: Moment, now: Moment): number {
  return Math.max(now.wall - from.wall, now.mono - from.mono, 0);
}

export class Deadlines {
  /** Elapsed time counts this many times over: 1, except in the end-to-end tests' regtest build. */
  private scale = 1;
  private idleMs: number;
  private lastActivity: Moment;
  private hiddenSince: Moment | null = null;

  constructor(now: Moment, idleMs = DEFAULT_IDLE_MS) {
    this.idleMs = Deadlines.clampIdle(idleMs);
    this.lastActivity = now;
  }

  /** An idle time between 1 and 60 minutes. */
  static clampIdle(ms: number): number {
    return Math.min(Math.max(Number.isFinite(ms) ? ms : DEFAULT_IDLE_MS, 60_000), MAX_IDLE_MS);
  }

  setIdle(ms: number): void {
    this.idleMs = Deadlines.clampIdle(ms);
  }

  /** Run the clock `n` times faster (the worker allows it only on regtest, for the end-to-end tests). */
  setScale(n: number): void {
    this.scale = Number.isFinite(n) && n >= 1 ? n : 1;
  }

  private elapsed(from: Moment, now: Moment): number {
    return since(from, now) * this.scale;
  }

  get idle(): number {
    return this.idleMs;
  }

  /** The person used the page. */
  touch(now: Moment): void {
    this.lastActivity = now;
  }

  /** The page was hidden (kept from the first report while hidden). */
  hidden(now: Moment): void {
    this.hiddenSince ??= now;
  }

  /** The page is visible again: the deadlines are checked first, by the caller, then this clears the hidden time. */
  visible(): void {
    this.hiddenSince = null;
  }

  /** What is due now: close (15 min hidden), lock (idle, or 60 s hidden), or nothing. */
  due(now: Moment): Due {
    if (this.hiddenSince) {
      const hidden = this.elapsed(this.hiddenSince, now);
      if (hidden >= HIDDEN_CLOSE_MS) return "close";
      if (hidden >= HIDDEN_LOCK_MS) return "lock";
    }
    return this.elapsed(this.lastActivity, now) >= this.idleMs ? "lock" : "none";
  }

  /** Whole seconds until signing locks (0 when it is due). */
  signingLeftSecs(now: Moment): number {
    let left = this.idleMs - this.elapsed(this.lastActivity, now);
    if (this.hiddenSince) left = Math.min(left, HIDDEN_LOCK_MS - this.elapsed(this.hiddenSince, now));
    return Math.max(0, Math.ceil(left / 1000));
  }
}
