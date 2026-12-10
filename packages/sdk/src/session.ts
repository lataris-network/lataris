// The browser side of `ltr-walletd`'s web API (docs/WALLET.md, "The web wallet"): sign in once with
// a one-time token, then JSON-RPC at `POST /api/rpc` with the session cookie and an `X-CSRF-Token`
// header. The cookie is HttpOnly and same-site, so a page only ever holds the CSRF token; the API
// cookie and the wallet's credentials never reach the browser. The point-of-sale server
// (apps/pos/server) speaks the same protocol, with only `createinvoice` and `getinvoice` allowed.

import { AuthError, HttpError, ResponseError, TransportError } from "./errors.js";
import { isNetwork, type Network } from "./network.js";
import { type CallOptions, pickFetch, readResponse, type RpcParams, type RpcTransport, toJson, withTimeout } from "./rpc.js";

export interface SessionOptions {
  /** The service's origin, for example `http://127.0.0.1:47534`. Default: the page's own (`""`). */
  baseUrl?: string;
  fetch?: typeof globalThis.fetch;
  /** Default timeout in milliseconds (30,000). */
  timeoutMs?: number;
}

/** The token in a sign-in link (`…/#token=<64 hex>`), a pasted link, or a bare token; `null` if none. */
export function tokenFromLink(text: string): string | null {
  const t = text.trim();
  const m = /(?:^|[#&?])token=([0-9a-f]{64})(?![0-9a-z])/i.exec(t) ?? /^([0-9a-f]{64})$/i.exec(t);
  return m?.[1]?.toLowerCase() ?? null;
}

interface Raw {
  status: number;
  body: unknown;
  text: string;
}

async function request(
  f: typeof globalThis.fetch,
  url: string,
  init: RequestInit,
  timeoutMs: number,
  options?: CallOptions,
): Promise<Raw> {
  const t = withTimeout(options?.timeoutMs ?? timeoutMs, options?.signal);
  let r: Response;
  try {
    r = await f(url, { ...init, credentials: "same-origin", signal: t.signal });
  } catch (cause) {
    const timedOut = t.timedOut();
    throw new TransportError(url, timedOut ? `no answer from ${url} in time` : `cannot reach ${url}`, { timedOut, cause });
  } finally {
    t.done();
  }
  const text = await r.text().catch(() => "");
  let body: unknown = null;
  try {
    body = text === "" ? null : (JSON.parse(text) as unknown);
  } catch {
    body = null;
  }
  return { status: r.status, body, text };
}

function failure(raw: Raw, what: string): Error {
  const b = raw.body as { error?: unknown } | null;
  const said = b !== null && typeof b === "object" && typeof b.error === "string" ? b.error : "";
  const message = `${what}: HTTP ${raw.status}${said ? `: ${said}` : ""}`;
  const snippet = raw.text.slice(0, 500);
  return raw.status === 401 ? new AuthError(401, message, snippet) : new HttpError(raw.status, message, snippet);
}

function readSession(body: unknown): { csrf: string; network: Network } {
  const b = body as { csrf?: unknown; network?: unknown } | null;
  if (b === null || typeof b !== "object" || typeof b.csrf !== "string" || b.csrf === "" || !isNetwork(b.network)) {
    throw new ResponseError("session: the answer has no CSRF token or network");
  }
  return { csrf: b.csrf, network: b.network };
}

/** A signed-in browser session: a `RpcTransport` for `WalletClient`. */
export class WalletSession implements RpcTransport {
  readonly baseUrl: string;
  readonly network: Network;
  readonly #csrf: string;
  readonly #fetch: typeof globalThis.fetch;
  readonly #timeoutMs: number;
  #nextId = 1;

  private constructor(csrf: string, network: Network, options: SessionOptions) {
    this.#csrf = csrf;
    this.network = network;
    this.baseUrl = (options.baseUrl ?? "").replace(/\/+$/, "");
    this.#fetch = pickFetch(options.fetch);
    this.#timeoutMs = options.timeoutMs ?? 30_000;
  }

  /** The session this browser already has, or `null` when it is not signed in (HTTP 401). */
  static async resume(options: SessionOptions = {}): Promise<WalletSession | null> {
    const base = (options.baseUrl ?? "").replace(/\/+$/, "");
    const raw = await request(pickFetch(options.fetch), `${base}/api/session`, { method: "GET" }, options.timeoutMs ?? 30_000);
    if (raw.status === 401) return null;
    if (raw.status !== 200) throw failure(raw, "session");
    const s = readSession(raw.body);
    return new WalletSession(s.csrf, s.network, options);
  }

  /** Sign in with the one-time token from a sign-in link (`tokenFromLink`). `AuthError` if refused. */
  static async signIn(token: string, options: SessionOptions = {}): Promise<WalletSession> {
    const base = (options.baseUrl ?? "").replace(/\/+$/, "");
    const raw = await request(
      pickFetch(options.fetch),
      `${base}/api/session`,
      { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ token }) },
      options.timeoutMs ?? 30_000,
    );
    if (raw.status !== 200) throw failure(raw, "sign-in");
    const s = readSession(raw.body);
    return new WalletSession(s.csrf, s.network, options);
  }

  /** End the session on the server. */
  async signOut(): Promise<void> {
    const raw = await request(
      this.#fetch,
      `${this.baseUrl}/api/session`,
      { method: "DELETE", headers: { "x-csrf-token": this.#csrf } },
      this.#timeoutMs,
    );
    if (raw.status !== 200 && raw.status !== 204 && raw.status !== 401) throw failure(raw, "sign-out");
  }

  /** One JSON-RPC call through `POST /api/rpc`. */
  async call(method: string, params: RpcParams = [], options?: CallOptions): Promise<unknown> {
    const id = this.#nextId++;
    const raw = await request(
      this.#fetch,
      `${this.baseUrl}/api/rpc`,
      {
        method: "POST",
        headers: { "content-type": "application/json", "x-csrf-token": this.#csrf },
        body: toJson({ jsonrpc: "2.0", id, method, params }),
      },
      this.#timeoutMs,
      options,
    );
    if (raw.status !== 200) throw failure(raw, method);
    if (raw.body === null) throw new ResponseError(`${method}: the answer is not JSON`);
    return readResponse(raw.body, id, method);
  }
}
