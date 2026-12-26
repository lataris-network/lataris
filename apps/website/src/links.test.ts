// No link the site renders can lead to a missing page on GitHub: every repository path it names exists in
// this repository, a file under /blob/ and a directory under /tree/, and every other GitHub address is one of
// the repository's own (releases, the newest release, private vulnerability reporting). Read from the pages
// as rendered inside the site's frame, so the footer's links are checked on every page.
import { existsSync, statSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { PAGES } from "./App";
import { CHANNELS, COMMUNITY_URL, ISSUES_URL, MAIN_EXPLORER_URL, RELEASES_URL, REPO_URL, REPORT_VULNERABILITY_URL, TESTNET_SERVICES, WEB_WALLET_URL } from "./links";
import { ANDROID_RELEASED, ANDROID_SUMS_URL, DOWNLOAD_BASE, MACOS_SUMS_URL, downloadUrl, FILES, RELEASE_PAGE_URL, SHA256SUMS_URL } from "./release";
import { siteHtml } from "./render.test-helpers";
import { REPO, siteSources } from "./repo.test-helpers";
import { DOCS, type DocKey, docUrl } from "./sources";

/** Every href of every page (the not-found page included), with the page it is on. */
function renderedLinks(): { page: string; href: string }[] {
  const out: { page: string; href: string }[] = [];
  for (const path of [...Object.keys(PAGES), null]) {
    for (const m of siteHtml(path).matchAll(/<a\b[^>]*\bhref="([^"]+)"/g)) {
      out.push({ page: path ?? "404", href: (m[1] ?? "").replace(/&amp;/g, "&") });
    }
  }
  return out;
}

/** A repository path, decoded from its URL form. */
function repoPath(encoded: string): string {
  return encoded.split("/").map(decodeURIComponent).join("/");
}

/** Whether `path` exists in the repository as a file (`dir` false) or a directory (`dir` true). */
function existsAs(path: string, dir: boolean): boolean {
  const u = new URL(path, REPO);
  return existsSync(u) && statSync(u).isDirectory() === dir;
}

const links = renderedLinks();
const github = links.filter((l) => l.href.startsWith("https://github.com/"));

describe("every documentation path exists in the repository", () => {
  it.each(Object.entries(DOCS))("%s", (_key, d) => {
    expect(existsAs(d.path, "dir" in d && d.dir === true), `${d.path} (${"dir" in d ? "a directory" : "a file"})`).toBe(true);
  });

  it("every document listed is linked from some page, so the list cannot rot", () => {
    const used = new Set(links.map((l) => l.href));
    expect((Object.keys(DOCS) as DocKey[]).filter((k) => !used.has(docUrl(k)))).toEqual([]);
  });
});

describe("every GitHub link the site renders resolves", () => {
  it("finds the links, the footer's on every page", () => {
    expect(github.length).toBeGreaterThan(30);
    for (const path of [...Object.keys(PAGES), "404"]) {
      const on = github.filter((l) => l.page === path).map((l) => l.href);
      for (const href of [REPO_URL, RELEASES_URL, REPORT_VULNERABILITY_URL, docUrl("docs")]) {
        expect(on, `${path}: the footer's ${href}`).toContain(href);
      }
    }
  });

  it.each(github.map((l) => [l.href, l.page] as const).filter(([h], i, all) => all.findIndex(([x]) => x === h) === i))(
    "%s (on %s)",
    (href) => {
      const fixed = [REPO_URL, RELEASES_URL, COMMUNITY_URL, ISSUES_URL, REPORT_VULNERABILITY_URL, RELEASE_PAGE_URL];
      if (fixed.includes(href)) return;
      // A file of the release the desktop app's version names, or its SHA256SUMS (the files are attached by
      // the release, so no path in this repository stands for them).
      if (href.startsWith(DOWNLOAD_BASE)) {
        expect([...FILES.map((f) => downloadUrl(f.id)), SHA256SUMS_URL, MACOS_SUMS_URL, ...(ANDROID_RELEASED ? [ANDROID_SUMS_URL] : [])], href).toContain(href);
        return;
      }
      const m = /^https:\/\/github\.com\/lataris-network\/lataris\/(blob|tree)\/main\/([^?#]+)$/.exec(href);
      expect(m, `${href} is neither a repository file or directory nor one of ${fixed.join(", ")}`).not.toBeNull();
      const [, kind, path] = m ?? [];
      expect(existsAs(repoPath(path ?? ""), kind === "tree"), `${href}: no ${kind === "tree" ? "directory" : "file"} ${path}`).toBe(
        true,
      );
    },
  );

  it("the downloads go straight to the files of the release the desktop app's version names", () => {
    const of = (path: string) => links.filter((l) => l.page === path && l.href.startsWith(DOWNLOAD_BASE)).map((l) => l.href);
    // The shared block offers every system's installers; the Download page links every file and SHA256SUMS.
    for (const path of ["/run-a-node", "/wallets"]) {
      expect(of(path), path).toEqual(
        (["windowsInstaller", "macArm", "macIntel", "linuxDeb", "linuxAppImage"] as const).map((id) => downloadUrl(id)),
      );
    }
    expect(new Set(of("/download"))).toEqual(
      new Set([...FILES.map((f) => downloadUrl(f.id)), SHA256SUMS_URL, MACOS_SUMS_URL, ...(ANDROID_RELEASED ? [ANDROID_SUMS_URL] : [])]),
    );
  });
});

describe("no link leads anywhere unintended", () => {
  it("every absolute address is the repository's, the main network's wallet and explorer, the testnet's services', a public status page, or one of the project's channels on the Community page", () => {
    const allowed = [
      "https://github.com/lataris-network/lataris",
      MAIN_EXPLORER_URL,
      TESTNET_SERVICES.explorer,
      TESTNET_SERVICES.wallet,
      TESTNET_SERVICES.faucet,
      WEB_WALLET_URL,
      "https://db-ip.com",
    ];
    const channels: readonly string[] = Object.values(CHANNELS);
    const other = links.filter(
      (l) => /^[a-z]+:/i.test(l.href) && !allowed.some((a) => l.href.startsWith(a)) && !(l.page === "/community" && channels.includes(l.href)),
    );
    expect(other).toEqual([]);
  });

  it("no source names an address that cannot resolve or a site that does not exist", () => {
    for (const s of siteSources()) {
      expect(s.text, s.file).not.toMatch(/source\.lataris\.invalid|docs\.lataris\.com|\.invalid\//);
    }
  });
});
