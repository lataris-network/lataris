// How long a restore's scan may take (security review C, L3). The scan keeps the wallet unlocked (it derives
// keys as it finds payments) and the deadlines wait for it, so a wallet service that keeps answering "wait"
// (Retry-After up to 600 s, again and again) or never answers must not hold it open for hours: each wait is
// capped, every request has a timeout (service.ts), and the whole scan ends after SCAN_LIMIT_MS. The restore
// then fails as any other failure does (the old vault stays) and the deadlines apply again.

/** A restore's scan ends after this long, whatever the service says. */
export const SCAN_LIMIT_MS = 20 * 60_000;
/** The longest wait between two rounds of a scan, whatever Retry-After says. */
export const MAX_SCAN_WAIT_MS = 30_000;

/** The time of one scan, from its start (milliseconds on a monotonic clock). */
export class ScanClock {
  private readonly end: number;

  constructor(start: number, limit: number = SCAN_LIMIT_MS) {
    this.end = start + limit;
  }

  /** True once the scan has had its time. */
  expired(now: number): boolean {
    return now >= this.end;
  }

  /**
   * How long to wait before the next round when the service said to wait `waitSecs` (undefined: it said
   * nothing, wait `fallbackMs`), capped; null when that wait would end past the scan's time (give up now).
   */
  wait(waitSecs: number | undefined, now: number, fallbackMs: number): number | null {
    const want = Math.min(waitSecs !== undefined ? waitSecs * 1000 : fallbackMs, MAX_SCAN_WAIT_MS);
    return now + want > this.end ? null : want;
  }
}
