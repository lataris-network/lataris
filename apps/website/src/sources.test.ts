import { describe, expect, it } from "vitest";
import { PAGES } from "./App";
import { pageHtml, proseText } from "./render.test-helpers";
import { siteSources } from "./repo.test-helpers";
import { DEFAULT_SOURCE_BASE, DOCS, docUrl, SOURCE_BASE, sourceUrl, treeBase } from "./sources";

describe("sourceUrl", () => {
  it("joins the base and a repository path", () => {
    expect(sourceUrl("docs/SPEC.md", "https://h.example/r/blob/c/")).toBe("https://h.example/r/blob/c/docs/SPEC.md");
    expect(sourceUrl("docs/SPEC.md", "https://h.example/r")).toBe("https://h.example/r/docs/SPEC.md");
    expect(sourceUrl("a b/c#d.md", "https://h.example/")).toBe("https://h.example/a%20b/c%23d.md");
  });

  it("links a directory under /tree/ and a file under /blob/", () => {
    expect(sourceUrl("docs", DEFAULT_SOURCE_BASE, true)).toBe("https://github.com/lataris-network/lataris/tree/main/docs");
    expect(sourceUrl("docs/SPEC.md", DEFAULT_SOURCE_BASE)).toBe("https://github.com/lataris-network/lataris/blob/main/docs/SPEC.md");
    expect(treeBase("https://github.com/o/r/blob/abc123/")).toBe("https://github.com/o/r/tree/abc123/");
    expect(docUrl("docs", DEFAULT_SOURCE_BASE)).toBe("https://github.com/lataris-network/lataris/tree/main/docs");
  });

  it("refuses paths that are not inside the repository", () => {
    for (const bad of ["", "/etc/passwd", "../x", "docs/../../x", "./docs", "docs\\x"]) {
      expect(() => sourceUrl(bad)).toThrow();
    }
  });

  it("has one base, the public repository's main branch unless the build names another", () => {
    expect(DEFAULT_SOURCE_BASE).toBe("https://github.com/lataris-network/lataris/blob/main/");
    expect(SOURCE_BASE.endsWith("/")).toBe(true);
    // The release build sets the same base (scripts/release-env.sh).
    expect(siteSources().some((s) => s.text.includes(".invalid/"))).toBe(false);
  });
});

describe("the documentation links (plain links in words, no file paths)", () => {
  it("names every document in words, never by its path", () => {
    for (const d of Object.values(DOCS)) {
      expect(d.title).not.toMatch(/[/\\]|\.md\b/);
      expect(d.title.length).toBeGreaterThan(3);
    }
  });

  it("every documentation link on a page goes to a listed document, under the one base", () => {
    const listed = new Set(Object.keys(DOCS).map((k) => docUrl(k as keyof typeof DOCS)));
    let seen = 0;
    for (const path of Object.keys(PAGES)) {
      for (const m of pageHtml(path).matchAll(/<a class="doc-link"[^>]*href="([^"]+)"/g)) {
        seen++;
        const href = (m[1] ?? "").replace(/&amp;/g, "&");
        expect(href.startsWith(SOURCE_BASE) || href.startsWith(treeBase()), `${path}: ${href}`).toBe(true);
        expect(listed.has(href), `${path}: ${href}`).toBe(true);
      }
    }
    expect(seen).toBeGreaterThan(15);
  });

  it("each section links at most one document", () => {
    for (const path of Object.keys(PAGES)) {
      for (const section of pageHtml(path).split(/<section /).slice(1)) {
        const links = section.split("</section>")[0]?.match(/class="doc-link"/g) ?? [];
        expect(links.length, `${path}: ${section.slice(0, 80)}`).toBeLessThanOrEqual(1);
      }
    }
  });
});

describe("no citation apparatus on the pages", () => {
  const sources = siteSources();

  it("uses no citation chips or source notes", () => {
    for (const s of sources) {
      expect(s.text, s.file).not.toMatch(/<(Rule|Adr|Src|Sources)\b/);
    }
  });

  it.each(Object.keys(PAGES))("%s: no rule tags, decision-record numbers, source labels or file paths in its prose", (path) => {
    const text = proseText(path);
    expect(text).not.toMatch(/\[[A-Z0-9]+-\d+\]/);
    expect(text).not.toMatch(/\bADR \d{4}\b/);
    expect(text).not.toMatch(/\bSources\b/);
    expect(text).not.toMatch(/\b(docs|crates|bins|apps|packages|scripts|testdata|contrib|devnet|fuzz|benches|brand)\/[\w./-]*/);
    expect(text).not.toMatch(/\b[A-Z_]+\.md\b|README|Cargo\.toml/);
    // The Community page's warning names the page itself, as its one job: a channel is official only if listed there.
    const prose = path === "/community" ? text.replace("If it is not on this page, it is not official.", "") : text;
    expect(prose).not.toMatch(/\b(this site|this page)\b/i);
  });
});
