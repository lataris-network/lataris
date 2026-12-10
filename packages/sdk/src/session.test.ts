import { describe, expect, it } from "vitest";
import { AuthError, HttpError, ResponseError } from "./errors.js";
import { tokenFromLink, WalletSession } from "./session.js";
import { invoiceJson, json, mockFetch, rpcResult } from "./test-util.js";
import { WalletClient } from "./wallet.js";

const TOKEN = "0123456789abcdef".repeat(4);

describe("browser session (ltr-walletd web API, and the POS server)", () => {
  it("reads a sign-in token from a link, a pasted link or the bare token", () => {
    expect(tokenFromLink(`http://127.0.0.1:47534/#token=${TOKEN}`)).toBe(TOKEN);
    expect(tokenFromLink(` ${TOKEN.toUpperCase()} `)).toBe(TOKEN);
    expect(tokenFromLink(`#a=1&token=${TOKEN}`)).toBe(TOKEN);
    expect(tokenFromLink(`#token=${TOKEN}0`)).toBeNull();
    expect(tokenFromLink("#token=abc")).toBeNull();
  });

  it("resumes a session, or says there is none", async () => {
    const m = mockFetch(() => json({ csrf: "c1", network: "regtest" }));
    const s = await WalletSession.resume({ fetch: m.fetch, baseUrl: "http://127.0.0.1:9/" });
    expect(s?.network).toBe("regtest");
    expect(m.calls[0]?.url).toBe("http://127.0.0.1:9/api/session");
    expect(m.calls[0]?.credentials).toBe("same-origin");
    const none = mockFetch(() => json({ error: "sign in" }, 401));
    expect(await WalletSession.resume({ fetch: none.fetch })).toBeNull();
    const broken = mockFetch(() => json({ network: "regtest" }));
    await expect(WalletSession.resume({ fetch: broken.fetch })).rejects.toBeInstanceOf(ResponseError);
  });

  it("signs in once with the token, then calls with the CSRF token", async () => {
    const m = mockFetch((req) => {
      if (req.url === "/api/session" && req.method === "POST") {
        return (req.body as { token: string }).token === TOKEN ? json({ csrf: "c2", network: "regtest" }) : json({ error: "no" }, 401);
      }
      if (req.url === "/api/rpc") {
        return req.headers["x-csrf-token"] === "c2" ? rpcResult(req, invoiceJson()) : json({ error: "csrf" }, 403);
      }
      return json({}, 404);
    });
    const s = await WalletSession.signIn(TOKEN, { fetch: m.fetch });
    const w = new WalletClient(s, s.network);
    const inv = await w.getInvoice(7);
    expect(inv.amount).toBe(150_000_000n);
    expect(m.calls[1]?.body).toEqual({ jsonrpc: "2.0", id: 1, method: "getinvoice", params: { id: 7 } });
    await expect(WalletSession.signIn("f".repeat(64), { fetch: m.fetch })).rejects.toBeInstanceOf(AuthError);
  });

  it("reports refusals with the server's reason", async () => {
    const m = mockFetch((req) =>
      req.url.endsWith("/api/session") ? json({ csrf: "c", network: "regtest" }) : json({ error: "method not allowed here" }, 403),
    );
    const s = await WalletSession.resume({ fetch: m.fetch });
    const e = await s?.call("stop").catch((x: unknown) => x);
    expect(e).toBeInstanceOf(HttpError);
    expect((e as HttpError).status).toBe(403);
    expect((e as HttpError).message).toContain("method not allowed here");
  });

  it("signs out", async () => {
    const m = mockFetch((req) => (req.method === "GET" ? json({ csrf: "c3", network: "main" }) : new Response(null, { status: 204 })));
    const s = await WalletSession.resume({ fetch: m.fetch });
    await s?.signOut();
    expect(m.calls[1]?.method).toBe("DELETE");
    expect(m.calls[1]?.headers["x-csrf-token"]).toBe("c3");
  });
});
