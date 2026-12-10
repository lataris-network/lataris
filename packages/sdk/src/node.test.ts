import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { CredentialsError } from "./errors.js";
import { cookieAuth, nodeCookiePath, parseCookie, readCookie, walletCookiePath } from "./node.js";
import { JsonRpcClient } from "./rpc.js";
import { json, mockFetch, rpcResult } from "./test-util.js";

const dir = mkdtempSync(path.join(tmpdir(), "ltr-sdk-"));
afterAll(() => rmSync(dir, { recursive: true, force: true }));

describe("cookie files (@ltr/sdk/node)", () => {
  it("knows where the services write them", () => {
    expect(nodeCookiePath("regtest", "/d")).toBe(path.join("/d", "regtest", ".cookie"));
    expect(walletCookiePath("main", undefined, "/d")).toBe(path.join("/d", "main", "wallet", ".cookie"));
    expect(walletCookiePath("main", "/w")).toBe(path.join("/w", ".cookie"));
  });

  it("parses user:password, and nothing else", () => {
    expect(parseCookie("__cookie__:abc\n")).toEqual({ username: "__cookie__", password: "abc" });
    expect(parseCookie("u:p:q")).toEqual({ username: "u", password: "p:q" });
    for (const bad of ["", "nocolon", ":p", "u:", "a:b\nc:d"]) expect(() => parseCookie(bad), bad).toThrow(CredentialsError);
  });

  it("reads the file, and says so when it is missing", async () => {
    const f = path.join(dir, ".cookie");
    writeFileSync(f, "__cookie__:00ff\n");
    expect(await readCookie(f)).toEqual({ username: "__cookie__", password: "00ff" });
    await expect(readCookie(path.join(dir, "missing"))).rejects.toThrow(/is the service running/);
  });

  it("follows a restarted service's new cookie", async () => {
    const f = path.join(dir, "restart.cookie");
    writeFileSync(f, "__cookie__:old");
    const m = mockFetch((req) =>
      req.headers.authorization === `Basic ${btoa("__cookie__:new")}` ? rpcResult(req, 1) : json({}, 401),
    );
    const c = new JsonRpcClient({ url: "http://127.0.0.1:1/", auth: cookieAuth(f), fetch: m.fetch });
    await expect(c.call("x")).rejects.toThrow(/401/);
    writeFileSync(f, "__cookie__:new");
    expect(await c.call("x")).toBe(1);
  });
});
