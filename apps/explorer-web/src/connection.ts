// The explorer without a connection: the browser is offline (navigator.onLine), or the explorer's API does
// not answer at all (a request that got no response: ApiError status 0, the server down or unreachable).
// Pages keep what they last received, marked as not current (layout.tsx: main[data-offline], under the
// offline band); a page with nothing received yet says its figures will appear when the connection
// returns, instead of loading for ever or showing a failure. A lookup the explorer answered ("no such
// block") stays an answer. Plain functions over a query's state, so the rules are unit-tested
// (connection.test.ts).

import { ApiError } from "./api";

/** Whether a request failed without any answer from the explorer (no connection, or the server is down). */
export function unreachable(e: unknown): boolean {
  return e instanceof ApiError && e.status === 0;
}

/** Whether the explorer answered that there is no such thing (a lookup miss). */
export function lookupMiss(e: unknown): e is ApiError {
  return e instanceof ApiError && (e.status === 404 || e.status === 400);
}

/** The parts of a TanStack query's state these rules read. */
export interface QueryState {
  status: "pending" | "error" | "success";
  fetchStatus: "fetching" | "paused" | "idle";
  data: unknown;
  error: unknown;
  failureReason: unknown;
}

/** Whether a query shows the explorer cannot be reached: its request waits for the browser to come back
 * online (TanStack Query holds it), or its last attempt got no answer. */
export function cutOff(q: QueryState): boolean {
  return q.fetchStatus === "paused" || unreachable(q.error) || unreachable(q.failureReason);
}

/**
 * What a query's slot shows:
 * - "data": what the explorer sent (offline, the last answer, which the layout marks as not current);
 * - "waiting": nothing received yet and no connection: "The blocks will appear when the connection returns.";
 * - "loading": the first answer is on its way;
 * - "missing": the explorer answered that there is no such thing;
 * - "failed": the explorer answered with a failure.
 *
 * `online`: the browser has a connection (navigator.onLine).
 */
export type SlotView = "data" | "waiting" | "loading" | "missing" | "failed";

export function slotView(q: QueryState, online: boolean): SlotView {
  const away = !online || cutOff(q);
  if (q.status === "success") return "data";
  if (q.status === "pending") return away ? "waiting" : "loading";
  if (lookupMiss(q.error)) return "missing";
  if (away) return q.data !== undefined ? "data" : "waiting";
  return "failed";
}

/** Whether the page is cut off: the offline band shows and the content is marked as not current. The
 * summary is the query every page keeps (the header's network and the band's "Last updated"). */
export function pageOffline(online: boolean, summary: QueryState): boolean {
  return !online || cutOff(summary);
}

/** The header's lamp: "Offline" when the browser has no connection, "Live updates on" while the live feed
 * is open, otherwise "Reconnecting…" (the browser is online and the feed is trying again). */
export type Lamp = "offline" | "live" | "reconnecting";

export function lamp(online: boolean, liveConnected: boolean): Lamp {
  if (!online) return "offline";
  return liveConnected ? "live" : "reconnecting";
}

/** Where the last network the explorer named is kept, so the header's network tag is there on a start
 * without a connection (one explorer serves one network; the next summary overwrites it). */
export const NETWORK_KEY = "ltr-explorer:network";

/** A network name as /api/summary gives it ("regtest", "testnet", "main"). */
const NETWORK_NAME = /^[a-z][a-z0-9-]{0,31}$/;

type Store = Pick<Storage, "getItem" | "setItem">;

/** The page's storage, or null when there is none or it is turned off (a private window). */
export function pageStorage(): Store | null {
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    return null;
  }
}

/** The network last named by this explorer, or null. */
export function rememberedNetwork(store: Store | null): string | null {
  try {
    const v = store?.getItem(NETWORK_KEY) ?? null;
    return v !== null && NETWORK_NAME.test(v) ? v : null;
  } catch {
    return null;
  }
}

/** Keep the network the summary named (only a well-formed name). */
export function rememberNetwork(store: Store | null, network: string): void {
  if (!NETWORK_NAME.test(network)) return;
  try {
    if (store?.getItem(NETWORK_KEY) !== network) store?.setItem(NETWORK_KEY, network);
  } catch {
    // Storage is full or turned off: the tag waits for the summary, as before.
  }
}

/** How long the live stream waits before opening again after the browser gave it up (`attempt` from 0): an
 * explorer answering 429 (this visitor already holds its live streams, other tabs on the same address
 * included) or 5xx closes an EventSource for good, so the page opens a new one itself, 5 s, then doubling,
 * at most a minute apart. */
export function liveRetryDelayMs(attempt: number): number {
  const steps = Math.max(0, Math.min(Math.floor(attempt), 4));
  return Math.min(5_000 * 2 ** steps, 60_000);
}
