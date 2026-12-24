// The pay listener's invoice API (docs/PAY.md, "The page and its API"; bins/ltr-walletd/src/pay.rs) in one
// module: the answer's types, reading an answer into them, and following an invoice by long-poll. A change
// in the listener's field names or states is an edit to this file only.

/** What the page can say about an invoice. `unknown` is any state the page does not know: it then shows nothing
 * to pay with, because it cannot tell whether the invoice still waits for money. */
export type InvoiceState = "waiting" | "mempool" | "confirming" | "confirmed" | "underpaid" | "overpaid" | "expired" | "unknown";

/** The states the listener names. */
export const STATES: readonly Exclude<InvoiceState, "unknown">[] = ["waiting", "mempool", "confirming", "confirmed", "underpaid", "overpaid", "expired"];

export interface Invoice {
  state: InvoiceState;
  /** Something paid the invoice and the wallet first saw every payment at or after `expires`. */
  late: boolean;
  /** `main`, `devnet` or `regtest`. */
  network: string;
  amountUnits: bigint;
  receivedUnits: bigint;
  unconfirmedUnits: bigint;
  /** A payment was seen and is gone (neither in a block nor waiting for one), and the amount is not covered: the
   * payer may believe that they have paid. */
  dropped: boolean;
  address: string;
  /** The `lataris:` payment link. */
  uri: string;
  /** Unix seconds. */
  created: number;
  expires: number;
  /** The listener's clock, in Unix seconds, when it answered: the countdown runs against it. */
  now: number;
  confirmations: number;
  confirmationsNeeded: number;
  reference: string;
  text: string | null;
  shopName: string | null;
  returnUrl: string | null;
  /** Changes whenever the state, amounts or confirmations do; the next long-poll waits on it. */
  version: string;
}

/** Why an answer is not an invoice. `unavailable` is the shop's side saying that it cannot tell the state (its wallet
 * service has no node, or is not running); `no_answer` is this device not reaching it. */
export type Problem = "not_found" | "rate_limited" | "unavailable" | "bad_request" | "no_answer";

/** What stands between the page and a fresh answer: `connection` (this device did not reach the shop's service) or
 * `unseen` (the service cannot see payments right now). */
export type Trouble = "none" | "connection" | "unseen";

/** The trouble after one more try failed. Only a fresh answer ends `unseen`: a connection that then fails too says nothing
 * about the payment. */
export function troubleAfter(before: Trouble, reason: Problem): Trouble {
  return reason === "unavailable" || before === "unseen" ? "unseen" : "connection";
}

export class InvoiceError extends Error {
  constructor(
    readonly reason: Problem,
    message: string = reason,
  ) {
    super(message);
  }
}

function str(v: unknown): string | null {
  return typeof v === "string" && v.length > 0 ? v : null;
}

function int(v: unknown, what: string): number {
  if (typeof v !== "number" || !Number.isSafeInteger(v) || v < 0) throw new InvoiceError("unavailable", `bad ${what}`);
  return v;
}

/** An https URL, or http to this computer, or nothing: the page links only to what the shop gave, and
 * never to a `javascript:` or `data:` address. */
export function safeReturnUrl(v: unknown): string | null {
  const s = str(v);
  if (!s) return null;
  try {
    const u = new URL(s);
    const local = u.hostname === "localhost" || u.hostname === "127.0.0.1" || u.hostname === "[::1]";
    if (u.protocol === "https:" || (u.protocol === "http:" && local)) return u.href;
  } catch {
    /* not a URL */
  }
  return null;
}

/** Reads the listener's JSON into an {@link Invoice}; throws an {@link InvoiceError} for an answer that is
 * not one. A state the page does not know is `unknown`, and the raw status is kept nowhere. */
export function parseInvoice(body: unknown): Invoice {
  if (typeof body !== "object" || body === null) throw new InvoiceError("unavailable", "not an invoice");
  const o = body as Record<string, unknown>;
  const state = (STATES as readonly unknown[]).includes(o.state) ? (o.state as InvoiceState) : "unknown";
  const address = str(o.address) ?? "";
  const uri = str(o.uri) ?? "";
  const version = str(o.version);
  if (!version || (state !== "unknown" && (!address || !uri))) throw new InvoiceError("unavailable", "not an invoice");
  return {
    state,
    late: o.late === true,
    network: str(o.network) ?? "main",
    amountUnits: BigInt(int(o.amount_units, "amount")),
    receivedUnits: BigInt(int(o.received_units ?? 0, "received")),
    unconfirmedUnits: BigInt(int(o.unconfirmed_units ?? 0, "unconfirmed")),
    dropped: o.dropped === true,
    address,
    uri,
    created: int(o.created, "created"),
    expires: int(o.expires, "expires"),
    now: int(o.now, "now"),
    confirmations: int(o.confirmations ?? 0, "confirmations"),
    confirmationsNeeded: int(o.confirmations_needed ?? 0, "confirmations_needed"),
    reference: str(o.reference) ?? "",
    text: str(o.text),
    shopName: str(o.shop_name),
    returnUrl: safeReturnUrl(o.return_url),
    version,
  };
}

/** The page token: the last segment of `/i/<token>`. */
export function tokenFromPath(pathname: string): string | null {
  const m = /^\/i\/([0-9a-f]{64})\/?$/.exec(pathname);
  return m?.[1] ?? null;
}

/** The invoice behind `token`, or with `wait` the invoice once its version differs from `wait` (the
 * listener holds the request up to 25 s). Throws an {@link InvoiceError}. */
export async function fetchInvoice(token: string, opts: { wait?: string; signal?: AbortSignal; fetchImpl?: typeof fetch } = {}): Promise<Invoice> {
  const f = opts.fetchImpl ?? fetch;
  const url = `/api/invoice/${encodeURIComponent(token)}${opts.wait ? `?wait=${encodeURIComponent(opts.wait)}` : ""}`;
  let r: Response;
  try {
    r = await f(url, { cache: "no-store", credentials: "omit", referrerPolicy: "no-referrer", ...(opts.signal ? { signal: opts.signal } : {}) });
  } catch (e) {
    if (e instanceof DOMException && e.name === "AbortError") throw e;
    throw new InvoiceError("no_answer");
  }
  let body: unknown = null;
  try {
    body = await r.json();
  } catch {
    /* an answer that is not JSON */
  }
  if (!r.ok) {
    const reason = (body as { reason?: unknown } | null)?.reason;
    if (reason === "not_found" || reason === "rate_limited" || reason === "bad_request" || reason === "unavailable") throw new InvoiceError(reason);
    throw new InvoiceError(r.status === 404 ? "not_found" : r.status === 429 ? "rate_limited" : "unavailable");
  }
  return parseInvoice(body);
}

/** How long an expired invoice is still followed, in seconds: a payment sent in the last moments may be seen
 * only after the expiry, and the page must then say so instead of "expired". */
export const FOLLOW_AFTER_EXPIRY = 3_600;

/** How long a paid invoice is still followed, in ms, and how often: the chain can be reorganised and take a payment
 * back, and the page must not go on saying "Paid." then. */
export const FOLLOW_AFTER_PAID_MS = 3_600_000;
export const PAID_PAUSE_MS = 60_000;

/** Paid with all the confirmations asked for: the page says "Paid.". */
export function isPaid(inv: Invoice): boolean {
  return inv.state === "confirmed" || (inv.state === "overpaid" && inv.confirmations >= inv.confirmationsNeeded);
}

/** Expired an hour ago with nothing received: no more changes are to be expected. */
export function isOver(inv: Invoice): boolean {
  return inv.state === "expired" && inv.receivedUnits === 0n && inv.unconfirmedUnits === 0n && inv.now >= inv.expires + FOLLOW_AFTER_EXPIRY;
}

/** The seconds left to pay, against the listener's clock: `inv.now` was the listener's time when the answer
 * was read at `receivedAtMs` on this device's clock, so the visitor's own clock only measures the time since. */
export function secondsLeft(inv: Pick<Invoice, "expires" | "now">, receivedAtMs: number, nowMs: number): number {
  const server = inv.now + Math.max(0, nowMs - receivedAtMs) / 1000;
  return Math.max(0, Math.ceil(inv.expires - server));
}

/** How long the last answer counts, in ms. The listener answers a waiting request within 25 s and the page asks
 * again at once, or 10 s later: with nothing heard for this long the connection is lost, or the page was hidden
 * or asleep, and the invoice may have been paid or have expired since. */
export const STALE_AFTER_MS = 45_000;

/** A moment on this device's two clocks, in ms: the date (which can be set) and the browser's own, which only
 * runs forward (and may stand still while the device sleeps). */
export interface Moment {
  wall: number;
  mono: number;
}

export const moment = (): Moment => ({ wall: Date.now(), mono: performance.now() });

/** Whether an answer that came at `since` is too old at `at` to ask for money with, by either clock. */
export function isStale(since: Moment, at: Moment): boolean {
  return Math.max(at.wall - since.wall, at.mono - since.mono) >= STALE_AFTER_MS;
}

/** What is still missing of the amount, never below zero. */
export function missingUnits(inv: Pick<Invoice, "amountUnits" | "receivedUnits">): bigint {
  return inv.receivedUnits >= inv.amountUnits ? 0n : inv.amountUnits - inv.receivedUnits;
}

/** Whether the page asks for money in the invoice's state, or may again after the next answer: it then runs a clock, so
 * that an answer that has grown old is noticed. */
export function mayAskForMoney(inv: Pick<Invoice, "state">): boolean {
  return inv.state === "waiting" || inv.state === "underpaid" || inv.state === "mempool";
}

/** The smallest payment the network relays, in units: a smaller rest cannot be sent. */
export const DUST_UNITS = 5_000n;

/** The payment link for what is still to pay: the listener's own, or once a part has arrived the same link with
 * the missing amount, so that nobody who scans it pays the whole amount a second time. */
export function payUri(inv: Pick<Invoice, "uri" | "amountUnits" | "receivedUnits">, plain: (units: bigint) => string): string {
  if (inv.receivedUnits === 0n) return inv.uri;
  const amount = `amount=${plain(missingUnits(inv))}`;
  if (/[?&]amount=/.test(inv.uri)) return inv.uri.replace(/([?&])amount=[^&]*/, `$1${amount}`);
  return `${inv.uri}${inv.uri.includes("?") ? "&" : "?"}${amount}`;
}

/** The pause before asking again when the listener answered a waiting request at once with nothing new: it had no
 * place to hold it (the page is open in several tabs, or many customers wait). */
export const UNHELD_PAUSE_MS = 10_000;

/** The delay before the next try after `failures` failed tries in a row, in ms: 2 s doubling to 60 s, and
 * never less than `floorMs` (a `rate_limited` answer waits at least 15 s). */
export function backoffMs(failures: number, floorMs = 0): number {
  return Math.max(floorMs, Math.min(60_000, 2_000 * 2 ** Math.max(0, failures - 1)));
}

/** How long one request may take, in ms: the listener holds it 25 s at most, so a longer one hangs on a connection
 * that is gone (the device slept, the network changed). Shorter than {@link STALE_AFTER_MS}. */
export const REQUEST_LIMIT_MS = 40_000;

export interface Follower {
  stop(): void;
  /** Asks at once, whatever it is waiting for. */
  askNow(): void;
}

export interface FollowHandlers {
  /** A new answer. */
  onInvoice(inv: Invoice): void;
  /** The invoice does not exist (any more): nothing more is asked. */
  onGone(): void;
  /** The last try failed; another follows after a back-off. The last invoice stays shown. */
  onRetry(reason: Problem): void;
}

/** What the loop needs from its surroundings, replaceable in tests. */
export interface FollowEnv {
  fetchInvoice: typeof fetchInvoice;
  sleep(ms: number, signal: AbortSignal): Promise<void>;
  /** Calls `cb` after `ms`; returns the way to cancel it. */
  after(ms: number, cb: () => void): () => void;
  hidden(): boolean;
  /** Calls `cb` when the tab is shown or hidden; returns the way to stop. */
  onVisibility(cb: () => void): () => void;
  /** Milliseconds that only run forward. */
  clock(): number;
}

export const browserEnv: FollowEnv = {
  fetchInvoice,
  sleep: (ms, signal) =>
    new Promise((resolve) => {
      if (signal.aborted) return resolve();
      const t = setTimeout(done, ms);
      function done() {
        clearTimeout(t);
        signal.removeEventListener("abort", done);
        resolve();
      }
      signal.addEventListener("abort", done);
    }),
  after: (ms, cb) => {
    const t = setTimeout(cb, ms);
    return () => clearTimeout(t);
  },
  hidden: () => document.hidden,
  onVisibility: (cb) => {
    document.addEventListener("visibilitychange", cb);
    return () => document.removeEventListener("visibilitychange", cb);
  },
  clock: () => performance.now(),
};

/**
 * Follows the invoice: asks once, then asks again with the version of the last answer (the listener holds
 * that request until the invoice changes). Backs off on errors and on `rate_limited`. A paid invoice is asked for once
 * a minute for an hour, so that a payment taken back shows. Stops after that hour, an hour after an expiry with
 * nothing received, and at `not_found`; pauses while the tab is hidden and asks at once when it is shown. A request without
 * an answer after {@link REQUEST_LIMIT_MS} counts as failed and is made anew.
 */
export function follow(token: string, h: FollowHandlers, env: FollowEnv = browserEnv): Follower {
  let stopped = false;
  let current = new AbortController();
  let version: string | undefined;
  let failures = 0;
  let paidSince: number | undefined;

  const off = env.onVisibility(() => {
    // Hidden: cancel the held request (the loop then waits). Shown: cancel any wait, so it asks at once.
    current.abort();
  });

  void (async () => {
    while (!stopped) {
      current = new AbortController();
      const signal = current.signal;
      if (env.hidden()) {
        await env.sleep(3_600_000, signal);
        continue;
      }
      let hung = false;
      const asked = current;
      const cancel = env.after(REQUEST_LIMIT_MS, () => {
        hung = true;
        asked.abort();
      });
      try {
        const wait = version;
        const askedAt = env.clock();
        const inv = await env.fetchInvoice(token, { ...(wait ? { wait } : {}), signal });
        cancel();
        if (stopped) return;
        failures = 0;
        version = inv.version;
        h.onInvoice(inv);
        if (isOver(inv)) return;
        if (isPaid(inv)) {
          paidSince ??= env.clock();
          if (env.clock() - paidSince >= FOLLOW_AFTER_PAID_MS) return;
          // Asked plainly the next time, so that it takes none of the listener's places for waiting requests.
          version = undefined;
          await env.sleep(PAID_PAUSE_MS, signal);
          continue;
        }
        paidSince = undefined;
        if (inv.version === wait && env.clock() - askedAt < UNHELD_PAUSE_MS / 2) await env.sleep(UNHELD_PAUSE_MS, signal);
      } catch (e) {
        cancel();
        if (stopped) return;
        if (!hung && e instanceof DOMException && e.name === "AbortError") continue;
        const reason: Problem = e instanceof InvoiceError ? e.reason : "no_answer";
        if (reason === "not_found" || reason === "bad_request") {
          h.onGone();
          return;
        }
        failures += 1;
        h.onRetry(reason);
        await env.sleep(backoffMs(failures, reason === "rate_limited" ? 15_000 : 0), signal);
      }
    }
  })();

  return {
    stop() {
      stopped = true;
      current.abort();
      off();
    },
    askNow: () => current.abort(),
  };
}
