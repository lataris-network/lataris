// vite/manifest.ts: the browser wallet's web app manifest. A small real build (the manifest, sri() and the
// pinned service worker over the wallet's own public/ folder) shows the page links it, it has what an
// install needs, and the pinned worker holds it and its icons.
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "vite";
import { describe, expect, it } from "vitest";
import { MANIFEST_FILE, browserManifest, walletManifestJson } from "../vite/manifest";
import { pinnedServiceWorker } from "../vite/pinned-sw";
import { sri } from "../vite/sri";

const publicDir = fileURLToPath(new URL("../public", import.meta.url));
const signers = fileURLToPath(new URL("./sw/fixtures/release-signers", import.meta.url));
const caddy = readFileSync(new URL("../../../contrib/deploy/templates/caddy/sites/wallet.caddy", import.meta.url), "utf8");

interface Manifest {
  id: string;
  name: string;
  short_name: string;
  start_url: string;
  scope: string;
  display: string;
  theme_color: string;
  background_color: string;
  icons: { src: string; sizes: string; type: string; purpose: string }[];
  screenshots: { src: string }[];
}

describe("the browser wallet's manifest", () => {
  it("has what an install needs, and the kit's wallet name, colours and icons", () => {
    const m = JSON.parse(walletManifestJson()) as Manifest;
    expect(m).toMatchObject({ id: "/", name: "Lataris Wallet", short_name: "Wallet", start_url: "/", scope: "/", display: "standalone" });
    expect(m.theme_color).toBe("#e3e5e7");
    expect(m.background_color).toBe("#d3d6d9");
    expect(m.icons.some((i) => i.sizes === "192x192" && i.purpose === "any")).toBe(true);
    expect(m.icons.some((i) => i.sizes === "512x512" && i.purpose === "any")).toBe(true);
    expect(m.icons.some((i) => i.purpose === "maskable")).toBe(true);
    // Every file it names is in public/, and nothing it names is another origin's.
    for (const f of [...m.icons.map((i) => i.src), ...m.screenshots.map((s) => s.src)]) {
      expect(f, f).not.toMatch(/^([a-z]+:|\/\/)/i);
      expect(existsSync(join(publicDir, f)), f).toBe(true);
    }
    expect(walletManifestJson().endsWith("}\n")).toBe(true);
  });

  it("is allowed by the wallet site's policy, which is the page's only one", () => {
    expect(caddy).toMatch(/Content-Security-Policy "[^"]*; manifest-src 'self';/);
    expect(readFileSync(new URL("../index.html", import.meta.url), "utf8")).not.toMatch(/Content-Security-Policy|rel="manifest"/i);
  });

  it("is linked from the browser build's index.html, written, hashed by sri() untouched and pinned with its icons", async () => {
    const root = mkdtempSync(join(tmpdir(), "ltr-manifest-"));
    try {
      writeFileSync(join(root, "index.html"), '<!doctype html><html><head><title>t</title></head><body><script type="module" src="/main.js"></script></body></html>');
      writeFileSync(join(root, "main.js"), "console.log(1);\n");
      await build({
        root,
        configFile: false,
        logLevel: "silent",
        publicDir,
        plugins: [browserManifest(), sri(), pinnedServiceWorker({ signersFile: signers })],
        build: { outDir: "dist-browser", emptyOutDir: true, target: "es2022" },
      });
      const dist = join(root, "dist-browser");
      const html = readFileSync(join(dist, "index.html"), "utf8");
      const link = /<link\b[^>]*\brel="manifest"[^>]*>/.exec(html)?.[0] ?? "";
      expect(link).toContain('href="/manifest.webmanifest"');
      expect(link).not.toMatch(/integrity/);
      expect(html).toMatch(/<script\b[^>]*integrity="sha384-/);
      expect(readFileSync(join(dist, MANIFEST_FILE), "utf8")).toBe(walletManifestJson());

      const pinned = JSON.parse(readFileSync(join(dist, "build.json"), "utf8")) as { files: Record<string, string> };
      const sha384 = (p: string) => createHash("sha384").update(readFileSync(join(dist, p))).digest("base64");
      const m = JSON.parse(walletManifestJson()) as Manifest;
      for (const f of [MANIFEST_FILE, ...m.icons.map((i) => i.src)]) expect(pinned.files[`/${f}`], f).toBe(sha384(f));
      // The worker serves a file only when the pin names it, and an unpinned one is left to the network.
      expect(Object.keys(pinned.files)).not.toContain("/manifest.json");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
