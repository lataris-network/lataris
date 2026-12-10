// The point-of-sale app's local server: it serves the built app, holds the wallet service's
// credentials, and passes ONLY `createinvoice` and `getinvoice` to ltr-walletd, so a till (or
// anything that takes it over) can ask for payments and watch them, never spend, read the words,
// or see other invoices. The browser speaks the same session protocol as ltr-walletd's web API
// (docs/WALLET.md, "The web wallet"): an HttpOnly SameSite=Strict session cookie, an X-CSRF-Token
// header, an Origin equal to the server's own, and a Host the server knows (against DNS rebinding).
// With an access token, an address that sends wrong tokens waits before it may try again
// (./signin-limit.ts). With a certificate (`tls`) it speaks HTTPS itself.

import {
  AuthError,
  CredentialsError,
  HttpError,
  invoiceParams,
  LtrError,
  type Network,
  readInvoice,
  ResponseError,
  RpcCode,
  RpcError,
  type RpcTransport,
  TransportError,
} from "@ltr/sdk";
import { randomBytes, timingSafeEqual } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { createServer as createHttpsServer, type Server as HttpsServer } from "node:https";
import type { AddressInfo } from "node:net";
import path from "node:path";
import type { TLSSocket } from "node:tls";
import { isWildcard, publicHost } from "./config.js";
import { clientAddress, clientKey, type SignInLimits, SignInLimiter, trustedProxyList } from "./signin-limit.js";

/** The server `createPosServer` makes: plain HTTP, or HTTPS with a certificate. */
export type PosServer = Server | HttpsServer;

/** What the server needs: the wallet's network and a transport to ltr-walletd. */
export interface PosServerOptions {
  network: Network;
  wallet: RpcTransport;
  /** Address the server listens on (for the accepted Host names). */
  host: string;
  /** When set, a browser must sign in with it once. */
  accessToken?: string | undefined;
  allowHosts?: readonly string[];
  /** The https:// address the tills open through a TLS reverse proxy (`--public-url`): a session made
   * through it (its name in `Host`) gets a `Secure` cookie. */
  publicUrl?: string | undefined;
  /** The server's own certificate chain and key (PEM): it then speaks HTTPS, and every cookie is `Secure`. */
  tls?: { cert: string | Buffer; key: string | Buffer } | undefined;
  /** How wrong access tokens are slowed down (tests; the defaults are DEFAULT_SIGN_IN_LIMITS). */
  signInLimits?: Partial<SignInLimits>;
  /** Reverse proxies (`--trusted-proxy`: addresses or address/prefix networks) whose X-Forwarded-For
   * names the client that sign-in attempts are counted by. */
  trustedProxies?: readonly string[];
  staticDir: string;
  invoiceExpiry: number;
  invoicesPerMinute: number;
  /** Clock in milliseconds (tests). */
  now?: () => number;
  /** Where to log one line per event (default: nothing). */
  log?: (line: string) => void;
}

/** The only wallet methods a till may call. */
export const ALLOWED_METHODS = ["createinvoice", "getinvoice"] as const;

const MAX_BODY = 16 * 1024;
const MAX_SESSIONS = 32;
const SESSION_IDLE_MS = 8 * 3_600_000;
const FAILED_SIGN_IN_DELAY_MS = 250;
const INVOICE_KEYS = new Set(["amount", "label", "message", "expires_in"]);

const SECURITY_HEADERS: Readonly<Record<string, string>> = {
  "content-security-policy":
    "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; " +
    "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'",
  "x-frame-options": "DENY",
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "cross-origin-opener-policy": "same-origin",
  "cross-origin-resource-policy": "same-origin",
  "permissions-policy": "camera=(), microphone=(), geolocation=()",
};

const MIME: Readonly<Record<string, string>> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
  ".ttf": "font/ttf",
  ".woff2": "font/woff2",
  ".json": "application/json",
  ".txt": "text/plain; charset=utf-8",
  ".webmanifest": "application/manifest+json",
};

interface Session {
  csrf: string;
  lastUsed: number;
}

class Refusal extends Error {
  readonly status: number;
  readonly headers: Record<string, string>;
  constructor(status: number, message: string, headers: Record<string, string> = {}) {
    super(message);
    this.status = status;
    this.headers = headers;
  }
}

function token(): string {
  return randomBytes(32).toString("hex");
}

function sameSecret(a: string, b: string): boolean {
  const x = Buffer.from(a);
  const y = Buffer.from(b);
  return x.length === y.length && timingSafeEqual(x, y);
}

/**
 * Whether a session cookie set in answer to `req` must be `Secure` (sent back over https only): the
 * request reached this server over TLS, or came through the public https:// address, whose name only the
 * TLS reverse proxy passes on in `Host` (`publicName`, lower case). A till that opens the server over
 * plain http on loopback or on the local network gets a cookie without it, which its browser would
 * otherwise refuse to keep. `X-Forwarded-Proto` is not read: the server trusts no proxy header.
 */
export function secureCookie(req: Pick<IncomingMessage, "socket" | "headers">, publicName: string | undefined): boolean {
  if ((req.socket as Partial<TLSSocket> | null)?.encrypted === true) return true;
  return publicName !== undefined && (req.headers.host ?? "").toLowerCase() === publicName;
}

function cookies(req: IncomingMessage): Map<string, string> {
  const out = new Map<string, string>();
  for (const part of (req.headers.cookie ?? "").split(";")) {
    const eq = part.indexOf("=");
    if (eq > 0) out.set(part.slice(0, eq).trim(), part.slice(eq + 1).trim());
  }
  return out;
}

function send(res: ServerResponse, status: number, body: unknown, extra: Record<string, string> = {}): void {
  const text = JSON.stringify(body);
  res.writeHead(status, {
    ...SECURITY_HEADERS,
    "content-type": "application/json",
    "cache-control": "no-store",
    "content-length": String(Buffer.byteLength(text)),
    ...extra,
  });
  res.end(text);
}

async function readBody(req: IncomingMessage): Promise<unknown> {
  const type = (req.headers["content-type"] ?? "").split(";")[0]?.trim().toLowerCase();
  if (type !== "application/json") throw new Refusal(415, "send JSON (content-type: application/json)");
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    const b = chunk as Buffer;
    size += b.length;
    if (size > MAX_BODY) throw new Refusal(413, "the request is too large");
    chunks.push(b);
  }
  try {
    return JSON.parse(Buffer.concat(chunks).toString("utf8")) as unknown;
  } catch {
    throw new Refusal(400, "the request is not JSON");
  }
}

/** A wait for people: "40 seconds", "8 minutes". */
function waitText(secs: number): string {
  if (secs < 90) return `${secs} seconds`;
  return `${Math.ceil(secs / 60)} minutes`;
}

/** A JSON-RPC error answer. */
function rpcError(id: unknown, code: number, message: string) {
  return { jsonrpc: "2.0", id, error: { code, message } };
}

/** Build the request handler and its state. `listen` it with `server.listen(port, host)`. */
export function createPosServer(options: PosServerOptions): PosServer {
  const now = options.now ?? Date.now;
  const log = options.log ?? (() => {});
  const sessions = new Map<string, Session>();
  /** Invoices this server made: the only ones a till may look up. */
  const made = new Set<number>();
  const recent: number[] = [];
  const signIns = new SignInLimiter(now, options.signInLimits);
  const proxies = (options.trustedProxies ?? []).length > 0 ? trustedProxyList(options.trustedProxies ?? []) : undefined;
  const onRequest = (req: IncomingMessage, res: ServerResponse) => {
    handle(req, res).catch((e: unknown) => {
      if (e instanceof Refusal) {
        send(res, e.status, { error: e.message }, e.headers);
        return;
      }
      log(`error: ${e instanceof Error ? e.message : String(e)}`);
      if (!res.headersSent) send(res, 500, { error: "internal error" });
      else res.end();
    });
  };
  const server: PosServer =
    options.tls === undefined ? createServer(onRequest) : createHttpsServer({ cert: options.tls.cert, key: options.tls.key }, onRequest);

  const port = () => (server.address() as AddressInfo | null)?.port ?? 0;
  const cookieName = () => `ltr_pos_session_${port()}`;
  const publicName = options.publicUrl === undefined ? undefined : publicHost(options.publicUrl);
  /** The session cookie's attributes for an answer to `req`. */
  const cookieAttributes = (req: IncomingMessage) =>
    `Path=/; HttpOnly; SameSite=Strict${secureCookie(req, publicName) ? "; Secure" : ""}`;

  function allowedHosts(): Set<string> {
    const p = port();
    const names = new Set([`127.0.0.1:${p}`, `localhost:${p}`, `[::1]:${p}`]);
    // A wildcard address is no name a browser opens: the tills' names come with --allow-host.
    if (!isWildcard(options.host)) {
      const h = options.host.includes(":") && !options.host.startsWith("[") ? `[${options.host}]` : options.host;
      names.add(`${h.toLowerCase()}:${p}`);
    }
    for (const a of options.allowHosts ?? []) {
      names.add(a);
      // A name without its own port ("till.local", "[fe80::1]") is also accepted with ours.
      if (!/:[0-9]+$/.test(a)) names.add(`${a}:${p}`);
    }
    return names;
  }

  /** The Host, when it is one of ours (DNS rebinding: a foreign name resolving to us is refused). */
  function checkHost(req: IncomingMessage): string {
    const host = (req.headers.host ?? "").toLowerCase();
    if (!allowedHosts().has(host)) throw new Refusal(421, "unknown host name");
    return host;
  }

  /** A state-changing request from our own page: same Origin, and same-origin per Fetch metadata. */
  function checkOrigin(req: IncomingMessage, host: string): void {
    const origin = req.headers.origin;
    if (origin !== `http://${host}` && origin !== `https://${host}`) throw new Refusal(403, "cross-origin request refused");
    const site = req.headers["sec-fetch-site"];
    if (site !== undefined && site !== "same-origin") throw new Refusal(403, "cross-site request refused");
  }

  function sessionOf(req: IncomingMessage): Session | undefined {
    const id = cookies(req).get(cookieName());
    if (id === undefined) return undefined;
    const s = sessions.get(id);
    if (s === undefined) return undefined;
    if (now() - s.lastUsed > SESSION_IDLE_MS) {
      sessions.delete(id);
      return undefined;
    }
    s.lastUsed = now();
    return s;
  }

  function newSession(req: IncomingMessage, res: ServerResponse): Session {
    if (sessions.size >= MAX_SESSIONS) {
      // Forget the least recently used.
      let oldest: [string, Session] | undefined;
      for (const e of sessions) if (oldest === undefined || e[1].lastUsed < oldest[1].lastUsed) oldest = e;
      if (oldest) sessions.delete(oldest[0]);
    }
    const id = token();
    const s = { csrf: token(), lastUsed: now() };
    sessions.set(id, s);
    res.setHeader("set-cookie", `${cookieName()}=${id}; ${cookieAttributes(req)}`);
    return s;
  }

  function sessionBody(s: Session) {
    return { csrf: s.csrf, network: options.network };
  }

  async function handle(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const host = checkHost(req);
    const url = new URL(req.url ?? "/", "http://pos.invalid");
    const route = url.pathname;
    if (route === "/api/session") return sessionRoute(req, res, host);
    if (route === "/api/rpc") {
      if (req.method !== "POST") throw new Refusal(405, "use POST");
      return rpcRoute(req, res, host);
    }
    if (route.startsWith("/api/")) throw new Refusal(404, "no such API");
    if (req.method !== "GET" && req.method !== "HEAD") throw new Refusal(405, "use GET");
    return serveStatic(route, req, res);
  }

  async function sessionRoute(req: IncomingMessage, res: ServerResponse, host: string): Promise<void> {
    if (req.method === "GET") {
      const site = req.headers["sec-fetch-site"];
      if (site !== undefined && site !== "same-origin" && site !== "none") throw new Refusal(403, "cross-site request refused");
      const s = sessionOf(req);
      if (s) return send(res, 200, sessionBody(s));
      if (options.accessToken !== undefined) throw new Refusal(401, "sign in with the link the server printed");
      return send(res, 200, sessionBody(newSession(req, res)));
    }
    if (req.method === "POST") {
      checkOrigin(req, host);
      // An address that sent too many wrong tokens waits: its attempt is refused before the token is
      // read, so waiting is the only way on.
      const client = clientKey(clientAddress(req.socket.remoteAddress, req.headers["x-forwarded-for"], proxies));
      const wait = options.accessToken === undefined ? 0 : signIns.waitMs(client);
      if (wait > 0) {
        const secs = Math.ceil(wait / 1_000);
        throw new Refusal(429, `too many wrong access tokens from this address: try again in ${waitText(secs)}`, {
          "retry-after": String(secs),
        });
      }
      const body = (await readBody(req)) as { token?: unknown } | null;
      const given = body !== null && typeof body === "object" && typeof body.token === "string" ? body.token : "";
      if (options.accessToken !== undefined) {
        if (!sameSecret(given, options.accessToken)) {
          const paused = signIns.failed(client);
          await new Promise((r) => setTimeout(r, FAILED_SIGN_IN_DELAY_MS));
          log(paused > 0 ? `sign-in refused; ${client} waits ${Math.ceil(paused / 1_000)} s after repeated wrong tokens` : "sign-in refused");
          throw new Refusal(401, "wrong access token");
        }
        signIns.succeeded(client);
      }
      return send(res, 200, sessionBody(newSession(req, res)));
    }
    if (req.method === "DELETE") {
      checkOrigin(req, host);
      const id = cookies(req).get(cookieName());
      const s = sessionOf(req);
      if (s === undefined || id === undefined) throw new Refusal(401, "not signed in");
      if (!sameSecret(String(req.headers["x-csrf-token"] ?? ""), s.csrf)) throw new Refusal(403, "missing or wrong CSRF token");
      sessions.delete(id);
      res.writeHead(204, { ...SECURITY_HEADERS, "set-cookie": `${cookieName()}=; ${cookieAttributes(req)}; Max-Age=0` });
      res.end();
      return;
    }
    throw new Refusal(405, "use GET, POST or DELETE");
  }

  async function rpcRoute(req: IncomingMessage, res: ServerResponse, host: string): Promise<void> {
    checkOrigin(req, host);
    const s = sessionOf(req);
    if (s === undefined) throw new Refusal(401, "not signed in");
    if (!sameSecret(String(req.headers["x-csrf-token"] ?? ""), s.csrf)) throw new Refusal(403, "missing or wrong CSRF token");
    const body = await readBody(req);
    if (body === null || typeof body !== "object" || Array.isArray(body)) {
      throw new Refusal(400, "one JSON-RPC call, not a batch");
    }
    const call = body as { jsonrpc?: unknown; id?: unknown; method?: unknown; params?: unknown };
    const id = typeof call.id === "number" || typeof call.id === "string" ? call.id : null;
    if (call.jsonrpc !== "2.0" || typeof call.method !== "string") {
      return send(res, 200, rpcError(id, RpcCode.INVALID_REQUEST, "not a JSON-RPC 2.0 request"));
    }
    if (!(ALLOWED_METHODS as readonly string[]).includes(call.method)) {
      log(`refused method ${JSON.stringify(call.method.slice(0, 40))}`);
      throw new Refusal(403, `${call.method.slice(0, 40)} is not allowed here: a till may only create and read its invoices`);
    }
    const params = call.params ?? {};
    if (typeof params !== "object" || params === null || Array.isArray(params)) {
      return send(res, 200, rpcError(id, RpcCode.INVALID_PARAMS, "pass named parameters"));
    }
    const p = params as Record<string, unknown>;
    try {
      const result = call.method === "createinvoice" ? await createInvoice(p) : await getInvoice(p);
      return send(res, 200, { jsonrpc: "2.0", id, result });
    } catch (e) {
      if (e instanceof Refusal) throw e;
      if (e instanceof RpcError) return send(res, 200, rpcError(id, e.code, e.rpcMessage));
      if (e instanceof CredentialsError) {
        log(`wallet credentials: ${e.message}`);
        throw new Refusal(502, "this server cannot read the wallet service’s credentials (is ltr-walletd running?)");
      }
      if (e instanceof AuthError) {
        log("the wallet service refused the credentials");
        throw new Refusal(502, "the wallet service refused this server’s credentials");
      }
      if (e instanceof TransportError || e instanceof HttpError) {
        log(`wallet service: ${e.message}`);
        throw new Refusal(502, "the wallet service could not be reached");
      }
      if (e instanceof ResponseError) {
        log(`wallet service answer refused: ${e.message}`);
        throw new Refusal(502, "the wallet service gave an answer this server cannot check");
      }
      if (e instanceof LtrError) return send(res, 200, rpcError(id, RpcCode.INVALID_PARAMETER, e.message));
      throw e;
    }
  }

  async function createInvoice(p: Record<string, unknown>): Promise<unknown> {
    for (const k of Object.keys(p)) {
      if (!INVOICE_KEYS.has(k)) throw new LtrError(`unknown parameter ${k.slice(0, 40)}`);
    }
    if (typeof p.amount !== "string") throw new LtrError("amount must be a decimal string of LTR");
    for (const k of ["label", "message"] as const) {
      if (p[k] !== undefined && typeof p[k] !== "string") throw new LtrError(`${k} must be text`);
    }
    if (p.expires_in !== undefined && (typeof p.expires_in !== "number" || p.expires_in > options.invoiceExpiry)) {
      throw new LtrError(`expires_in must be a number of seconds, at most ${options.invoiceExpiry}`);
    }
    const params = invoiceParams(
      {
        amount: p.amount,
        ...(typeof p.label === "string" ? { label: p.label } : {}),
        ...(typeof p.message === "string" ? { message: p.message } : {}),
        expiresIn: typeof p.expires_in === "number" ? p.expires_in : options.invoiceExpiry,
      },
      options.network,
    );
    const t = now();
    while (recent.length > 0 && (recent[0] ?? 0) <= t - 60_000) recent.shift();
    if (recent.length >= options.invoicesPerMinute) {
      throw new Refusal(429, "too many new invoices this minute; wait a moment");
    }
    recent.push(t);
    const raw = await options.wallet.call("createinvoice", params);
    const invoice = readInvoice(raw, options.network);
    made.add(invoice.id);
    log(`invoice ${invoice.id} created for ${String(params.amount)} LTR`);
    return raw;
  }

  async function getInvoice(p: Record<string, unknown>): Promise<unknown> {
    const id = p.id;
    if (typeof id !== "number" || !Number.isSafeInteger(id) || id < 1) throw new LtrError("id must be an invoice number");
    if (!made.has(id)) throw new LtrError(`invoice ${id} was not made by this point of sale since it started`);
    const raw = await options.wallet.call("getinvoice", { id });
    readInvoice(raw, options.network);
    return raw;
  }

  async function serveStatic(route: string, req: IncomingMessage, res: ServerResponse): Promise<void> {
    const root = path.resolve(options.staticDir);
    let rel: string;
    try {
      rel = decodeURIComponent(route);
    } catch {
      throw new Refusal(400, "bad path");
    }
    let file = path.resolve(root, `.${path.posix.normalize(`/${rel}`)}`);
    if (file !== root && !file.startsWith(root + path.sep)) throw new Refusal(404, "not found");
    const isFile = await stat(file).then((s) => s.isFile(), () => false);
    if (!isFile) {
      // A missing file (a name with a dot: /sw.js, /assets/x.js) is a real 404, never the app's page, so a
      // browser never takes the page for a script or a worker. Any other path is the app.
      if (path.posix.basename(rel).includes(".")) {
        res.writeHead(404, { ...SECURITY_HEADERS, "content-type": "text/plain; charset=utf-8", "cache-control": "no-cache" });
        res.end(req.method === "HEAD" ? undefined : "not found\n");
        return;
      }
      file = path.join(root, "index.html");
    }
    let data: Buffer;
    try {
      data = await readFile(file);
    } catch {
      res.writeHead(503, { ...SECURITY_HEADERS, "content-type": "text/plain; charset=utf-8" });
      res.end("The point-of-sale app is not built: run pnpm --filter @ltr/pos build\n");
      return;
    }
    const ext = path.extname(file).toLowerCase();
    const hashed = file.includes(`${path.sep}assets${path.sep}`);
    res.writeHead(200, {
      ...SECURITY_HEADERS,
      "content-type": MIME[ext] ?? "application/octet-stream",
      "content-length": String(data.length),
      "cache-control": hashed ? "public, max-age=31536000, immutable" : "no-cache",
    });
    res.end(req.method === "HEAD" ? undefined : data);
  }

  return server;
}
