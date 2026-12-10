import { describe, expect, it } from "vitest";
import { clientAddress, clientKey, DEFAULT_SIGN_IN_LIMITS, SignInLimiter, trustedProxyList } from "./signin-limit.js";

describe("wrong access tokens, per address", () => {
  it("lets five through, then makes the address wait, twice as long each time, up to 15 minutes", () => {
    let t = 0;
    const l = new SignInLimiter(() => t);
    for (let i = 0; i < 4; i += 1) expect(l.failed("a")).toBe(0);
    expect(l.waitMs("a")).toBe(0);
    expect(l.failed("a")).toBe(30_000);
    expect(l.waitMs("a")).toBe(30_000);
    t += 10_000;
    expect(l.waitMs("a")).toBe(20_000);
    // Another address is not held up.
    expect(l.waitMs("b")).toBe(0);
    t += 20_000;
    expect(l.waitMs("a")).toBe(0);
    const waits = [];
    for (let i = 0; i < 8; i += 1) {
      const w = l.failed("a");
      waits.push(w);
      t += w;
    }
    expect(waits).toEqual([60_000, 120_000, 240_000, 480_000, 900_000, 900_000, 900_000, 900_000]);
    // The right token starts it afresh.
    l.succeeded("a");
    expect(l.waitMs("a")).toBe(0);
    expect(l.failed("a")).toBe(0);
  });

  it("forgets an address after an hour without a wrong token", () => {
    let t = 0;
    const l = new SignInLimiter(() => t);
    for (let i = 0; i < 4; i += 1) l.failed("a");
    t += DEFAULT_SIGN_IN_LIMITS.forgetMs + 1;
    expect(l.failed("a")).toBe(0);
  });

  it("tracks a bounded number of addresses, however many send wrong tokens", () => {
    let t = 0;
    const l = new SignInLimiter(() => t);
    for (let i = 0; i < 20_000; i += 1) {
      t += 1;
      l.failed(`10.${(i >> 16) & 255}.${(i >> 8) & 255}.${i & 255}`);
    }
    expect(l.size).toBe(DEFAULT_SIGN_IN_LIMITS.maxTracked);
    // The newest are kept.
    for (let i = 0; i < 4; i += 1) l.failed("10.0.78.31");
    expect(l.waitMs("10.0.78.31")).toBeGreaterThan(0);
  });

  it("counts IPv4 addresses as they are and IPv6 addresses by their /64", () => {
    expect(clientKey("192.168.1.20")).toBe("192.168.1.20");
    expect(clientKey("::ffff:192.168.1.20")).toBe("192.168.1.20");
    expect(clientKey("2001:db8:1:2:aaaa::1")).toBe("2001:db8:1:2::/64");
    expect(clientKey("2001:0db8:0001:0002:ffff:ffff:ffff:ffff")).toBe("2001:db8:1:2::/64");
    expect(clientKey("fe80::1%eth0")).toBe("fe80:0:0:0::/64");
    expect(clientKey("::1")).toBe("0:0:0:0::/64");
    expect(clientKey(undefined)).toBe("unknown");
  });
});

describe("the client address behind a reverse proxy", () => {
  const proxies = trustedProxyList(["127.0.0.1", "10.0.0.0/8", "::1"]);

  it("reads X-Forwarded-For only from a trusted proxy, from the right", () => {
    expect(clientAddress("127.0.0.1", "192.0.2.7", proxies)).toBe("192.0.2.7");
    expect(clientAddress("::ffff:127.0.0.1", "192.0.2.7", proxies)).toBe("192.0.2.7");
    expect(clientAddress("::1", "2001:db8::5", proxies)).toBe("2001:db8::5");
    // What the client wrote itself comes first; the proxy appends the address it saw.
    expect(clientAddress("127.0.0.1", "198.51.100.1, 192.0.2.7", proxies)).toBe("192.0.2.7");
    // A chain of trusted proxies is walked past.
    expect(clientAddress("127.0.0.1", "192.0.2.7, 10.1.2.3", proxies)).toBe("192.0.2.7");
    expect(clientAddress("127.0.0.1", ["192.0.2.7", "10.1.2.3"], proxies)).toBe("192.0.2.7");
    // No header, or nothing usable at its end: the proxy itself.
    expect(clientAddress("127.0.0.1", undefined, proxies)).toBe("127.0.0.1");
    expect(clientAddress("127.0.0.1", "not-an-address", proxies)).toBe("127.0.0.1");
  });

  it("ignores X-Forwarded-For from anyone else, and without --trusted-proxy", () => {
    expect(clientAddress("192.0.2.9", "192.0.2.7", proxies)).toBe("192.0.2.9");
    expect(clientAddress("127.0.0.1", "192.0.2.7", undefined)).toBe("127.0.0.1");
  });

  it("takes addresses and networks, and refuses anything else", () => {
    expect(() => trustedProxyList(["proxy.example.com"])).toThrow(/not an IP address/);
    expect(() => trustedProxyList(["10.0.0.0/33"])).toThrow(/prefix length/);
    expect(() => trustedProxyList(["fd00::/129"])).toThrow(/prefix length/);
    expect(() => trustedProxyList(["10.0.0.0/8", "fd00::/8", "127.0.0.1"])).not.toThrow();
  });
});
