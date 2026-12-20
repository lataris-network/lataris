import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, api, errorText, historyCursor, resultPath } from "./api";

afterEach(() => vi.unstubAllGlobals());

describe("api", () => {
  it("maps search results to app paths", () => {
    expect(resultPath({ type: "block", id: "00ab" })).toBe("/block/00ab");
    expect(resultPath({ type: "tx", id: "ff" })).toBe("/tx/ff");
    expect(resultPath({ type: "address", id: "rlt1x" })).toBe("/address/rlt1x");
  });

  it("asks for the insight routes", async () => {
    const fetch = vi.fn(async () => new Response("{}"));
    vi.stubGlobal("fetch", fetch);
    await api.supply();
    await api.mining(500);
    await api.network(1000);
    await api.reorgs();
    await api.outputs();
    expect(fetch.mock.calls.map((c) => (c as unknown[])[0])).toEqual([
      "/api/supply",
      "/api/mining?window=500",
      "/api/network?window=1000",
      "/api/reorgs?limit=50",
      "/api/outputs",
    ]);
  });

  it("pages an address's history by cursor, never by a page number", async () => {
    const fetch = vi.fn(async () => new Response("{}"));
    vi.stubGlobal("fetch", fetch);
    await api.address("tlt1x", null);
    await api.address("tlt1x", { older: "120.3" });
    await api.address("tlt1x", { newer: "7.0" });
    expect(fetch.mock.calls.map((c) => (c as unknown[])[0])).toEqual([
      "/api/address/tlt1x",
      "/api/address/tlt1x?older=120.3",
      "/api/address/tlt1x?newer=7.0",
    ]);
    const at = (search: string) => historyCursor(new URLSearchParams(search));
    expect(at("older=120.3&page=2")).toEqual({ older: "120.3" });
    expect(at("newer=7.0")).toEqual({ newer: "7.0" });
    for (const bad of ["", "page=4", "older=12", "older=x.1", "newer=1.2.3", "older=-1.0"]) expect(at(bad)).toBeNull();
  });

  it("encodes what it sends", async () => {
    const fetch = vi.fn(async () => new Response(JSON.stringify({ type: "tx", id: "a" })));
    vi.stubGlobal("fetch", fetch);
    await api.search("a b/c");
    expect(fetch).toHaveBeenCalledWith("/api/search?q=a%20b%2Fc", expect.anything());
  });

  it("turns error bodies into ApiError with the status", async () => {
    vi.stubGlobal("fetch", async () => new Response(JSON.stringify({ error: "no block at height 9" }), { status: 404 }));
    await expect(api.block("9", 0)).rejects.toEqual(new ApiError(404, "no block at height 9"));
    const err = await api.block("9", 0).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect((err as ApiError).status).toBe(404);
  });

  it("says a bad address in one plain sentence and keeps other messages", () => {
    const plain = "That is not a valid Lataris address.";
    expect(errorText("not a devnet address: not a valid bech32m address: decoding segwit address failed")).toBe(plain);
    expect(errorText("decoding segwit address failed")).toBe(plain);
    expect(errorText("not a valid Bech32m address: invalid checksum")).toBe(plain);
    expect(errorText("no block at height 9")).toBe("no block at height 9");
    expect(errorText("not a devnet address: address is for main, expected devnet")).toBe(
      "not a testnet address: address is for main, expected testnet",
    );
  });

  it("reports an unreachable explorer as status 0", async () => {
    vi.stubGlobal("fetch", async () => {
      throw new TypeError("network");
    });
    const err = await api.summary().catch((e: unknown) => e);
    expect((err as ApiError).status).toBe(0);
  });
});
