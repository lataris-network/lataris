// vite/pinned-sw.ts: the release keys read from contrib/release-signers, the build's file map and hash,
// and the /sw.js and /build.json it writes after a build.
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Script } from "node:vm";
import { describe, expect, it, vi } from "vitest";
import { buildNumber, pinFiles, pinnedServiceWorker, readSigners } from "../../vite/pinned-sw";
import { refuseTestCore } from "../../vite/vault-integrity";

const fixture = (name: string) => readFileSync(new URL(`./fixtures/${name}`, import.meta.url), "utf8");
const keyOf = (pub: string) => pub.trim().split(" ").slice(0, 2).join(" ");
const K1 = keyOf(fixture("k1.pub"));
const K2 = keyOf(fixture("k2.pub"));
const b64sha384 = (s: string | Uint8Array) => createHash("sha384").update(s).digest("base64");

describe("readSigners", () => {
  it("reads allowed-signers lines into names and key lines", () => {
    expect(readSigners(fixture("release-signers"))).toEqual([
      { name: "k1", key: `${K1} k1` },
      { name: "k2", key: `${K2} k2` },
    ]);
  });

  it("reads the repository's file (no key yet) as none", () => {
    const repo = readFileSync(new URL("../../../../contrib/release-signers", import.meta.url), "utf8");
    expect(Array.isArray(readSigners(repo))).toBe(true);
  });

  it("skips comments, blank lines and keys not allowed for lataris-release", () => {
    const text = [`# a comment`, ``, `k1 namespaces="lataris-update" ${K1}`, `k2 ${K2} comment`].join("\n");
    expect(readSigners(text)).toEqual([{ name: "k2", key: `${K2} k2` }]);
  });

  it("refuses a key that is not ssh-ed25519, a bad name or a broken key", () => {
    expect(() => readSigners("k1 ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQ")).toThrow(/line 1/);
    expect(() => readSigners(`../x ${K1}`)).toThrow(/line 1/);
    expect(() => readSigners(`macos ${K1}`)).toThrow(/line 1/);
    expect(() => readSigners(`wallet ${K1}`)).toThrow(/line 1/);
    expect(() => readSigners(`k1 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILAB`)).toThrow(/line 1/);
  });
});

describe("pinFiles", () => {
  it("maps each URL path to its SHA-384 and names the build by the sorted lines", () => {
    const pin = pinFiles([
      { path: "index.html", bytes: new TextEncoder().encode("<html>") },
      { path: "assets/a b.js", bytes: new TextEncoder().encode("js") },
    ]);
    expect(pin.files).toEqual({ "/assets/a%20b.js": b64sha384("js"), "/index.html": b64sha384("<html>") });
    expect(Object.keys(pin.files)).toEqual(["/assets/a%20b.js", "/index.html"]);
    const lines = `/assets/a%20b.js ${b64sha384("js")}\n/index.html ${b64sha384("<html>")}\n`;
    expect(pin.hash).toBe(createHash("sha384").update(lines).digest("hex"));
  });
});

describe("refuseTestCore", () => {
  const release = new TextEncoder().encode("\0asm ltr_wallet_new ltr_wallet_open");
  const regtest = new TextEncoder().encode("\0asm ltr_wallet_new ltr_test_net_build");
  it("lets the release core through and stops the regtest core", () => {
    expect(() => refuseTestCore(release, {})).not.toThrow();
    expect(() => refuseTestCore(regtest, {})).toThrow(/regtest core/);
    expect(() => refuseTestCore(regtest, { LTR_WALLET_TEST_CORE: "0" })).toThrow(/regtest core/);
  });
  it("lets the regtest core through only when the end-to-end build asks for it", () => {
    expect(() => refuseTestCore(regtest, { LTR_WALLET_TEST_CORE: "1" })).not.toThrow();
  });
});

describe("buildNumber", () => {
  it("is SOURCE_DATE_EPOCH, 0 without one, and refuses anything that is not seconds", () => {
    expect(buildNumber("1795392000")).toBe(1795392000);
    expect(buildNumber(undefined)).toBe(0);
    expect(buildNumber("")).toBe(0);
    for (const bad of ["0", "-1", "1.5", "abc", "1795392000 ", "0x10", "9".repeat(16)]) expect(() => buildNumber(bad)).toThrow(/SOURCE_DATE_EPOCH/);
  });
});

describe("pinnedServiceWorker()", () => {
  it("writes /sw.js, a classic script with the build's data, and /build.json after the build", async () => {
    const root = mkdtempSync(join(tmpdir(), "ltr-pin-"));
    try {
      const dist = join(root, "dist");
      mkdirSync(join(dist, "assets"), { recursive: true });
      mkdirSync(join(dist, ".vite"), { recursive: true });
      writeFileSync(join(dist, "index.html"), "<html>");
      writeFileSync(join(dist, "assets", "app.js"), "js");
      writeFileSync(join(dist, ".vite", "manifest.json"), "{}");
      writeFileSync(join(dist, "sw.js"), "stale");
      writeFileSync(join(dist, "build.json"), "stale");
      writeFileSync(join(root, "signers"), fixture("release-signers"));

      const plugin = pinnedServiceWorker({ signersFile: "signers", number: 1795392000 });
      const hook = <T>(h: unknown) => (typeof h === "function" ? h : (h as { handler: T }).handler) as T;
      hook<(c: unknown) => void>(plugin.configResolved)({ root, build: { outDir: "dist" } });
      await hook<(error?: Error) => Promise<void>>(plugin.closeBundle)();

      const build = JSON.parse(readFileSync(join(dist, "build.json"), "utf8")) as { hash: string; number: number; files: Record<string, string> };
      expect(build.number).toBe(1795392000);
      expect(build.files).toEqual({ "/assets/app.js": b64sha384("js"), "/index.html": b64sha384("<html>") });
      expect(build.hash).toBe(pinFiles([{ path: "index.html", bytes: new TextEncoder().encode("<html>") }, { path: "assets/app.js", bytes: new TextEncoder().encode("js") }]).hash);

      const sw = readFileSync(join(dist, "sw.js"), "utf8");
      expect(sw).not.toContain("__LTR_PIN__");
      expect(sw).toContain(build.hash);
      // The minifier may write the number as 1795392e3.
      expect(sw).toMatch(/number:(1795392000|1795392e3)[,}]/);
      expect(sw).toContain(K1.split(" ")[1]);
      // A classic script: it compiles as one (no import or export).
      expect(() => new Script(sw)).not.toThrow();

      // It runs, and answers the page with the build's hash.
      const listeners = new Map<string, (e: unknown) => void>();
      const scope = {
        location: { origin: "https://wallet.test" },
        registration: { update: async () => undefined },
        skipWaiting: async () => {},
        addEventListener: (type: string, l: (e: unknown) => void) => listeners.set(type, l),
      };
      new Function("self", sw)(scope);
      expect([...listeners.keys()].sort()).toEqual(["activate", "fetch", "install", "message"]);
      const port = { postMessage: vi.fn() };
      listeners.get("message")?.({ data: { type: "build" }, ports: [port], source: null, waitUntil: () => {} });
      expect(port.postMessage).toHaveBeenCalledWith({ type: "build", hash: build.hash });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("does nothing after a failed build", async () => {
    const root = mkdtempSync(join(tmpdir(), "ltr-pin-"));
    try {
      const plugin = pinnedServiceWorker({ signersFile: "signers" });
      const hook = <T>(h: unknown) => (typeof h === "function" ? h : (h as { handler: T }).handler) as T;
      hook<(c: unknown) => void>(plugin.configResolved)({ root, build: { outDir: "dist" } });
      await expect(hook<(error?: Error) => Promise<void>>(plugin.closeBundle)(new Error("x"))).resolves.toBeUndefined();
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
