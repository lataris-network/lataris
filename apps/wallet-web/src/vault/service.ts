// The wallet service (ltr-explorer's /api/wallet/v1/*, docs/EXPLORER.md "The wallet service"), same origin,
// as the worker asks it. Keys and txids travel in POST bodies only, never in a URL. A refusal comes back as a
// ServiceError with the service's code and, for 429 and 503, the seconds to wait (Retry-After).

export class ServiceError extends Error {
  readonly status: number;
  /** The service's code (`rate_limited`, `key_budget`, `busy`, `unavailable`, `rejected`, …), or `offline`. */
  readonly code: string;
  /** Seconds to wait before asking again (429, 503). */
  readonly retryAfter: number | null;
  constructor(status: number, code: string, retryAfter: number | null = null) {
    super(code);
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

export interface TxAnswer {
  txid: string;
  status: "mempool" | "confirmed" | "unknown";
  hex?: string;
  height?: number;
  pos?: number;
}

export type Fetch = (input: string, init?: RequestInit) => Promise<Response>;

export const BASE = "/api/wallet/v1";
/** The least time between two requests: the service allows a visitor 5 a second (in bursts of 40), so a
 * restore's dozens of history requests in a row keep under it instead of being refused. */
export const MIN_GAP_MS = 220;
/** A `rate_limited` refusal with a wait this short (seconds) is waited out and asked again, up to 3 times. */
const SHORT_WAIT_SECS = 5;
/** A request the service has not answered after this long fails as `offline` (review C, L3: a service that
 * never answers must not hold a restore, and the unlocked wallet, open). */
export const REQUEST_TIMEOUT_MS = 60_000;

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
/** When the next request may go (shared by every client in this worker). */
let nextSlot = 0;

/** The service's absolute base: the worker runs from a Blob URL, where a path alone does not resolve (its
 * origin is the page's). Outside a browser (the unit tests) the path. */
export function defaultBase(): string {
  const origin = (globalThis as { location?: { origin?: string } }).location?.origin;
  return origin && origin !== "null" ? new URL(BASE, origin).href : BASE;
}
/** The service's limit of txids per /txs request. */
export const MAX_TXIDS = 50;

export class WalletService {
  private readonly fetchFn: Fetch;
  private readonly base: string;

  private readonly gapMs: number;

  private readonly timeoutMs: number;

  constructor(
    fetchFn: Fetch = (i, init) => fetch(i, init),
    base = defaultBase(),
    gapMs = MIN_GAP_MS,
    timeoutMs = REQUEST_TIMEOUT_MS,
  ) {
    this.fetchFn = fetchFn;
    this.base = base;
    this.gapMs = gapMs;
    this.timeoutMs = timeoutMs;
  }

  private async ask(path: string, body?: unknown): Promise<unknown> {
    for (let tries = 0; ; tries++) {
      const wait = nextSlot - Date.now();
      if (wait > 0) await sleep(wait);
      nextSlot = Math.max(Date.now(), nextSlot) + this.gapMs;
      try {
        return await this.askOnce(path, body);
      } catch (e) {
        const short = e instanceof ServiceError && e.code === "rate_limited" && (e.retryAfter ?? 1) <= SHORT_WAIT_SECS;
        if (!short || tries >= 3) throw e;
        await sleep((e.retryAfter ?? 1) * 1000);
      }
    }
  }

  private async askOnce(path: string, body?: unknown): Promise<unknown> {
    const abort = new AbortController();
    const timer = setTimeout(() => abort.abort(), this.timeoutMs);
    let r: Response;
    let answer: unknown;
    try {
      try {
        r = await this.fetchFn(this.base + path, {
          method: body === undefined ? "GET" : "POST",
          headers: body === undefined ? {} : { "content-type": "application/json" },
          body: body === undefined ? null : JSON.stringify(body),
          cache: "no-store",
          credentials: "omit",
          referrerPolicy: "no-referrer",
          signal: abort.signal,
        });
      } catch {
        throw new ServiceError(0, "offline");
      }
      answer = await r.json().catch(() => null);
      if (abort.signal.aborted) throw new ServiceError(0, "offline");
    } finally {
      clearTimeout(timer);
    }
    if (!r.ok) {
      const code =
        typeof answer === "object" && answer !== null && "code" in answer && typeof answer.code === "string"
          ? answer.code
          : "unavailable";
      const ra = Number.parseInt(r.headers.get("retry-after") ?? "", 10);
      throw new ServiceError(r.status, code, Number.isFinite(ra) ? Math.min(Math.max(ra, 1), 600) : null);
    }
    return answer;
  }

  tip(): Promise<unknown> {
    return this.ask("/tip");
  }

  fees(): Promise<unknown> {
    return this.ask("/fees");
  }

  history(body: unknown): Promise<unknown> {
    return this.ask("/history", body);
  }

  /**
   * The transactions `txids` (any number): asked 50 at a time, and again for those a `truncated` answer left
   * out, until every one is answered (`unknown` included) or an answer brings nothing new. When `over` says so
   * between two answers, those that came are all.
   */
  async txs(txids: string[], over: () => boolean = () => false): Promise<TxAnswer[]> {
    const out: TxAnswer[] = [];
    let left = [...new Set(txids)];
    while (left.length && !(out.length && over())) {
      const chunk = left.slice(0, MAX_TXIDS);
      const a = (await this.ask("/txs", { txids: chunk })) as { txs?: TxAnswer[] };
      const got = Array.isArray(a.txs) ? a.txs.filter((t) => chunk.includes(t.txid)) : [];
      if (!got.length) throw new ServiceError(502, "truncated");
      out.push(...got);
      const done = new Set(got.map((t) => t.txid));
      left = left.filter((t) => !done.has(t));
    }
    return out;
  }

  async broadcast(hex: string): Promise<string> {
    const a = (await this.ask("/broadcast", { hex })) as { txid?: unknown };
    if (typeof a.txid !== "string") throw new ServiceError(502, "unavailable");
    return a.txid;
  }
}
