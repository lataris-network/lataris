import { describe, expect, it } from "vitest";
import {
  ALL_ENDPOINTS,
  EXPLORER_ENDPOINTS,
  GENERAL,
  GROUPS,
  REGION_CREDIT,
  WALLET_BASE,
  WALLET_ENDPOINTS,
  WALLET_ERRORS,
  WALLET_LIMITS,
} from "./apidocs";

describe("the documented routes", () => {
  it("has every explorer route, once", () => {
    expect(EXPLORER_ENDPOINTS.map((e) => e.path)).toEqual([
      "/api/summary",
      "/api/blocks?before=&limit=",
      "/api/block/{id}?page=",
      "/api/tx/{txid}",
      "/api/address/{address}?older=&newer=",
      "/api/mempool",
      "/api/search?q=",
      "/api/stamp/{digest}",
      "/api/supply",
      "/api/mining?window=",
      "/api/network?window=",
      "/api/reorgs?limit=",
      "/api/outputs",
      "/api/events",
      "/api/health",
      "/api/stats",
    ]);
  });
  it("has every wallet service route under its base", () => {
    expect(WALLET_ENDPOINTS.map((e) => `${e.method} ${e.path}`)).toEqual([
      `GET ${WALLET_BASE}/tip`,
      `POST ${WALLET_BASE}/history`,
      `POST ${WALLET_BASE}/txs`,
      `GET ${WALLET_BASE}/fees`,
      `POST ${WALLET_BASE}/broadcast`,
    ]);
    expect(WALLET_BASE).toBe("/api/wallet/v1");
  });
  it("has complete entries: a path, a summary, an example, no repeated anchor", () => {
    for (const e of ALL_ENDPOINTS) {
      expect(e.path.startsWith("/api/"), e.id).toBe(true);
      expect(e.summary.length, e.id).toBeGreaterThan(20);
      expect(e.answer.trim().length, e.id).toBeGreaterThan(10);
      expect(e.id, e.id).toMatch(/^[a-z][a-z-]*$/);
    }
    const ids = ALL_ENDPOINTS.map((e) => e.id);
    expect(new Set(ids).size).toBe(ids.length);
  });
  it("describes every query field a path names, and every body field", () => {
    for (const e of ALL_ENDPOINTS) {
      const named = [...e.path.matchAll(/[?&]([a-z]+)=/g)].map((m) => m[1]);
      expect(e.query?.map((f) => f.name) ?? [], e.id).toEqual(named);
      for (const f of [...(e.query ?? []), ...(e.body ?? [])]) expect(f.text.length, `${e.id} ${f.name}`).toBeGreaterThan(10);
    }
    for (const e of WALLET_ENDPOINTS.filter((x) => x.method === "POST")) expect(e.body?.length, e.id).toBeGreaterThan(0);
  });
  it("shows JSON where it says JSON", () => {
    for (const e of ALL_ENDPOINTS.filter((x) => x.id !== "events")) {
      // "…" marks what an example leaves out; it is not JSON, so take it out before parsing.
      const text = e.answer.replace(/,?\s*…\s*/g, " ");
      expect(() => JSON.parse(text), e.id).not.toThrow();
    }
  });
  it("lists the stream's events", () => {
    const events = EXPLORER_ENDPOINTS.find((e) => e.id === "events");
    for (const name of ["block", "reorg", "mempool"]) expect(events?.answer).toContain(`event: ${name}`);
  });
});

describe("the wallet service's tables", () => {
  it("names every error code", () => {
    expect(WALLET_ERRORS.map((e) => e.name)).toEqual([
      "bad_request",
      "too_many_keys",
      "too_many_txids",
      "too_large",
      "key_budget",
      "byte_budget",
      "rate_limited",
      "busy",
      "unavailable",
      "rejected",
      "missing_inputs",
      "already_confirmed",
    ]);
    for (const e of WALLET_ERRORS) expect(e.text, e.name).toMatch(/^\d{3}\. .{10,}/);
  });
  it("states its limits", () => {
    const text = WALLET_LIMITS.map((l) => l.text).join(" ");
    for (const part of ["5 a second", "bursts of 40", "20 000", "10 minutes", "8 MiB", "10 seconds", "bursts of 3", "429"]) {
      expect(text).toContain(part);
    }
  });
});

describe("the general rules and the credit", () => {
  it("states the explorer's rate limit and the CORS rule", () => {
    const text = GENERAL.map((g) => g.text).join(" ");
    expect(text).toContain("20 requests a second");
    expect(text).toContain("bursts of up to 100");
    expect(text).toContain("/api/stats and /api/region");
  });
  it("credits DB-IP with its licence", () => {
    expect(REGION_CREDIT.text).toBe("IP Geolocation by DB-IP");
    expect(REGION_CREDIT.href).toBe("https://db-ip.com");
    expect(REGION_CREDIT.licence).toBe("CC BY 4.0");
    expect(REGION_CREDIT.licenceHref).toBe("https://creativecommons.org/licenses/by/4.0/");
  });
  it("has the three groups, each with entries", () => {
    expect(GROUPS.map((g) => g.title)).toEqual(["Explorer routes", "Wallet service", "Region hint"]);
    for (const g of GROUPS) expect(g.endpoints.length).toBeGreaterThan(0);
  });
});
