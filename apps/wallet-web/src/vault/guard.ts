// Wrong-password backoff in the browser (docs/WALLET.md, "Password attempts"): walletd's schedule. Three
// wrong passwords in a row cost nothing more than the key derivation; then each one makes the next try wait
// 1 s, 2 s, 4 s … up to 60 s. A try during a wait is refused (-52) without looking at the password.
//
// The record lives in the vault's `guard` store, in plain (it is read before any unlock). It is written
// BEFORE the key derivation runs, counting the try as wrong: a tab closed or reloaded during the derivation
// has spent its try. A right password then clears it. Whoever can write this browser's storage can reset
// it: it slows guessing in the page only (the wallet file's Argon2id cost is what protects it elsewhere).

export interface Guard {
  failures: number;
  /** No try is looked at before this (wall clock, ms). */
  waitUntil: number;
}

export const FREE_ATTEMPTS = 3;
export const MAX_WAIT_SECS = 60;

export const CLEAR: Guard = { failures: 0, waitUntil: 0 };

/** Seconds the next try waits after `failures` wrong passwords in a row (0: none), as walletd's `wait_after`:
 * the first three tries are free, the fourth waits 1 s, the fifth 2 s, and so on. */
export function waitAfter(failures: number): number {
  if (failures < FREE_ATTEMPTS) return 0;
  return Math.min(2 ** (failures - FREE_ATTEMPTS), MAX_WAIT_SECS);
}

export type Before = { refused: true; waitSecs: number } | { refused: false; pessimistic: Guard };

/** Before a try at `now` (ms): refused during a wait, else the record to write first (the try counted wrong). */
export function beforeTry(g: Guard, now: number): Before {
  if (now < g.waitUntil) return { refused: true, waitSecs: Math.max(1, Math.ceil((g.waitUntil - now) / 1000)) };
  const failures = g.failures + 1;
  return { refused: false, pessimistic: { failures, waitUntil: now + waitAfter(failures) * 1000 } };
}
