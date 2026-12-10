import { randomBytes } from "node:crypto";
import path from "node:path";
import { describe, expect, it } from "vitest";
import {
  ConfigError,
  defaultPort,
  isLoopback,
  isWildcard,
  networkName,
  parseConfig,
  publicHost,
  serverLinks,
  startWarnings,
  USAGE,
  weakTokenReason,
} from "./config.js";

/** A token as `openssl rand -hex 16` makes one: the shortest the server takes. */
const TOKEN = "6651a21794171d0ef8cd659c4e1b4d80";

describe("POS server settings", () => {
  it("defaults to loopback, the wallet's default port and its cookie", () => {
    const c = parseConfig(["--network", "regtest"], {});
    expect([c.host, c.port, c.walletUrl, c.invoiceExpiry, c.invoicesPerMinute]).toEqual([
      "127.0.0.1",
      47_538,
      "http://127.0.0.1:47534/",
      900,
      30,
    ]);
    expect(c.walletCookie?.endsWith(path.join("regtest", "wallet", ".cookie"))).toBe(true);
    expect(c.accessToken).toBeUndefined();
    expect(defaultPort("main")).toBe(47_338);
  });

  it("needs a network", () => {
    expect(() => parseConfig([], {})).toThrow(ConfigError);
    expect(() => parseConfig(["--network", "signet"], {})).toThrow(/main, testnet or regtest/);
    expect(() => parseConfig(["--network", "Testnet"], {})).toThrow(ConfigError);
  });

  it("takes testnet, the public test network's name, as its identifier devnet", () => {
    for (const name of ["testnet", "devnet"]) {
      const c = parseConfig(["--network", name], {});
      expect(c.network, name).toBe("devnet");
      expect(c.port, name).toBe(47_438);
      expect(c.walletUrl, name).toBe("http://127.0.0.1:47434/");
      // The wallet's folder keeps the identifier.
      expect(c.walletCookie?.endsWith(path.join("devnet", "wallet", ".cookie")), name).toBe(true);
    }
    expect(parseConfig(["--network=testnet"], {}).network).toBe("devnet");
    expect(networkName("devnet")).toBe("testnet");
    expect(networkName("regtest")).toBe("regtest");
    expect(USAGE).toMatch(/--network <main\|testnet\|regtest>/);
    expect(USAGE).toMatch(/also accepted as devnet/);
  });

  it("refuses another address unless asked, and then needs an access token", () => {
    expect(() => parseConfig(["--network", "main", "--host", "0.0.0.0"], {})).toThrow(/not loopback/);
    expect(() => parseConfig(["--network", "main", "--host", "0.0.0.0", "--allow-nonloopback"], {})).toThrow(
      /LTR_POS_ACCESS_TOKEN/,
    );
    expect(() =>
      parseConfig(["--network", "main", "--host", "0.0.0.0", "--allow-nonloopback"], { LTR_POS_ACCESS_TOKEN: "short" }),
    ).toThrow(/at least 32/);
    const c = parseConfig(
      ["--network", "main", "--host", "0.0.0.0", "--allow-nonloopback", "--allow-host", "Till.local", "--insecure-lan"],
      { LTR_POS_ACCESS_TOKEN: TOKEN },
    );
    expect([c.accessToken, c.allowHosts]).toEqual([TOKEN, ["till.local"]]);
  });

  it("needs the access token for any --allow-host, even on loopback (a reverse proxy connects over loopback)", () => {
    // The proxy reaches the server on 127.0.0.1, yet whoever reaches the proxy reaches the server.
    expect(() => parseConfig(["--network", "regtest", "--allow-host", "till.example.com"], {})).toThrow(
      /--allow-host .*LTR_POS_ACCESS_TOKEN/,
    );
    expect(() => parseConfig(["--network", "main", "--allow-host", "till.example.com"], { LTR_POS_ACCESS_TOKEN: "short" })).toThrow(
      /at least 32/,
    );
    const c = parseConfig(["--network", "main", "--allow-host", "till.example.com", "--insecure-lan"], { LTR_POS_ACCESS_TOKEN: TOKEN });
    expect([c.host, c.accessToken, c.allowHosts]).toEqual(["127.0.0.1", TOKEN, ["till.example.com"]]);
    // Plain loopback with no other name still needs no token.
    expect(parseConfig(["--network", "main"], {}).accessToken).toBeUndefined();
  });

  it("refuses a wildcard address with no --allow-host, since it would answer no till on the network", () => {
    const tls = ["--tls-cert", "/etc/pos/cert.pem", "--tls-key", "/etc/pos/key.pem"];
    for (const host of ["0.0.0.0", "::", "[::]"]) {
      expect(
        () => parseConfig(["--network", "devnet", "--host", host, "--allow-nonloopback", ...tls], { LTR_POS_ACCESS_TOKEN: TOKEN }),
        host,
      ).toThrow(/every address.*--allow-host/);
    }
    const c = parseConfig(["--network", "devnet", "--host", "0.0.0.0", "--allow-nonloopback", "--allow-host", "192.168.1.20", ...tls], {
      LTR_POS_ACCESS_TOKEN: TOKEN,
    });
    expect(c.allowHosts).toEqual(["192.168.1.20"]);
    // A specific address is a name the tills open, so it needs no --allow-host.
    expect(
      parseConfig(["--network", "devnet", "--host", "192.168.1.20", "--allow-nonloopback", ...tls], { LTR_POS_ACCESS_TOKEN: TOKEN }).host,
    ).toBe("192.168.1.20");
  });

  it("serves the network only over TLS, its own or a reverse proxy's, unless --insecure-lan says otherwise", () => {
    const env = { LTR_POS_ACCESS_TOKEN: TOKEN };
    const lan = ["--network", "devnet", "--host", "0.0.0.0", "--allow-nonloopback", "--allow-host", "192.168.1.20"];
    // Plain HTTP to the shop's network, where anyone could change the payment address on the way: refused.
    expect(() => parseConfig(lan, env)).toThrow(/plain HTTP.*--tls-cert and --tls-key.*--public-url.*--insecure-lan/s);
    expect(() => parseConfig(["--network", "devnet", "--host", "192.168.1.20", "--allow-nonloopback"], env)).toThrow(/plain HTTP/);
    // Loopback, but another name in Host (a reverse proxy, of unknown scheme): the same.
    expect(() => parseConfig(["--network", "devnet", "--allow-host", "till.example.com"], env)).toThrow(/plain HTTP/);
    // Its own certificate.
    const own = parseConfig([...lan, "--tls-cert", "/etc/pos/cert.pem", "--tls-key=/etc/pos/key.pem"], env);
    expect([own.tls, own.insecureLan]).toEqual([{ certFile: "/etc/pos/cert.pem", keyFile: "/etc/pos/key.pem" }, false]);
    expect(startWarnings(own)).toEqual([]);
    // An HTTPS reverse proxy, named by its address: on loopback, or on a container network.
    expect(parseConfig(["--network", "devnet", "--allow-host", "till.example.com", "--public-url", "https://till.example.com/"], env).tls).toBe(
      undefined,
    );
    expect(parseConfig([...lan, "--public-url", "https://pos.lataris.test/"], env).publicUrl).toBe("https://pos.lataris.test/");
    // Plain HTTP anyway, only when asked, and announced loudly at start.
    const plain = parseConfig([...lan, "--insecure-lan"], env);
    expect(plain.insecureLan).toBe(true);
    const warning = startWarnings(plain).join("\n");
    expect(warning).toMatch(/^!{78}\nWARNING: --insecure-lan: .*plain HTTP/);
    expect(warning).toMatch(/change\nthe payment address/);
    // Loopback alone needs none of it.
    const local = parseConfig(["--network", "devnet"], {});
    expect([local.tls, local.insecureLan, startWarnings(local)]).toEqual([undefined, false, []]);
  });

  it("takes the certificate and its key together, never with --insecure-lan", () => {
    const env = { LTR_POS_ACCESS_TOKEN: TOKEN };
    expect(() => parseConfig(["--network", "devnet", "--tls-cert", "/c.pem"], env)).toThrow(/--tls-cert and --tls-key together/);
    expect(() => parseConfig(["--network", "devnet", "--tls-key", "/k.pem"], env)).toThrow(/--tls-cert and --tls-key together/);
    expect(() => parseConfig(["--network", "devnet", "--tls-cert=", "--tls-key="], env)).toThrow(/need a file/);
    expect(() => parseConfig(["--network", "devnet", "--tls-cert", "/c.pem", "--tls-key", "/k.pem", "--insecure-lan"], env)).toThrow(
      /one or the other/,
    );
    expect(() => parseConfig(["--network", "devnet", "--insecure-lan=yes"], env)).toThrow(/--insecure-lan takes no value/);
    // With its own certificate the links a till opens are https://.
    const c = parseConfig(
      ["--network", "devnet", "--host", "192.168.1.20", "--allow-nonloopback", "--allow-host", "till.lan", "--tls-cert", "/c", "--tls-key", "/k"],
      env,
    );
    expect(serverLinks(c, 47_438)).toEqual(["https://192.168.1.20:47438/", "https://till.lan:47438/"]);
  });

  it("refuses an access token made by hand: too short, a repeated run, too few bits, or uneven", () => {
    const weak = (t: string) => () => parseConfig(["--network", "main"], { LTR_POS_ACCESS_TOKEN: t });
    expect(weak("t".repeat(32))).toThrow(/too weak: it repeats a shorter run/);
    expect(weak("passwordpasswordpasswordpassword")).toThrow(/too weak: it repeats/);
    expect(weak("0123456789".repeat(4))).toThrow(/too weak: it repeats/);
    // 32 digits: about 106 bits at most.
    expect(weak("31415926535897932384626433832795")).toThrow(/too weak: its 32 characters from a set of 10/);
    // Long enough, from a large set, yet nearly one character.
    expect(weak(`${"a".repeat(39)}B`)).toThrow(/too weak: its characters repeat too often/);
    expect(weak(`${"a".repeat(39)}B`)).toThrow(/openssl rand -hex 32/);
    expect(weakTokenReason("short")).toMatch(/at least 32/);
    // What the documentation and the tests make: hex of 16 and 32 bytes, base64 of 32 bytes.
    for (const t of [
      TOKEN,
      "523eda73e86379d54f9d80fc277d38be7a65ea6ccf133ecb9003f045ee4fb862",
      "Q2hh+cmdl/QWNjZXNzVG9rZW4xMjM0NTY3ODkwYWI=",
      "6651A21794171D0EF8CD659C4E1B4D80",
    ]) {
      expect(weakTokenReason(t), t).toBeUndefined();
    }
    // Random tokens of the shortest length are never taken for weak ones.
    for (let i = 0; i < 2_000; i += 1) {
      const t = randomBytes(16).toString("hex");
      expect(weakTokenReason(t), t).toBeUndefined();
      const b = randomBytes(24).toString("base64");
      expect(weakTokenReason(b), b).toBeUndefined();
    }
  });

  it("prints links a browser can open: never the wildcard address", () => {
    expect(serverLinks({ host: "0.0.0.0", allowHosts: ["192.168.1.20", "till.example.com:443"] }, 47_438)).toEqual([
      "http://192.168.1.20:47438/",
      "http://till.example.com:443/",
    ]);
    expect(serverLinks({ host: "::1", allowHosts: [] }, 47_538)).toEqual(["http://[::1]:47538/"]);
    expect(serverLinks({ host: "127.0.0.1", allowHosts: ["[fe80::1]"] }, 47_538)).toEqual([
      "http://127.0.0.1:47538/",
      "http://[fe80::1]:47538/",
    ]);
  });

  it("prints the public https:// address first when there is one, and keeps the other links as they were", () => {
    const c = parseConfig(["--network", "devnet", "--public-url", "https://Till.Example.com"], { LTR_POS_ACCESS_TOKEN: TOKEN });
    expect(c.publicUrl).toBe("https://till.example.com/");
    expect(serverLinks(c, 47_438)).toEqual(["https://till.example.com/", "http://127.0.0.1:47438/"]);
    expect(publicHost("https://till.example.com/")).toBe("till.example.com");
    expect(publicHost("https://till.example.com:8443/")).toBe("till.example.com:8443");
    // Without it, the links are the listen address and the --allow-host names, as before.
    expect(parseConfig(["--network", "devnet"], {}).publicUrl).toBeUndefined();
    expect(serverLinks({ host: "127.0.0.1", allowHosts: [], publicUrl: undefined }, 47_538)).toEqual(["http://127.0.0.1:47538/"]);
  });

  it("takes only an https:// address alone as the public URL, and then needs the access token", () => {
    const env = { LTR_POS_ACCESS_TOKEN: TOKEN };
    expect(() => parseConfig(["--network", "devnet", "--public-url", "https://till.example.com/"], {})).toThrow(/LTR_POS_ACCESS_TOKEN/);
    for (const bad of [
      "http://till.example.com/",
      "till.example.com",
      "https://till.example.com/pos",
      "https://till.example.com/?a=1",
      "https://till.example.com/#token=x",
      "https://user:pw@till.example.com/",
    ]) {
      expect(() => parseConfig(["--network", "devnet", "--public-url", bad], env), bad).toThrow(ConfigError);
    }
  });

  it("takes only access tokens that stand in the sign-in link unchanged", () => {
    const ok = (t: string) => parseConfig(["--network", "main"], { LTR_POS_ACCESS_TOKEN: t }).accessToken;
    // hex (openssl rand -hex 32), base64 (openssl rand -base64 32), base64url: kept exactly, case too.
    for (const t of [
      "523EDA73E86379D54F9D80FC277D38BE7A65EA6CCF133ECB9003F045EE4FB862",
      "q2Hh+cmdl/QWNjZXNzVG9rZW4xMjM0NTY3ODkwYWI=",
      "q2Hh-cmdl_QWNjZXNzVG9rZW4xMjM0NTY3ODkw~.x",
    ]) {
      expect(ok(t)).toBe(t);
    }
    for (const t of [`${TOKEN}&x`, `${TOKEN}#x`, `${TOKEN} x`, `${TOKEN}%41`, `${TOKEN}é`]) {
      expect(() => ok(t), t).toThrow(/may use only/);
    }
  });

  it("takes fixed wallet credentials only in pairs", () => {
    expect(() => parseConfig(["--network", "main"], { LTR_WALLET_RPCUSER: "u" })).toThrow(/both/);
    const c = parseConfig(["--network", "main"], { LTR_WALLET_RPCUSER: "u", LTR_WALLET_RPCPASSWORD: "p" });
    expect([c.walletUser, c.walletPassword, c.walletCookie]).toEqual(["u", "p", undefined]);
  });

  it("checks numbers and unknown options", () => {
    expect(() => parseConfig(["--network", "main", "--port", "70000"], {})).toThrow(ConfigError);
    expect(() => parseConfig(["--network", "main", "--invoice-expiry", "0"], {})).toThrow(ConfigError);
    expect(() => parseConfig(["--network", "main", "--invoice-expiry", "1e3"], {})).toThrow(ConfigError);
    expect(() => parseConfig(["--network", "main", "--wallet-url", "ftp://x"], {})).toThrow(ConfigError);
    expect(() => parseConfig(["--network", "main", "--bogus"], {})).toThrow(/unknown option/);
    expect(() => parseConfig(["--network"], {})).toThrow(/needs a value/);
    expect(parseConfig(["--network", "main", "--invoice-expiry", "60", "--port", "0"], {}).invoiceExpiry).toBe(60);
  });

  it("takes every option's value as --opt value and as --opt=value, alike", () => {
    const env = { LTR_POS_ACCESS_TOKEN: TOKEN };
    const values: [string, string][] = [
      ["--network", "regtest"],
      ["--wallet-url", "http://shop-walletd:47534/"],
      ["--wallet-cookie", "/shop/regtest/wallet/.cookie"],
      ["--host", "0.0.0.0"],
      ["--port", "47538"],
      ["--allow-host", "Pos.Lataris.Test"],
      ["--public-url", "https://pos.lataris.test/"],
      ["--static-dir", "/srv/pos"],
      ["--invoice-expiry", "600"],
      ["--invoices-per-minute", "12"],
    ];
    const spaced = parseConfig([...values.flat(), "--allow-nonloopback", "--tls-cert", "/c.pem", "--tls-key", "/k.pem"], env);
    const joined = parseConfig([...values.map(([k, v]) => `${k}=${v}`), "--allow-nonloopback", "--tls-cert=/c.pem", "--tls-key=/k.pem"], env);
    expect(joined).toEqual(spaced);
    expect([joined.network, joined.host, joined.port, joined.walletUrl, joined.walletCookie]).toEqual([
      "regtest",
      "0.0.0.0",
      47_538,
      "http://shop-walletd:47534/",
      "/shop/regtest/wallet/.cookie",
    ]);
    expect([joined.allowHosts, joined.publicUrl, joined.staticDir, joined.invoiceExpiry, joined.invoicesPerMinute]).toEqual([
      ["pos.lataris.test"],
      "https://pos.lataris.test/",
      path.resolve("/srv/pos"),
      600,
      12,
    ]);
    // The two forms mix, and --allow-host repeats in either.
    const mixed = parseConfig(["--network=main", "--allow-host", "a.example", "--allow-host=b.example", "--insecure-lan"], env);
    expect([mixed.network, mixed.allowHosts]).toEqual(["main", ["a.example", "b.example"]]);
    // Split at the first "=": a value may hold one.
    expect(parseConfig(["--network=regtest", "--wallet-cookie=/a=b/.cookie"], {}).walletCookie).toBe("/a=b/.cookie");
  });

  it("checks --opt=value as it checks --opt value", () => {
    expect(() => parseConfig(["--network=signet"], {})).toThrow(/--network must be/);
    expect(() => parseConfig(["--network=main", "--port=70000"], {})).toThrow(/--port must be from/);
    expect(() => parseConfig(["--network=main", "--invoice-expiry="], {})).toThrow(/--invoice-expiry must be a whole number/);
    expect(() => parseConfig(["--network=main", "--bogus=1"], {})).toThrow(/unknown option --bogus\n/);
    expect(() => parseConfig(["--network=main", "--allow-nonloopback=yes"], {})).toThrow(/takes no value/);
    expect(() => parseConfig(["--network=main", "--host=0.0.0.0"], {})).toThrow(/not loopback/);
    expect(() => parseConfig(["--network=main", "--public-url=http://till.example.com/"], { LTR_POS_ACCESS_TOKEN: TOKEN })).toThrow(
      /must be an https/,
    );
  });

  it("takes reverse proxies to trust with --trusted-proxy, repeated or comma-separated, and checks them", () => {
    expect(parseConfig(["--network", "regtest"], {}).trustedProxies).toEqual([]);
    const c = parseConfig(["--network", "regtest", "--trusted-proxy", "127.0.0.1,::1", "--trusted-proxy=10.0.0.0/8"], {});
    expect(c.trustedProxies).toEqual(["127.0.0.1", "::1", "10.0.0.0/8"]);
    expect(() => parseConfig(["--network", "regtest", "--trusted-proxy", "caddy"], {})).toThrow(/--trusted-proxy caddy is not an IP/);
  });

  it("knows loopback addresses", () => {
    for (const h of ["127.0.0.1", "127.1.2.3", "localhost", "::1", "[::1]"]) expect(isLoopback(h), h).toBe(true);
    for (const h of ["0.0.0.0", "192.168.1.5", "::", "example.com"]) expect(isLoopback(h), h).toBe(false);
    for (const h of ["0.0.0.0", "::", "[::]", "::0"]) expect(isWildcard(h), h).toBe(true);
    for (const h of ["127.0.0.1", "192.168.1.5", "::1", "till.local"]) expect(isWildcard(h), h).toBe(false);
  });
});
