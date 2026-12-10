// JSON-RPC 2.0 over HTTP with Basic auth (docs/RPC.md): the transport under `NodeClient` and
// `WalletClient`. It uses only `fetch`, so it runs in Node 22 and later and in browsers; but node and
// wallet credentials never belong in a browser, and the client refuses them there.

import {
  AuthError,
  BrowserCredentialsError,
  HttpError,
  LtrError,
  ResponseError,
  rpcError,
  type RpcError,
  TransportError,
} from "./errors.js";

/** HTTP Basic credentials: for a cookie file, `__cookie__` and the hex after the colon. */
export interface Credentials {
  username: string;
  password: string;
}

/**
 * Credentials, or a function that reads them (for example from the service's cookie file, which is
 * new each time the service starts). A function is called for the first request and again once
 * after a 401, so a restarted service is followed without restarting the client.
 */
export type CredentialSource = Credentials | (() => Credentials | Promise<Credentials>);

/** Positional (an array) or named (an object) parameters. The node takes positional ones only. */
export type RpcParams = readonly unknown[] | Readonly<Record<string, unknown>>;

export interface CallOptions {
  /** Abort the request. */
  signal?: AbortSignal;
  /** Give up after this long (default: the client's `timeoutMs`). */
  timeoutMs?: number;
}

/** Something that makes JSON-RPC calls: `JsonRpcClient`, `WalletSession`, or a test double. */
export interface RpcTransport {
  call(method: string, params?: RpcParams, options?: CallOptions): Promise<unknown>;
}

export interface RpcClientOptions {
  /** The service's URL, for example `http://127.0.0.1:47534/`. */
  url: string;
  /** Basic-auth credentials (server-side only). */
  auth?: CredentialSource;
  /** A `fetch` to use instead of the global one (tests, proxies). */
  fetch?: typeof globalThis.fetch;
  /** Default timeout in milliseconds (30,000). A `getblocktemplate` long-poll needs more than 60,000. */
  timeoutMs?: number;
}

/** One call of a batch. */
export interface BatchCall {
  method: string;
  params?: RpcParams;
}

/** One answer of a batch, in the order of the calls. */
export type BatchResult = { ok: true; result: unknown } | { ok: false; error: RpcError };

const DEFAULT_TIMEOUT_MS = 30_000;
const BODY_SNIPPET = 500;

/** True in a browser page or worker. */
export function inBrowser(): boolean {
  const g = globalThis as { document?: unknown; WorkerGlobalScope?: unknown; window?: unknown };
  return g.document !== undefined || g.WorkerGlobalScope !== undefined || g.window !== undefined;
}

function base64(text: string): string {
  let bin = "";
  for (const b of new TextEncoder().encode(text)) bin += String.fromCharCode(b);
  return btoa(bin);
}

/** JSON for a request body. A bigint is refused: the APIs read a bare number as whole LTR, not units. */
export function toJson(value: unknown): string {
  return JSON.stringify(value, (_key, v: unknown) => {
    if (typeof v === "bigint") {
      throw new LtrError("pass amounts as decimal strings of LTR (formatLtr), not bigint units");
    }
    return v;
  });
}

/** A signal that fires on `signal` or after `ms`, and a function to stop the timer. */
export function withTimeout(ms: number, signal?: AbortSignal): { signal: AbortSignal; timedOut: () => boolean; done: () => void } {
  const controller = new AbortController();
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort(new DOMException("timed out", "TimeoutError"));
  }, ms);
  const onAbort = () => controller.abort(signal?.reason);
  if (signal?.aborted) controller.abort(signal.reason);
  else signal?.addEventListener("abort", onAbort, { once: true });
  return {
    signal: controller.signal,
    timedOut: () => timedOut,
    done: () => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
    },
  };
}

/** Read a response body as text, `""` when that fails. */
async function snippet(r: Response): Promise<string> {
  try {
    return (await r.text()).slice(0, BODY_SNIPPET);
  } catch {
    return "";
  }
}

/** The `fetch` a client uses: the given one, or the global one at call time. */
export function pickFetch(given?: typeof globalThis.fetch): typeof globalThis.fetch {
  return given ?? ((input, init) => globalThis.fetch(input, init));
}

/** Check one JSON-RPC response object and return its result, or throw its error. */
export function readResponse(body: unknown, id: number, method: string): unknown {
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    throw new ResponseError(`${method}: the answer is not a JSON-RPC response`);
  }
  const r = body as { id?: unknown; result?: unknown; error?: unknown };
  if (r.id !== id) throw new ResponseError(`${method}: the answer is for another request (id ${String(r.id)})`);
  if (r.error !== undefined && r.error !== null) {
    const e = r.error as { code?: unknown; message?: unknown };
    if (typeof e.code !== "number" || typeof e.message !== "string") {
      throw new ResponseError(`${method}: malformed error in the answer`);
    }
    throw rpcError(e.code, e.message, method);
  }
  if (!("result" in r)) throw new ResponseError(`${method}: the answer has neither a result nor an error`);
  return r.result;
}

/** A JSON-RPC 2.0 client for `latarisd` or `ltr-walletd` (`POST /` with Basic auth). */
export class JsonRpcClient implements RpcTransport {
  readonly url: string;
  readonly #auth: CredentialSource | undefined;
  readonly #fetch: typeof globalThis.fetch;
  readonly #timeoutMs: number;
  #credentials: Credentials | undefined;
  #nextId = 1;

  constructor(options: RpcClientOptions) {
    if (options.auth !== undefined && inBrowser()) {
      throw new BrowserCredentialsError(
        "node and wallet credentials must stay on a server, never in a browser: call your own server, " +
          "or use WalletSession on a page ltr-walletd serves",
      );
    }
    this.url = options.url;
    this.#auth = options.auth;
    this.#fetch = pickFetch(options.fetch);
    this.#timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  }

  async #headers(fresh: boolean): Promise<Record<string, string>> {
    const h: Record<string, string> = { "content-type": "application/json", accept: "application/json" };
    if (this.#auth === undefined) return h;
    if (typeof this.#auth !== "function") {
      this.#credentials = this.#auth;
    } else if (fresh || this.#credentials === undefined) {
      this.#credentials = await this.#auth();
    }
    h.authorization = `Basic ${base64(`${this.#credentials.username}:${this.#credentials.password}`)}`;
    return h;
  }

  async #post(body: string, what: string, options?: CallOptions): Promise<unknown> {
    let retried = false;
    for (;;) {
      const headers = await this.#headers(retried);
      const t = withTimeout(options?.timeoutMs ?? this.#timeoutMs, options?.signal);
      let r: Response;
      try {
        r = await this.#fetch(this.url, { method: "POST", headers, body, signal: t.signal });
      } catch (cause) {
        const timedOut = t.timedOut();
        throw new TransportError(
          this.url,
          timedOut ? `${what}: no answer from ${this.url} in time` : `${what}: cannot reach ${this.url}`,
          { timedOut, cause },
        );
      } finally {
        t.done();
      }
      if (r.status === 401) {
        if (typeof this.#auth === "function" && !retried) {
          retried = true;
          continue;
        }
        throw new AuthError(401, `${what}: the credentials were refused (401)`, await snippet(r));
      }
      if (r.status !== 200) {
        throw new HttpError(r.status, `${what}: HTTP ${r.status} from ${this.url}`, await snippet(r));
      }
      try {
        return (await r.json()) as unknown;
      } catch (cause) {
        throw new ResponseError(`${what}: the answer is not JSON`, { cause });
      }
    }
  }

  /** Call `method`; resolves to its result, or rejects with an `LtrError` subclass. */
  async call(method: string, params: RpcParams = [], options?: CallOptions): Promise<unknown> {
    const id = this.#nextId++;
    const body = toJson({ jsonrpc: "2.0", id, method, params });
    return readResponse(await this.#post(body, method, options), id, method);
  }

  /** Several calls in one request. A failed call is reported in its place; the others still count. */
  async batch(calls: readonly BatchCall[], options?: CallOptions): Promise<BatchResult[]> {
    if (calls.length === 0) return [];
    const ids = calls.map(() => this.#nextId++);
    const body = toJson(calls.map((c, i) => ({ jsonrpc: "2.0", id: ids[i], method: c.method, params: c.params ?? [] })));
    const answer = await this.#post(body, "batch", options);
    if (!Array.isArray(answer)) throw new ResponseError("batch: the answer is not a list");
    const byId = new Map<unknown, unknown>();
    for (const a of answer as unknown[]) {
      if (typeof a === "object" && a !== null) byId.set((a as { id?: unknown }).id, a);
    }
    return calls.map((c, i) => {
      const id = ids[i] ?? 0;
      if (!byId.has(id)) throw new ResponseError(`batch: no answer for ${c.method}`);
      try {
        return { ok: true, result: readResponse(byId.get(id), id, c.method) };
      } catch (e) {
        if (e instanceof ResponseError) throw e;
        return { ok: false, error: e as RpcError };
      }
    });
  }
}

/** A transport from options, or the transport itself. */
export function transportOf(t: RpcTransport | RpcClientOptions): RpcTransport {
  return "call" in t && typeof t.call === "function" ? t : new JsonRpcClient(t as RpcClientOptions);
}
