// The POS server over real HTTP, with a stand-in for ltr-walletd: what it passes on, and everything
// it refuses (other methods, other origins, missing CSRF tokens, foreign Host names, forms).

import { CredentialsError, formatPaymentUri, parseLtr, RpcError, type RpcParams, type RpcTransport, TransportError } from "@ltr/sdk";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { request as httpsRequest } from "node:https";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, afterEach, describe, expect, it } from "vitest";
import { createPosServer, type PosServerOptions, secureCookie } from "./server.js";

const A = "rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz";
const TOKEN = "s".repeat(40);

const dir = mkdtempSync(path.join(tmpdir(), "ltr-pos-"));
mkdirSync(path.join(dir, "assets"));
writeFileSync(path.join(dir, "index.html"), "<!doctype html><title>POS</title>");
writeFileSync(path.join(dir, "assets", "app-abc.js"), "console.log(1)");
writeFileSync(path.join(dir, "sw.js"), "self.addEventListener('fetch', () => {})");
writeFileSync(path.join(dir, "manifest.webmanifest"), '{"name":"Lataris Point of Sale"}');
writeFileSync(path.join(path.dirname(dir), "ltr-pos-secret.txt"), "secret");
afterAll(() => rmSync(dir, { recursive: true, force: true }));

/** A stand-in wallet service: invoices in memory, every call recorded. */
function fakeWallet(over: Partial<{ fail: Error; badUri: boolean }> = {}) {
  const invoices = new Map<number, Record<string, unknown>>();
  const calls: [string, RpcParams | undefined][] = [];
  const wallet: RpcTransport = {
    call(method, params) {
      calls.push([method, params]);
      if (over.fail) return Promise.reject(over.fail);
      const p = params as Record<string, unknown>;
      if (method === "createinvoice") {
        const id = invoices.size + 1;
        const units = parseLtr(String(p.amount));
        const label = typeof p.label === "string" ? p.label : undefined;
        const inv = {
          id,
          address: A,
          uri: over.badUri ? `lataris:${A}?amount=999` : formatPaymentUri({ address: A, amount: units, ...(label ? { label } : {}) }),
          label: label ?? null,
          message: null,
          created: 1_000,
          expires: 1_000 + Number(p.expires_in),
          status: "unpaid",
          late: false,
          confirmations: 0,
          txids: [],
          amount: String(p.amount),
          amount_units: Number(units),
          received: "0",
          received_units: 0,
          unconfirmed: "0",
          unconfirmed_units: 0,
        };
        invoices.set(id, inv);
        return Promise.resolve(inv);
      }
      if (method === "getinvoice") {
        const inv = invoices.get(Number(p.id));
        return inv ? Promise.resolve(inv) : Promise.reject(new RpcError(-8, `no invoice ${String(p.id)}`, method));
      }
      return Promise.reject(new Error(`the server passed on ${method}`));
    },
  };
  return { wallet, calls, invoices };
}

interface Answer {
  status: number;
  headers: Record<string, string | string[] | undefined>;
  text: string;
  json: unknown;
}

const servers: { close: () => void }[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) s.close();
});

async function start(options: Partial<PosServerOptions> = {}, wallet = fakeWallet()) {
  const server = createPosServer({
    network: "regtest",
    wallet: wallet.wallet,
    host: "127.0.0.1",
    staticDir: dir,
    invoiceExpiry: 900,
    invoicesPerMinute: 30,
    ...options,
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  servers.push({ close: () => server.close() });
  const port = (server.address() as AddressInfo).port;
  const origin = `http://127.0.0.1:${port}`;
  const call = (method: string, route: string, init: { headers?: Record<string, string>; body?: string } = {}) =>
    new Promise<Answer>((resolve, reject) => {
      const req = request(
        { host: "127.0.0.1", port, method, path: route, headers: { host: `127.0.0.1:${port}`, ...init.headers } },
        (res) => {
          let text = "";
          res.setEncoding("utf8");
          res.on("data", (c: string) => (text += c));
          res.on("end", () => {
            let json: unknown = null;
            try {
              json = JSON.parse(text);
            } catch {
              json = null;
            }
            resolve({ status: res.statusCode ?? 0, headers: res.headers, text, json });
          });
        },
      );
      req.on("error", reject);
      req.end(init.body);
    });
  /** A signed-in session: its cookie and CSRF token. */
  const signIn = async () => {
    const r = await call("GET", "/api/session", { headers: { "sec-fetch-site": "same-origin" } });
    const cookie = String(r.headers["set-cookie"]).split(";")[0] ?? "";
    return { cookie, csrf: (r.json as { csrf: string }).csrf };
  };
  /** A JSON-RPC call as the page makes it. */
  const rpc = async (method: string, params: unknown, s: { cookie: string; csrf: string }, extra: Record<string, string> = {}) =>
    call("POST", "/api/rpc", {
      headers: { cookie: s.cookie, "x-csrf-token": s.csrf, origin, "content-type": "application/json", "sec-fetch-site": "same-origin", ...extra },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
    });
  return { call, signIn, rpc, origin, port, wallet };
}

describe("POS server: what it passes on", () => {
  it("hands a same-origin page a session in an HttpOnly, SameSite=Strict cookie", async () => {
    const t = await start();
    const r = await t.call("GET", "/api/session");
    expect(r.status).toBe(200);
    expect(r.json).toMatchObject({ network: "regtest" });
    expect(String(r.headers["set-cookie"])).toMatch(new RegExp(`^ltr_pos_session_${t.port}=[0-9a-f]{64}; Path=/; HttpOnly; SameSite=Strict$`));
    // The same session again with its cookie.
    const s = await t.signIn();
    const again = await t.call("GET", "/api/session", { headers: { cookie: s.cookie } });
    expect((again.json as { csrf: string }).csrf).toBe(s.csrf);
  });

  it("creates an invoice with the server's expiry, and reads it back", async () => {
    const t = await start();
    const s = await t.signIn();
    const r = await t.rpc("createinvoice", { amount: "1.5", label: "Table 4" }, s);
    expect(r.status).toBe(200);
    expect((r.json as { result: { id: number } }).result.id).toBe(1);
    expect(t.wallet.calls[0]).toEqual(["createinvoice", { amount: "1.5", label: "Table 4", expires_in: 900 }]);
    const g = await t.rpc("getinvoice", { id: 1 }, s);
    expect((g.json as { result: { uri: string } }).result.uri).toBe(`lataris:${A}?amount=1.5&label=Table%204`);
    // A shorter expiry may be asked for; a longer one may not.
    await t.rpc("createinvoice", { amount: "1", expires_in: 60 }, s);
    expect(t.wallet.calls.at(-1)?.[1]).toMatchObject({ expires_in: 60 });
    const long = await t.rpc("createinvoice", { amount: "1", expires_in: 901 }, s);
    expect((long.json as { error: { code: number } }).error.code).toBe(-8);
  });

  it("checks invoice parameters before the wallet sees them", async () => {
    const t = await start();
    const s = await t.signIn();
    for (const params of [
      { amount: 1.5 },
      { amount: "0.00004999" },
      { amount: "1e3" },
      { amount: "1", label: "x\u202e" },
      { amount: "1", password: "x" },
      { amount: "1", label: 5 },
      [],
    ]) {
      const r = await t.rpc("createinvoice", params, s);
      expect(r.status, JSON.stringify(params)).toBe(200);
      expect((r.json as { error?: { code: number } }).error?.code, JSON.stringify(params)).toBeLessThan(0);
    }
    expect(t.wallet.calls).toHaveLength(0);
  });

  it("only shows invoices this server made", async () => {
    const w = fakeWallet();
    w.invoices.set(9, { id: 9 });
    const t = await start({}, w);
    const s = await t.signIn();
    const r = await t.rpc("getinvoice", { id: 9 }, s);
    expect((r.json as { error: { message: string } }).error.message).toMatch(/not made by this point of sale/);
    expect(w.calls).toHaveLength(0);
  });

  it("passes the wallet's own errors through, and hides transport failures", async () => {
    const locked = await start({}, fakeWallet({ fail: new RpcError(-18, "no wallet loaded", "createinvoice") }));
    const s = await locked.signIn();
    const r = await locked.rpc("createinvoice", { amount: "1" }, s);
    expect((r.json as { error: { code: number; message: string } }).error).toEqual({ code: -18, message: "no wallet loaded" });
    const down = await start({}, fakeWallet({ fail: new TransportError("http://127.0.0.1:1/", "cannot reach", { timedOut: false }) }));
    const d = await down.signIn();
    const e = await down.rpc("createinvoice", { amount: "1" }, d);
    expect(e.status).toBe(502);
    expect(e.json).toEqual({ error: "the wallet service could not be reached" });
    // A missing cookie file: no path or detail reaches the page.
    const nocookie = await start({}, fakeWallet({ fail: new CredentialsError("cannot read /home/x/.cookie") }));
    const n = await nocookie.signIn();
    const c = await nocookie.rpc("createinvoice", { amount: "1" }, n);
    expect(c.status).toBe(502);
    expect(c.text).not.toContain("/home/x");
  });

  it("refuses to forward an invoice whose link asks for another amount", async () => {
    const t = await start({}, fakeWallet({ badUri: true }));
    const s = await t.signIn();
    const r = await t.rpc("createinvoice", { amount: "1.5" }, s);
    expect(r.status).toBe(502);
    expect(r.text).not.toContain("amount=999");
  });

  it("limits new invoices per minute", async () => {
    let clock = 0;
    const t = await start({ invoicesPerMinute: 2, now: () => clock });
    const s = await t.signIn();
    expect((await t.rpc("createinvoice", { amount: "1" }, s)).status).toBe(200);
    expect((await t.rpc("createinvoice", { amount: "1" }, s)).status).toBe(200);
    expect((await t.rpc("createinvoice", { amount: "1" }, s)).status).toBe(429);
    clock = 60_001;
    expect((await t.rpc("createinvoice", { amount: "1" }, s)).status).toBe(200);
  });
});

describe("POS server: what it refuses", () => {
  it("passes on no other wallet method", async () => {
    const t = await start();
    const s = await t.signIn();
    for (const m of ["send", "sendmany", "getbalances", "listinvoices", "revealmnemonic", "stop", "unlock", "websignin", "createpslt"]) {
      const r = await t.rpc(m, {}, s);
      expect(r.status, m).toBe(403);
    }
    expect(t.wallet.calls).toHaveLength(0);
  });

  it("refuses batches", async () => {
    const t = await start();
    const s = await t.signIn();
    const r = await t.call("POST", "/api/rpc", {
      headers: { cookie: s.cookie, "x-csrf-token": s.csrf, origin: t.origin, "content-type": "application/json" },
      body: JSON.stringify([{ jsonrpc: "2.0", id: 1, method: "createinvoice", params: { amount: "1" } }]),
    });
    expect(r.status).toBe(400);
  });

  it("refuses calls without the session, the CSRF token, or our Origin", async () => {
    const t = await start();
    const s = await t.signIn();
    const ok = { amount: "1" };
    expect((await t.rpc("createinvoice", ok, { cookie: "", csrf: s.csrf })).status).toBe(401);
    expect((await t.rpc("createinvoice", ok, { cookie: s.cookie, csrf: "" })).status).toBe(403);
    expect((await t.rpc("createinvoice", ok, { cookie: s.cookie, csrf: "f".repeat(64) })).status).toBe(403);
    expect((await t.rpc("createinvoice", ok, s, { origin: "http://evil.example" })).status).toBe(403);
    expect((await t.rpc("createinvoice", ok, s, { origin: "null" })).status).toBe(403);
    expect((await t.rpc("createinvoice", ok, s, { "sec-fetch-site": "cross-site" })).status).toBe(403);
    // A form post from another page: not JSON, so refused even with every header right.
    expect((await t.rpc("createinvoice", ok, s, { "content-type": "application/x-www-form-urlencoded" })).status).toBe(415);
    expect(t.wallet.calls).toHaveLength(0);
  });

  it("refuses foreign Host names (DNS rebinding), everywhere", async () => {
    const t = await start();
    for (const route of ["/", "/api/session", "/api/rpc"]) {
      const r = await t.call("GET", route, { headers: { host: "rebind.example:80" } });
      expect(r.status, route).toBe(421);
    }
    const lh = await t.call("GET", "/api/session", { headers: { host: `localhost:${t.port}` } });
    expect(lh.status).toBe(200);
    const extra = await start({ allowHosts: ["till.local"] });
    expect((await extra.call("GET", "/", { headers: { host: "till.local" } })).status).toBe(200);
  });

  it("on a wildcard address, answers the --allow-host names (with or without the port), never 0.0.0.0", async () => {
    const t = await start({ host: "0.0.0.0", allowHosts: ["192.168.1.20", "[fe80::1]", "till.example.com:443"] });
    const status = async (host: string) => (await t.call("GET", "/", { headers: { host } })).status;
    expect(await status(`192.168.1.20:${t.port}`)).toBe(200);
    expect(await status("192.168.1.20")).toBe(200);
    expect(await status(`[fe80::1]:${t.port}`)).toBe(200);
    expect(await status("till.example.com:443")).toBe(200);
    expect(await status(`0.0.0.0:${t.port}`)).toBe(421);
    expect(await status(`192.168.1.21:${t.port}`)).toBe(421);
  });

  it("does not hand a session to a cross-site request", async () => {
    const t = await start();
    const r = await t.call("GET", "/api/session", { headers: { "sec-fetch-site": "cross-site" } });
    expect(r.status).toBe(403);
    expect(r.headers["set-cookie"]).toBeUndefined();
  });

  it("refuses oversized requests", async () => {
    const t = await start();
    const s = await t.signIn();
    const r = await t.rpc("createinvoice", { amount: "1", label: "x".repeat(20_000) }, s);
    expect(r.status).toBe(413);
  });

  it("signs out", async () => {
    const t = await start();
    const s = await t.signIn();
    const out = await t.call("DELETE", "/api/session", { headers: { cookie: s.cookie, "x-csrf-token": s.csrf, origin: t.origin } });
    expect(out.status).toBe(204);
    expect((await t.rpc("createinvoice", { amount: "1" }, s)).status).toBe(401);
  });
});

describe("POS server with an access token (off loopback)", () => {
  it("needs the token once per browser", async () => {
    const t = await start({ accessToken: TOKEN });
    expect((await t.call("GET", "/api/session")).status).toBe(401);
    const post = (token: string, origin = t.origin) =>
      t.call("POST", "/api/session", { headers: { origin, "content-type": "application/json" }, body: JSON.stringify({ token }) });
    expect((await post("wrong")).status).toBe(401);
    expect((await post(TOKEN, "http://evil.example")).status).toBe(403);
    const ok = await post(TOKEN);
    expect(ok.status).toBe(200);
    const cookie = String(ok.headers["set-cookie"]).split(";")[0] ?? "";
    expect((await t.call("GET", "/api/session", { headers: { cookie } })).status).toBe(200);
  });
});

describe("POS server: wrong access tokens", () => {
  it("makes an address that sends wrong tokens wait, and refuses even the right token until then", async () => {
    let clock = 1_000_000;
    const lines: string[] = [];
    const t = await start({
      accessToken: TOKEN,
      now: () => clock,
      log: (l) => lines.push(l),
      signInLimits: { freeFailures: 2, firstWaitMs: 30_000 },
    });
    const post = (token: string) =>
      t.call("POST", "/api/session", { headers: { origin: t.origin, "content-type": "application/json" }, body: JSON.stringify({ token }) });
    expect((await post("wrong")).status).toBe(401);
    expect((await post("wrong")).status).toBe(401);
    expect(lines).toContain("sign-in refused; 127.0.0.1 waits 30 s after repeated wrong tokens");
    const held = await post(TOKEN);
    expect(held.status).toBe(429);
    expect(held.headers["retry-after"]).toBe("30");
    expect((held.json as { error: string }).error).toBe("too many wrong access tokens from this address: try again in 30 seconds");
    expect(held.headers["set-cookie"]).toBeUndefined();
    clock += 30_000;
    expect((await post(TOKEN)).status).toBe(200);
    // The right token starts the address afresh; the next wait is the first one again.
    expect((await post("wrong")).status).toBe(401);
    expect((await post("wrong")).status).toBe(401);
    expect((await post("wrong")).status).toBe(429);
  });
});

describe("POS server: sign-in behind a reverse proxy", () => {
  it("counts wrong tokens per till behind a trusted proxy, and ignores X-Forwarded-For from anyone else", async () => {
    const proxied = await start({ accessToken: TOKEN, signInLimits: { freeFailures: 2, firstWaitMs: 30_000 }, trustedProxies: ["127.0.0.1"] });
    const post = (t: typeof proxied, forwardedFor: string, token: string) =>
      t.call("POST", "/api/session", {
        headers: { origin: t.origin, "content-type": "application/json", "x-forwarded-for": forwardedFor },
        body: JSON.stringify({ token }),
      });
    // One till sends wrong tokens and waits; another till behind the same proxy still signs in.
    expect((await post(proxied, "192.0.2.7", "wrong")).status).toBe(401);
    expect((await post(proxied, "192.0.2.7", "wrong")).status).toBe(401);
    expect((await post(proxied, "192.0.2.7", TOKEN)).status).toBe(429);
    expect((await post(proxied, "192.0.2.8", TOKEN)).status).toBe(200);

    // Without --trusted-proxy the header changes nothing: a client cannot dodge the wait with it.
    const direct = await start({ accessToken: TOKEN, signInLimits: { freeFailures: 2, firstWaitMs: 30_000 } });
    expect((await post(direct, "192.0.2.7", "wrong")).status).toBe(401);
    expect((await post(direct, "192.0.2.8", "wrong")).status).toBe(401);
    expect((await post(direct, "192.0.2.9", TOKEN)).status).toBe(429);
  });
});

describe("POS server: its own certificate", () => {
  it("speaks HTTPS only, and marks every session cookie Secure", async () => {
    const tlsDir = mkdtempSync(path.join(tmpdir(), "ltr-pos-tls-"));
    try {
      const [cert, key] = [path.join(tlsDir, "cert.pem"), path.join(tlsDir, "key.pem")];
      execFileSync(
        "openssl",
        ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", cert, "-days", "1", "-subj", "/CN=127.0.0.1"],
        { stdio: "ignore" },
      );
      const server = createPosServer({
        network: "regtest",
        wallet: fakeWallet().wallet,
        host: "127.0.0.1",
        staticDir: dir,
        invoiceExpiry: 900,
        invoicesPerMinute: 30,
        tls: { cert: readFileSync(cert), key: readFileSync(key) },
      });
      await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
      servers.push({ close: () => server.close() });
      const port = (server.address() as AddressInfo).port;
      const answer = await new Promise<{ status: number; cookie: string; encrypted: boolean }>((resolve, reject) => {
        const req = httpsRequest(
          {
            host: "127.0.0.1",
            port,
            path: "/api/session",
            headers: { host: `127.0.0.1:${port}`, "sec-fetch-site": "same-origin" },
            rejectUnauthorized: false,
          },
          (res) => {
            const encrypted = (res.socket as { encrypted?: boolean } | null)?.encrypted === true;
            res.resume();
            res.on("end", () => resolve({ status: res.statusCode ?? 0, cookie: String(res.headers["set-cookie"]), encrypted }));
          },
        );
        req.on("error", reject);
        req.end();
      });
      expect(answer.status).toBe(200);
      expect(answer.encrypted).toBe(true);
      expect(answer.cookie).toMatch(new RegExp(`^ltr_pos_session_${port}=[0-9a-f]{64}; Path=/; HttpOnly; SameSite=Strict; Secure$`));
      // Plain HTTP to the same port gets no answer.
      await expect(
        new Promise((resolve, reject) => {
          const req = request({ host: "127.0.0.1", port, path: "/api/session", headers: { host: `127.0.0.1:${port}` } }, resolve);
          req.on("error", reject);
          req.end();
        }),
      ).rejects.toThrow();
    } finally {
      rmSync(tlsDir, { recursive: true, force: true });
    }
  });
});

describe("POS server: the session cookie over https", () => {
  it("is Secure for a till that opens the public https:// address, never over plain http", async () => {
    const t = await start({
      accessToken: TOKEN,
      allowHosts: ["till.example.com", "192.168.1.20"],
      publicUrl: "https://till.example.com/",
    });
    const signIn = (host: string, origin: string) =>
      t.call("POST", "/api/session", {
        headers: { host, origin, "content-type": "application/json", "sec-fetch-site": "same-origin" },
        body: JSON.stringify({ token: TOKEN }),
      });
    // Through the TLS reverse proxy, which passes the public name on in Host.
    const viaProxy = await signIn("till.example.com", "https://till.example.com");
    expect(viaProxy.status).toBe(200);
    const set = String(viaProxy.headers["set-cookie"]);
    expect(set).toMatch(new RegExp(`^ltr_pos_session_${t.port}=[0-9a-f]{64}; Path=/; HttpOnly; SameSite=Strict; Secure$`));
    // Signing out there clears it with the same attributes.
    const cookie = set.split(";")[0] ?? "";
    const csrf = (viaProxy.json as { csrf: string }).csrf;
    const out = await t.call("DELETE", "/api/session", {
      headers: { host: "till.example.com", origin: "https://till.example.com", cookie, "x-csrf-token": csrf },
    });
    expect(out.status).toBe(204);
    expect(String(out.headers["set-cookie"])).toMatch(/; Secure; Max-Age=0$/);
    // Plain http on loopback and on the local network keeps working: no Secure, which a browser would
    // refuse to keep from an http:// page.
    for (const host of [`127.0.0.1:${t.port}`, `192.168.1.20:${t.port}`]) {
      const plain = await signIn(host, `http://${host}`);
      expect(plain.status, host).toBe(200);
      expect(String(plain.headers["set-cookie"]), host).toMatch(/; Path=\/; HttpOnly; SameSite=Strict$/);
    }
  });

  it("is Secure for a request that reached the server over TLS, and only then without a public address", () => {
    expect(secureCookie({ socket: { encrypted: true } as never, headers: { host: "127.0.0.1:1" } }, undefined)).toBe(true);
    expect(secureCookie({ socket: {} as never, headers: { host: "127.0.0.1:1" } }, undefined)).toBe(false);
    expect(secureCookie({ socket: {} as never, headers: { host: "Till.Example.com" } }, "till.example.com")).toBe(true);
    expect(secureCookie({ socket: {} as never, headers: { host: "till.example.com" } }, undefined)).toBe(false);
    // X-Forwarded-Proto is never trusted.
    expect(secureCookie({ socket: {} as never, headers: { host: "127.0.0.1:1", "x-forwarded-proto": "https" } }, undefined)).toBe(false);
  });
});

describe("POS server: the app", () => {
  it("serves the app with a strict content security policy", async () => {
    const t = await start();
    const r = await t.call("GET", "/");
    expect(r.status).toBe(200);
    expect(r.text).toContain("<title>POS</title>");
    expect(r.headers["content-security-policy"]).toContain("default-src 'self'");
    expect(r.headers["content-security-policy"]).toContain("frame-ancestors 'none'");
    expect(r.headers["x-frame-options"]).toBe("DENY");
    expect(r.headers["cache-control"]).toBe("no-cache");
    const js = await t.call("GET", "/assets/app-abc.js");
    expect(js.headers["content-type"]).toContain("text/javascript");
    expect(js.headers["cache-control"]).toContain("immutable");
    // Any other path is the app (client-side routes).
    expect((await t.call("GET", "/receipt")).text).toContain("<title>POS</title>");
  });

  it("serves nothing outside its directory", async () => {
    const t = await start();
    for (const p of ["/../ltr-pos-secret.txt", "/%2e%2e/ltr-pos-secret.txt", "/..%2fltr-pos-secret.txt", "/assets/../../ltr-pos-secret.txt"]) {
      const r = await t.call("GET", p);
      expect(r.text, p).not.toContain("secret");
    }
  });

  it("serves the installable app's worker and manifest, and a real 404 for a missing file, never the page", async () => {
    const t = await start();
    const sw = await t.call("GET", "/sw.js");
    expect(sw.status).toBe(200);
    expect(sw.headers["content-type"]).toContain("text/javascript");
    // The browser checks the worker for a new version: it must never be kept as immutable.
    expect(sw.headers["cache-control"]).toBe("no-cache");
    const manifest = await t.call("GET", "/manifest.webmanifest");
    expect(manifest.headers["content-type"]).toBe("application/manifest+json");
    for (const p of ["/workbox-123.js", "/assets/app-old.js", "/icon-512.png", "/missing.webmanifest"]) {
      const r = await t.call("GET", p);
      expect(r.status, p).toBe(404);
      expect(r.headers["content-type"], p).toContain("text/plain");
      expect(r.text, p).not.toContain("<title>POS</title>");
      expect(r.headers["content-security-policy"], p).toContain("default-src 'self'");
    }
    expect((await t.call("HEAD", "/missing.js")).status).toBe(404);
    // A path without a dot is still the app.
    expect((await t.call("GET", "/sale")).text).toContain("<title>POS</title>");
  });

  it("answers only GET for the app", async () => {
    const t = await start();
    expect((await t.call("POST", "/")).status).toBe(405);
    expect((await t.call("GET", "/api/other")).status).toBe(404);
  });
});
