import { afterEach, describe, expect, it } from "vitest";
import {
  AuthError,
  BrowserCredentialsError,
  HttpError,
  InsufficientFundsError,
  LtrError,
  NoWalletError,
  ResponseError,
  RpcError,
  TransportError,
  WalletLockedError,
  WrongPasswordError,
} from "./errors.js";
import { JsonRpcClient } from "./rpc.js";
import { json, mockFetch, rpcFailure, rpcResult } from "./test-util.js";

const URL_ = "http://127.0.0.1:47534/";

describe("JSON-RPC transport", () => {
  afterEach(() => {
    delete (globalThis as { document?: unknown }).document;
  });

  it("posts JSON-RPC 2.0 with Basic auth and returns the result", async () => {
    const m = mockFetch((req) => rpcResult(req, 42));
    const c = new JsonRpcClient({ url: URL_, auth: { username: "__cookie__", password: "ab" }, fetch: m.fetch });
    expect(await c.call("getblockcount")).toBe(42);
    const req = m.calls[0];
    expect(req?.method).toBe("POST");
    expect(req?.url).toBe(URL_);
    expect(req?.headers.authorization).toBe(`Basic ${btoa("__cookie__:ab")}`);
    expect(req?.headers["content-type"]).toBe("application/json");
    expect(req?.body).toEqual({ jsonrpc: "2.0", id: 1, method: "getblockcount", params: [] });
    await c.call("getblockhash", [3]);
    expect((m.calls[1]?.body as { id: number }).id).toBe(2);
  });

  it("maps JSON-RPC errors to typed errors", async () => {
    const cases: [number, new (...a: never[]) => RpcError][] = [
      [-6, InsufficientFundsError],
      [-13, WalletLockedError],
      [-14, WrongPasswordError],
      [-18, NoWalletError],
      [-26, RpcError],
    ];
    for (const [code, type] of cases) {
      const m = mockFetch((req) => rpcFailure(req, code, "nope"));
      const c = new JsonRpcClient({ url: URL_, fetch: m.fetch });
      const e = await c.call("send").catch((x: unknown) => x);
      expect(e).toBeInstanceOf(type);
      expect(e).toBeInstanceOf(LtrError);
      expect((e as RpcError).code).toBe(code);
      expect((e as RpcError).method).toBe("send");
      expect((e as RpcError).rpcMessage).toBe("nope");
    }
  });

  it("re-reads a credential function once after a 401, then gives up", async () => {
    let reads = 0;
    const auth = () => {
      reads += 1;
      return { username: "__cookie__", password: reads === 1 ? "old" : "new" };
    };
    const m = mockFetch((req) =>
      req.headers.authorization === `Basic ${btoa("__cookie__:new")}` ? rpcResult(req, "ok") : json({}, 401),
    );
    const c = new JsonRpcClient({ url: URL_, auth, fetch: m.fetch });
    expect(await c.call("x")).toBe("ok");
    expect(reads).toBe(2);
    // The new credentials are kept.
    expect(await c.call("x")).toBe("ok");
    expect(reads).toBe(2);

    const refused = mockFetch(() => new Response("go away", { status: 401 }));
    const d = new JsonRpcClient({ url: URL_, auth, fetch: refused.fetch });
    const e = await d.call("x").catch((x: unknown) => x);
    expect(e).toBeInstanceOf(AuthError);
    expect(refused.calls).toHaveLength(2);
    expect((e as AuthError).body).toBe("go away");
  });

  it("does not retry fixed credentials", async () => {
    const m = mockFetch(() => json({}, 401));
    const c = new JsonRpcClient({ url: URL_, auth: { username: "u", password: "p" }, fetch: m.fetch });
    await expect(c.call("x")).rejects.toBeInstanceOf(AuthError);
    expect(m.calls).toHaveLength(1);
  });

  it("reports HTTP errors, broken answers and unreachable services", async () => {
    const http = new JsonRpcClient({ url: URL_, fetch: mockFetch(() => new Response("bad host", { status: 421 })).fetch });
    const e = await http.call("x").catch((x: unknown) => x);
    expect(e).toBeInstanceOf(HttpError);
    expect((e as HttpError).status).toBe(421);

    const notJson = new JsonRpcClient({ url: URL_, fetch: mockFetch(() => new Response("<html>")).fetch });
    await expect(notJson.call("x")).rejects.toBeInstanceOf(ResponseError);

    const wrongId = new JsonRpcClient({ url: URL_, fetch: mockFetch(() => json({ jsonrpc: "2.0", id: 99, result: 1 })).fetch });
    await expect(wrongId.call("x")).rejects.toThrow(/another request/);

    const neither = new JsonRpcClient({ url: URL_, fetch: mockFetch((r) => json({ id: (r.body as { id: number }).id })).fetch });
    await expect(neither.call("x")).rejects.toThrow(/neither a result nor an error/);

    const down = new JsonRpcClient({
      url: URL_,
      fetch: (() => Promise.reject(new TypeError("fetch failed"))) as typeof fetch,
    });
    const t = await down.call("x").catch((x: unknown) => x);
    expect(t).toBeInstanceOf(TransportError);
    expect((t as TransportError).timedOut).toBe(false);
  });

  it("gives up after the timeout", async () => {
    const hang = ((_: unknown, init?: RequestInit) =>
      new Promise((_resolve, reject) => {
        // As the real fetch: an already-aborted signal rejects at once.
        if (init?.signal?.aborted) reject(init.signal.reason);
        init?.signal?.addEventListener("abort", () => reject(init.signal?.reason));
      })) as typeof fetch;
    const c = new JsonRpcClient({ url: URL_, fetch: hang, timeoutMs: 20 });
    const e = await c.call("x").catch((x: unknown) => x);
    expect(e).toBeInstanceOf(TransportError);
    expect((e as TransportError).timedOut).toBe(true);
    // A caller's own abort is not a timeout.
    const ac = new AbortController();
    const p = new JsonRpcClient({ url: URL_, fetch: hang }).call("x", [], { signal: ac.signal }).catch((x: unknown) => x);
    ac.abort();
    const a = await p;
    expect(a).toBeInstanceOf(TransportError);
    expect((a as TransportError).timedOut).toBe(false);
  });

  it("refuses bigint parameters: the services read a bare number as whole LTR", async () => {
    const m = mockFetch((req) => rpcResult(req, null));
    const c = new JsonRpcClient({ url: URL_, fetch: m.fetch });
    await expect(c.call("send", { amount: 5n })).rejects.toThrow(/decimal strings/);
    expect(m.calls).toHaveLength(0);
  });

  it("batches, reporting each failed call in its place", async () => {
    const m = mockFetch((req) => {
      const calls = req.body as { id: number; method: string }[];
      // Out of order, as a server may answer.
      return json(
        calls
          .map((c) =>
            c.method === "bad"
              ? { jsonrpc: "2.0", id: c.id, error: { code: -8, message: "no" } }
              : { jsonrpc: "2.0", id: c.id, result: c.method },
          )
          .reverse(),
      );
    });
    const c = new JsonRpcClient({ url: URL_, fetch: m.fetch });
    const r = await c.batch([{ method: "a" }, { method: "bad" }, { method: "c", params: [1] }]);
    expect(r[0]).toEqual({ ok: true, result: "a" });
    expect(r[1]?.ok).toBe(false);
    expect(r[2]).toEqual({ ok: true, result: "c" });
    expect(await c.batch([])).toEqual([]);
  });

  it("refuses credentials in a browser", () => {
    (globalThis as { document?: unknown }).document = {};
    expect(() => new JsonRpcClient({ url: URL_, auth: { username: "u", password: "p" } })).toThrow(BrowserCredentialsError);
    // Without credentials (a page calling its own server) it is allowed.
    expect(() => new JsonRpcClient({ url: "/api" })).not.toThrow();
  });
});
