// No link the site renders can lead to a missing page on GitHub: every repository path it names exists in
// this repository, a file under /blob/ and a directory under /tree/, and every other GitHub address is one of
// the repository's own (releases, the newest release, private vulnerability reporting). Read from the pages
// as rendered inside the site's frame, so the footer's links are checked on every page.
import { existsSync, statSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { PAGES } from "./App";
import { LATEST_RELEASE_URL, RELEASES_URL, REPO_URL, REPORT_VULNERABILITY_URL, TESTNET_SERVICES } from "./links";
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
      const fixed = [REPO_URL, RELEASES_URL, LATEST_RELEASE_URL, REPORT_VULNERABILITY_URL];
      if (fixed.includes(href)) return;
      const m = /^https:\/\/github\.com\/lataris-network\/lataris\/(blob|tree)\/main\/([^?#]+)$/.exec(href);
      expect(m, `${href} is neither a repository file or directory nor one of ${fixed.join(", ")}`).not.toBeNull();
      const [, kind, path] = m ?? [];
      expect(existsAs(repoPath(path ?? ""), kind === "tree"), `${href}: no ${kind === "tree" ? "directory" : "file"} ${path}`).toBe(
        true,
      );
    },
  );

  it("the downloads go to the newest release", () => {
    for (const path of ["/run-a-node", "/wallets"]) {
      const downloads = links.filter((l) => l.page === path && l.href === LATEST_RELEASE_URL);
      expect(downloads, path).toHaveLength(2);
    }
  });
});

describe("no link leads anywhere unintended", () => {
  it("every absolute address is the repository's, the testnet's services' or a public status page", () => {
    const allowed = [
      "https://github.com/lataris-network/lataris",
      TESTNET_SERVICES.explorer,
      TESTNET_SERVICES.faucet,
    ];
    const other = links.filter((l) => /^[a-z]+:/i.test(l.href) && !allowed.some((a) => l.href.startsWith(a)));
    expect(other).toEqual([]);
  });

  it("no source names an address that cannot resolve or a site that does not exist", () => {
    for (const s of siteSources()) {
      expect(s.text, s.file).not.toMatch(/source\.lataris\.invalid|docs\.lataris\.com|\.invalid\//);
    }
  });
});
