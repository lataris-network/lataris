import { afterEach, describe, expect, it, vi } from "vitest";
import { parseConfig } from "../server/src/config";
import { connect, signIn } from "./api";
import { hasTokenParam, tokenFromInput, tokenFromLink } from "./token";

// Tokens the server accepts (server/src/config.ts): random hex, upper-case hex, base64, base64url.
const HEX = "523eda73e86379d54f9d80fc277d38be7a65ea6ccf133ecb9003f045ee4fb862";
const UPPER = HEX.toUpperCase();
const B64 = "q2Hh+cmdl/QWNjZXNzVG9rZW4xMjM0NTY3ODkwYWI=";
const B64URL = "q2Hh-cmdl_QWNjZXNzVG9rZW4xMjM0NTY3ODkw~.x";
const HEX32 = "6651a21794171d0ef8cd659c4e1b4d80";
const TOKENS = [HEX, UPPER, B64, B64URL, HEX32];

describe("the access token in a sign-in link", () => {
  it("takes every token the server accepts exactly as written, case kept", () => {
    for (const t of TOKENS) {
      expect(parseConfig(["--network", "regtest"], { LTR_POS_ACCESS_TOKEN: t }).accessToken).toBe(t);
      expect(tokenFromLink(`#token=${t}`)).toBe(t);
      expect(tokenFromLink(`http://192.168.1.5:47338/#token=${t}`)).toBe(t);
      expect(tokenFromLink(`  http://till.local:47338/?x=1#token=${t}&from=print \n`)).toBe(t);
      expect(tokenFromInput(t)).toBe(t);
      expect(tokenFromInput(`http://till.local/#token=${t}`)).toBe(t);
    }
  });

  it("finds no token where there is none", () => {
    for (const text of ["", "#", "#token=", "#tokens=abc", "#mytoken=abc", "http://till.local/", "#token=a%20b"]) {
      expect(tokenFromLink(text), text).toBeNull();
    }
    expect(hasTokenParam("#token=")).toBe(true);
    expect(hasTokenParam("#x=1&token=abc")).toBe(true);
    expect(hasTokenParam("#tokens=abc")).toBe(false);
    expect(hasTokenParam("")).toBe(false);
  });
});

describe("signing in from the page address", () => {
  const sessionAnswer = () => new Response(JSON.stringify({ csrf: "c".repeat(64), network: "regtest" }), { status: 200 });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  function page(hash: string) {
    const replaced: string[] = [];
    const location = { hash, pathname: "/", search: "" } as unknown as Location;
    const history = { replaceState: (_d: unknown, _t: string, url: string) => replaced.push(url) } as unknown as History;
    return { location, history, replaced };
  }

  it("signs in with the link's token, unchanged, and removes it from the address", async () => {
    for (const t of TOKENS) {
      const fetch = vi.fn(() => Promise.resolve(sessionAnswer()));
      vi.stubGlobal("fetch", fetch);
      const p = page(`#token=${t}`);
      const till = await connect(p.location, p.history);
      expect(till?.session.network).toBe("regtest");
      expect(p.replaced).toEqual(["/"]);
      const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
      expect([url, init.method, JSON.parse(String(init.body))]).toEqual(["/api/session", "POST", { token: t }]);
    }
  });

  it("removes a token= hash it cannot use too, and asks for the token", async () => {
    const fetch = vi.fn(() => Promise.resolve(new Response(JSON.stringify({ error: "sign in" }), { status: 401 })));
    vi.stubGlobal("fetch", fetch);
    const p = page("#token=a%20b");
    expect(await connect(p.location, p.history)).toBeNull();
    expect(p.replaced).toEqual(["/"]);
    expect((fetch.mock.calls[0] as unknown as [string, RequestInit])[1].method).toBe("GET");
  });

  it("leaves another hash alone", async () => {
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(sessionAnswer())));
    const p = page("#main");
    await connect(p.location, p.history);
    expect(p.replaced).toEqual([]);
  });

  it("sends the token from a pasted link, not the whole link", async () => {
    const fetch = vi.fn(() => Promise.resolve(sessionAnswer()));
    vi.stubGlobal("fetch", fetch);
    await signIn(`http://till.local:47338/#token=${B64}`);
    const [, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
    expect(JSON.parse(String(init.body))).toEqual({ token: B64 });
  });
});
