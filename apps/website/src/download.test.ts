// The Download page: its version comes from the desktop app's own configuration, every link is a direct file
// of that release, the visitor's system is told apart from the browser's words (a phone included), and the
// words are plain: no hash printed, no hedge, no roadmap.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { TESTNET } from "./facts";
import { en } from "./i18n/en";
import { detectOs } from "./os";
import { siteHtml, pageText } from "./render.test-helpers";
import {
  DOWNLOAD_BASE,
  downloadUrl,
  FILES,
  MACOS_MINIMUM,
  RELEASE_PAGE_URL,
  SHA256SUMS_URL,
  TAG,
  VERSION,
} from "./release";
import { REPO, repoText } from "./repo.test-helpers";
import { WEB_WALLET_URL } from "./links";

const RELEASE = "https://github.com/lataris-network/lataris/releases/download";

describe("the release", () => {
  it("takes its version from the desktop app's configuration, and from nowhere else in the site", () => {
    const conf = JSON.parse(readFileSync(new URL("apps/desktop/src-tauri/tauri.conf.json", REPO), "utf8")) as { version: string };
    expect(VERSION).toBe(conf.version);
    expect(TAG).toBe(`v${conf.version}`);
    // No page or helper writes the version out: only release.ts reads it.
    for (const f of ["pages/Download.tsx", "components.tsx"]) {
      expect(readFileSync(new URL(f, import.meta.url), "utf8"), f).not.toContain(conf.version);
    }
  });

  it("names the seven files the release holds, as direct links under the tag's folder", () => {
    const v = VERSION;
    expect(FILES.map((f) => f.name)).toEqual([
      `Lataris_${v}_x64-setup.exe`,
      `lataris-${v}-x86_64-pc-windows-gnu.zip`,
      `Lataris_${v}_aarch64.dmg`,
      `Lataris_${v}_x64.dmg`,
      `Lataris_${v}_amd64.deb`,
      `Lataris_${v}_amd64.AppImage`,
      `lataris-${v}-x86_64-unknown-linux-gnu.tar.gz`,
    ]);
    expect(DOWNLOAD_BASE).toBe(`${RELEASE}/v${v}/`);
    for (const f of FILES) expect(downloadUrl(f.id)).toBe(`${RELEASE}/v${v}/${f.name}`);
    expect(SHA256SUMS_URL).toBe(`${RELEASE}/v${v}/SHA256SUMS`);
    expect(RELEASE_PAGE_URL).toBe(`https://github.com/lataris-network/lataris/releases/tag/v${v}`);
  });

  it("states the macOS minimum the app's bundle sets", () => {
    const conf = JSON.parse(readFileSync(new URL("apps/desktop/src-tauri/tauri.macos.conf.json", REPO), "utf8")) as {
      bundle: { macOS: { minimumSystemVersion: string } };
    };
    expect(conf.bundle.macOS.minimumSystemVersion).toBe("11.0");
    expect(MACOS_MINIMUM).toBe("11");
    expect(pageText("/download")).toContain("macOS 11 or newer");
  });
});

describe("the visitor's system", () => {
  const agent = (userAgent: string, platform: string, extra: { mobile?: boolean; maxTouchPoints?: number } = {}) =>
    detectOs({ userAgent, platform, ...extra });
  const chrome = "AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

  it("finds Windows, macOS and Linux computers", () => {
    expect(agent(`Mozilla/5.0 (Windows NT 10.0; Win64; x64) ${chrome}`, "Win32")).toBe("windows");
    expect(agent(`Mozilla/5.0 (Windows NT 10.0; Win64; x64) ${chrome}`, "Windows")).toBe("windows");
    expect(agent(`Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) ${chrome}`, "MacIntel", { maxTouchPoints: 0 })).toBe("mac");
    expect(agent(`Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) ${chrome}`, "macOS", { mobile: false })).toBe("mac");
    expect(agent(`Mozilla/5.0 (X11; Linux x86_64) ${chrome}`, "Linux x86_64")).toBe("linux");
    expect(agent(`Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0`, "Linux x86_64")).toBe("linux");
  });

  it("points a phone or a tablet to the wallet in the browser, though Android calls itself Linux", () => {
    expect(agent(`Mozilla/5.0 (Linux; Android 14; Pixel 7) ${chrome} Mobile`, "Linux armv8l")).toBe("phone");
    expect(agent(`Mozilla/5.0 (Linux; Android 14; Pixel 7) ${chrome}`, "Android", { mobile: true })).toBe("phone");
    expect(agent("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148 Safari/604.1", "iPhone")).toBe("phone");
    expect(agent("Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148", "iPad")).toBe("phone");
    // An iPad asking for the desktop site says it is a Mac, with a touch screen.
    expect(agent(`Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) ${chrome}`, "MacIntel", { maxTouchPoints: 5 })).toBe("phone");
  });

  it("marks no system it has no app for", () => {
    expect(agent(`Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) ${chrome}`, "Linux x86_64")).toBeNull();
    expect(agent("", "")).toBeNull();
  });
});

describe("the page", () => {
  const text = pageText("/download");
  const html = siteHtml("/download");
  const hrefs = [...html.matchAll(/<a\b[^>]*\bhref="([^"]+)"/g)].map((m) => (m[1] ?? "").replace(/&amp;/g, "&"));

  it("links every file of the release directly, and the installers are the doors' buttons", () => {
    for (const f of FILES) expect(hrefs, f.name).toContain(downloadUrl(f.id));
    expect(hrefs).toContain(SHA256SUMS_URL);
    expect(hrefs).toContain(RELEASE_PAGE_URL);
    for (const f of FILES) expect(text, f.name).toContain(f.name);
  });

  it("every release link has the pattern of a file under the tag's folder", () => {
    const release = hrefs.filter((h) => h.includes("/releases/download/"));
    expect(release.length).toBeGreaterThanOrEqual(FILES.length + 1);
    for (const h of release) {
      expect(h, h).toMatch(new RegExp(`^${RELEASE}/v\\d+\\.\\d+\\.\\d+/(Lataris_[\\w.-]+|lataris-[\\w.-]+|SHA256SUMS)$`));
    }
  });

  it("states the requirements of each system", () => {
    expect(text).toContain("Windows 10 or 11, 64-bit. Installs for your user account, with no administrator rights.");
    expect(text).toContain("macOS 11 or newer");
    expect(text).toContain("Apple silicon");
    expect(text).toContain("Intel");
    expect(text).toContain("glibc 2.35 or newer (Ubuntu 22.04 or newer, Debian 12 or newer)");
  });

  it("checks a download against SHA256SUMS with each system's command, and prints no hash", () => {
    expect(text).toContain("Check your download");
    expect(text).toContain("Get-FileHash");
    expect(text).toContain("shasum -a 256");
    expect(text).toContain("sha256sum -c --ignore-missing SHA256SUMS");
    expect(html).not.toMatch(/\b[0-9a-f]{64}\b/i);
    expect(html).not.toMatch(/\b[0-9a-f]{40,}\b/i);
    expect(hrefs.some((h) => /\/docs\/RELEASE\.md$/.test(h))).toBe(true);
  });

  it("guides the first run past SmartScreen and Gatekeeper with the exact buttons", () => {
    expect(text).toContain("Windows protected your PC");
    expect(text).toContain("More info");
    expect(text).toContain("Run anyway");
    expect(text).toContain("System Settings");
    expect(text).toContain("Privacy & Security");
    expect(text).toContain("Open Anyway");
    expect(text).toContain(`sudo apt install ./Lataris_${VERSION}_amd64.deb`);
  });

  it("says the faucet's amount, from the faucet's own parameters", () => {
    expect(TESTNET.faucet.amountLtr).toBe("1");
    expect(text).toContain("Get test coins sends you 1 LTR");
    expect(text).not.toMatch(/\b10 LTR\b/);
  });

  it("has one h1, no hedge or roadmap wording, no Android, no other coin", () => {
    expect(html.match(/<h1\b/g)).toHaveLength(1);
    expect(text).not.toMatch(
      /coming soon|planned|will be (added|available)|not yet|later|roadmap|beta|experimental|unsigned|at your own risk|no warranty|we cannot|may not work|disclaimer|financial advice/i,
    );
    expect(text).not.toMatch(/android|ios\b|iphone/i);
  });

  it("sends a phone to the wallet in the browser, which is the page's only link to it until then", () => {
    expect(WEB_WALLET_URL).toBe("https://wallet.lataris.com");
    // The static rendering knows no visitor: the phone's plate appears once the browser says it is a phone.
    expect(hrefs).not.toContain(WEB_WALLET_URL);
    expect(en["download.phone.text"]).toContain("On a phone, use the wallet in your browser.");
    expect(readFileSync(new URL("pages/Download.tsx", import.meta.url), "utf8")).toContain("download.phone.text");
  });

  it("is a page of the Use group, first in it, and in the footer's Use column", () => {
    const routes = repoText("apps/website/src/routes.ts");
    expect(routes).toContain('path: "/download"');
    expect(html).toMatch(/<h2>Use<\/h2><ul><li><a\b[^>]*\bhref="\/download"[^>]*>Download<\/a><\/li>/);
  });
});

describe("no page confines the app to Linux", () => {
  it("says neither 'Linux only' nor 'runs … on Linux' anywhere, the footer and the route table included", () => {
    const sources = ["routes.ts", "facts.ts", "components.tsx", "pages/Home.tsx", "pages/RunANode.tsx", "pages/Wallets.tsx"];
    const words = [
      ...sources.map((f) => ({ file: f, text: readFileSync(new URL(f, import.meta.url), "utf8") })),
      ...["/", "/download", "/wallets", "/run-a-node", "/faq", "/testnet", "/developers"].map((p) => ({ file: p, text: pageText(p) })),
    ];
    const bad = words.filter((w) => /Linux only|only (on|for) Linux|\bruns?\b[^.]{0,80}\bon Linux\b|for Linux, or/i.test(w.text)).map((w) => w.file);
    expect(bad).toEqual([]);
  });
});
