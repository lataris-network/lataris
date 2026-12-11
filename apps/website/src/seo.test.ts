// What search engines and link previews read (seo.ts): every page of the route table in the sitemap by its
// absolute address, robots.txt pointing at it, each page's canonical address and card, the card's image
// shipped with the site, and the build writing all of it from the route table (vite.config.ts).
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { REPO } from "./repo.test-helpers";
import { documentTitle, NOT_FOUND, route, ROUTES } from "./routes";
import { LOCALES, localePath } from "./i18n/paths";
import { CARD, DEFAULT_SITE_URL, NOT_FOUND_HEAD, pageHead, pageUrl, robotsTxt, siteUrl, sitemapXml } from "./seo";

const SITE = "https://lataris.com/";

describe("the site's address", () => {
  it("is lataris.com unless the build is told otherwise, always ending in a slash", () => {
    expect(DEFAULT_SITE_URL).toBe(SITE);
    expect(siteUrl(undefined)).toBe(SITE);
    expect(siteUrl("")).toBe(SITE);
    expect(siteUrl("https://example.org/site")).toBe("https://example.org/site/");
    expect(() => siteUrl("lataris.com")).toThrow();
    expect(() => siteUrl("ftp://lataris.com/")).toThrow();
    expect(() => siteUrl("https://lataris.com/?a=1")).toThrow();
  });

  it("gives each page the address the site's own links use: the root, or the path with no closing slash", () => {
    expect(pageUrl(SITE, "/")).toBe(SITE);
    expect(pageUrl(SITE, "/why")).toBe("https://lataris.com/why");
    expect(pageUrl("https://example.org/site/", "/run-a-node")).toBe("https://example.org/site/run-a-node");
  });
});

describe("sitemap.xml and robots.txt", () => {
  const xml = sitemapXml(SITE);
  const locs = [...xml.matchAll(/<loc>([^<]+)<\/loc>/g)].map((m) => m[1]);
  const all = ROUTES.flatMap((r) => LOCALES.map((l) => pageUrl(SITE, localePath(l, r.path))));

  it("lists every page of the route table in every language once, by its absolute https address, the status page included", () => {
    expect(locs).toEqual(all);
    expect(new Set(locs).size).toBe(ROUTES.length * LOCALES.length);
    expect(locs).toContain("https://lataris.com/status");
    expect(locs).toContain("https://lataris.com/ar/status");
    expect(locs).toContain("https://lataris.com/pt-BR");
    for (const l of locs) expect(l).toMatch(/^https:\/\/lataris\.com\/([A-Za-z]{2}(-[A-Z]{2})?(\/)?)?([a-z]+(-[a-z]+)*)?$/);
    expect(xml.startsWith('<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">')).toBe(true);
    // Every page names itself and the others in all languages, and x-default (English).
    expect(xml.match(/<xhtml:link /g)).toHaveLength(ROUTES.length * LOCALES.length * (LOCALES.length + 1));
    expect(xml).toContain('hreflang="x-default" href="https://lataris.com/why"');
    // No dates the build cannot know (it is reproducible).
    expect(xml).not.toContain("lastmod");
  });

  it("lets every page be read, and names the sitemap", () => {
    expect(robotsTxt(SITE)).toBe("User-agent: *\nAllow: /\n\nSitemap: https://lataris.com/sitemap.xml\n");
  });
});

describe("each page's head", () => {
  it("names its canonical address and its card, from the route table", () => {
    const why = route("/why");
    const head = pageHead(SITE, why);
    expect(head).toContain('<link rel="canonical" href="https://lataris.com/why" />');
    expect(head).toContain(`<meta property="og:title" content="${documentTitle(why.title)}" />`);
    expect(head).toContain(`<meta property="og:description" content="${why.description}" />`);
    expect(head).toContain('<meta property="og:url" content="https://lataris.com/why" />');
    expect(head).toContain('<meta property="og:image" content="https://lataris.com/og-card.png" />');
    expect(head).toContain('<meta property="og:image:width" content="1200" />');
    expect(head).toContain('<meta name="twitter:card" content="summary_large_image" />');
    expect(head).toContain('<meta name="twitter:image" content="https://lataris.com/og-card.png" />');
    expect(pageHead(SITE, route("/"))).toContain('<link rel="canonical" href="https://lataris.com/" />');
  });

  it("escapes what it writes into attributes", () => {
    const head = pageHead(SITE, { path: "/x", title: 'A "quoted" & <odd> title', description: "R&D" });
    expect(head).toContain('content="A &quot;quoted&quot; &amp; &lt;odd&gt; title · Lataris"');
    expect(head).toContain('content="R&amp;D"');
  });

  it("keeps the not-found page out of the index", () => {
    expect(NOT_FOUND_HEAD).toBe('<meta name="robots" content="noindex" />');
    expect(NOT_FOUND.title.length).toBeGreaterThan(0);
  });

  it("is added by the build to each page, never written once into the shared index.html", () => {
    const config = readFileSync(new URL("apps/website/vite.config.ts", REPO), "utf8");
    expect(config).toContain("pageHead(site, { path: r.path, ...words }");
    expect(config).toContain('fileName: "robots.txt", source: robotsTxt(site)');
    expect(config).toContain('fileName: "sitemap.xml", source: sitemapXml(site)');
    expect(config).toContain("NOT_FOUND_HEAD");
    const index = readFileSync(new URL("apps/website/index.html", REPO), "utf8");
    expect(index).not.toMatch(/rel="canonical"|og:|twitter:/);
  });
});

describe("the card's image", () => {
  it("ships with the site, the brand's own card at 1200 × 630", () => {
    const site = readFileSync(new URL(`apps/website/public/${CARD.file}`, REPO));
    const brand = readFileSync(new URL("brand/exports/og-card.png", REPO));
    expect(Buffer.compare(site, brand)).toBe(0);
    expect([site.readUInt32BE(16), site.readUInt32BE(20)]).toEqual([CARD.width, CARD.height]);
  });
});
