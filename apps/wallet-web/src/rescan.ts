// "Look further for payments" (Settings): a rescan with a wider address window (SPEC [WAL-5]),
// and where it stands, read from getwalletinfo.
import type { WalletInfo } from "./api";
import { t } from "./i18n/t";

type Loaded = Extract<WalletInfo, { loaded: true }>;

/** The smallest window there is: the [WAL-5] minimum of unused addresses past the last used one. */
export const MIN_GAP = 20;

/** The window offered first: 1,000, or twice the window already kept, never above the maximum. */
export function suggestedGap(info: Pick<Loaded, "gap_window" | "gap_window_max">): number {
  return Math.min(info.gap_window_max, Math.max(1000, info.gap_window * 2));
}

/** The window typed in, checked: a whole number from MIN_GAP to `max`, or why it is not. */
export function parseGap(text: string, max: number): { gap: number } | { error: string } {
  const s = text.trim();
  const n = /^\d+$/.test(s) ? Number(s) : Number.NaN;
  if (!Number.isSafeInteger(n) || n < MIN_GAP || n > max) {
    return { error: t("rescan.enter_a_whole_number_from_min_to_max", { min: MIN_GAP, max }) };
  }
  return { gap: n };
}

/** Where a rescan started at `startedAt` (ms) stands, by the wallet info fetched at `fetchedAt`. */
export type ScanProgress =
  /** No info fetched since the rescan began yet. */
  | { state: "starting" }
  /** Scanning: `at` of the blocks from the birth height to the node's tip, as a percentage. */
  | { state: "scanning"; at: number | null; tip: number | null; percent: number }
  /** It found payments further on than the keys it could make while locked: unlock to go on. */
  | { state: "needs_unlock" }
  | { state: "done"; tip: number };

export function scanProgress(info: Loaded, fetchedAt: number, startedAt: number): ScanProgress {
  if (fetchedAt <= startedAt) return { state: "starting" };
  if (info.gap_exceeded) return { state: "needs_unlock" };
  const tip = info.node_height;
  const at = info.synced_height;
  if (tip !== null && at !== null && at >= tip) return { state: "done", tip };
  const span = tip === null ? 0 : tip - info.birth_height + 1;
  const scanned = at === null ? 0 : at - info.birth_height + 1;
  // Never 100 before it is done: the last block is counted only when the scan is at the tip.
  const percent = span > 0 ? Math.min(99, Math.max(0, Math.floor((scanned * 100) / span))) : 0;
  return { state: "scanning", at, tip, percent };
}
