// Reading an address's whole history through the explorer's own API, a page at a time, for the CSV download.

import { ApiError, type HistoryCursor } from "./api";
import type { HistoryRow } from "./csv";

/** The most transactions one download holds. A page is 25, so this is 400 requests. */
export const CSV_ROW_LIMIT = 10_000;

/** One page of an address's history, as the API answers it (`older` is the cursor of the next, older page). */
export interface HistoryPage {
  txs: HistoryRow[];
  older: string | null;
}

export interface Collected {
  rows: HistoryRow[];
  /** More transactions exist than the limit allows: the rows are the newest ones. */
  capped: boolean;
}

/** The download was cancelled. */
export class Cancelled extends Error {
  constructor() {
    super("cancelled");
  }
}

export interface CollectOptions {
  limit?: number;
  signal?: AbortSignal;
  onProgress?: (rows: number) => void;
  /** Wait between requests (default 120 ms: about 8 a second, under the explorer's own limit of 20). */
  gapMs?: number;
  /** Wait before asking again after "too many requests" or "busy" (default 1.5 s). */
  retryMs?: number;
}

const TRIES = 5;

function pause(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(new Cancelled());
    const done = () => {
      clearTimeout(t);
      signal?.removeEventListener("abort", stop);
    };
    const stop = () => {
      done();
      reject(new Cancelled());
    };
    const t = setTimeout(() => {
      done();
      resolve();
    }, ms);
    signal?.addEventListener("abort", stop, { once: true });
  });
}

/** A page, asked again after a wait while the explorer says "too many requests" (429) or "busy" (503). */
async function page(
  fetchPage: (at: HistoryCursor) => Promise<HistoryPage>,
  at: HistoryCursor,
  retryMs: number,
  signal?: AbortSignal,
): Promise<HistoryPage> {
  for (let attempt = 1; ; attempt += 1) {
    if (signal?.aborted) throw new Cancelled();
    try {
      const got = await fetchPage(at);
      if (signal?.aborted) throw new Cancelled();
      return got;
    } catch (e) {
      const again = e instanceof ApiError && (e.status === 429 || e.status === 503) && attempt < TRIES;
      if (!again) throw e;
      await pause(retryMs * attempt, signal);
    }
  }
}

/** The address's transactions, newest first, up to the limit. Throws `Cancelled` when the signal fires. */
export async function collectHistory(
  fetchPage: (at: HistoryCursor) => Promise<HistoryPage>,
  { limit = CSV_ROW_LIMIT, signal, onProgress, gapMs = 120, retryMs = 1500 }: CollectOptions = {},
): Promise<Collected> {
  const rows: HistoryRow[] = [];
  const seen = new Set<string>();
  let at: HistoryCursor = null;
  for (;;) {
    const got = await page(fetchPage, at, retryMs, signal);
    for (const t of got.txs) {
      if (seen.has(t.txid)) continue;
      seen.add(t.txid);
      if (rows.length < limit) rows.push(t);
      else return { rows, capped: true };
    }
    onProgress?.(rows.length);
    if (got.older === null || got.txs.length === 0) return { rows, capped: false };
    if (rows.length >= limit) return { rows, capped: true };
    at = { older: got.older };
    await pause(gapMs, signal);
  }
}

/** The file's text as a download: a temporary link, clicked and removed. */
export function saveText(fileName: string, text: string, type = "text/csv;charset=utf-8"): void {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const a = document.createElement("a");
  a.href = url;
  a.download = fileName;
  a.hidden = true;
  document.body.append(a);
  a.click();
  a.remove();
  // After the click has been handled (some browsers read the address a moment later).
  setTimeout(() => URL.revokeObjectURL(url), 30_000);
}
