// Tests for scripts/cdp.mjs: finding the debugging endpoint on IPv4 or IPv6 loopback.

import http from "node:http";
import { afterEach, describe, expect, it } from "vitest";

import { findCdp } from "./cdp.mjs";

const servers = [];
const serve = (host) =>
  new Promise((resolve) => {
    const s = http.createServer((_q, r) => r.end("{}"));
    servers.push(s);
    s.listen(0, host, () => resolve(s.address().port));
  });
afterEach(() => servers.splice(0).forEach((s) => s.close()));

describe("findCdp", () => {
  it("finds a port bound on IPv4 only", async () => {
    const port = await serve("127.0.0.1");
    expect((await findCdp(port, ["127.0.0.1", "[::1]"])).base).toBe(`http://127.0.0.1:${port}`);
  });

  it("finds a port bound on IPv6 only, and says why the IPv4 try failed", async () => {
    const port = await serve("::1");
    const found = await findCdp(port, ["127.0.0.1", "[::1]"]);
    expect(found.base).toBe(`http://[::1]:${port}`);
    expect(found.errors).toEqual([`http://127.0.0.1:${port}: ECONNREFUSED`]);
  });

  it("reports every host's error when nothing answers", async () => {
    const found = await findCdp(1, ["127.0.0.1", "[::1]"]);
    expect(found.base).toBeUndefined();
    expect(found.errors).toHaveLength(2);
  });
});
