// What search engines, assistants and link previews read, made from the route table at build time
// (vite.config.ts), so it never drifts from the pages: each page's canonical address, its card (Open Graph
// and Twitter) and its structured data (schema.org), robots.txt, llms.txt, and the sitemaps. sitemap.xml is
// the index of two: sitemap-pages.xml (this site's pages in every language) and sitemap-apps.xml (the
// explorer, the wallets and the faucet). Every host of the project serves the same three files and names
// them in its robots.txt (contrib/deploy/templates/caddy), which is what lets one sitemap speak for several
// hosts (sitemaps.org, "Cross Submits"). Plain data only: vite.config.ts imports this file.
//
// The site's address is LTR_WEBSITE_URL at build time (scripts/release-env.sh sets it from
// contrib/deploy/site.env), default https://lataris.com/: the address of the site's root, its base path
// included. Page addresses have no closing slash, as the site's own links write them.
import { alternatesFor, LOCALES, type Locale, localePath, OG_LOCALE } from "./i18n/paths";
import { type Route, ROUTES, SITE_NAME } from "./routes";

/** The default address of the site's root. */
export const DEFAULT_SITE_URL = "https://lataris.com/";

/** The link-preview card (brand/exports/og-card.png, copied to public/ by brand/tools/export.sh). */
export const CARD = { file: "og-card.png", width: 1200, height: 630, alt: "Lataris. Money that outlasts the machine." } as const;

/** The site's root address, checked: an absolute http(s) address ending in a slash. */
export function siteUrl(raw: string | undefined): string {
  const text = raw && raw.trim() !== "" ? raw.trim() : DEFAULT_SITE_URL;
  const u = new URL(text);
  if (u.protocol !== "https:" && u.protocol !== "http:") throw new Error(`LTR_WEBSITE_URL ${text} is not an http(s) address`);
  if (u.search !== "" || u.hash !== "") throw new Error(`LTR_WEBSITE_URL ${text} must be an address alone`);
  return u.href.endsWith("/") ? u.href : `${u.href}/`;
}

/** A page's absolute address: the root for "/", otherwise without a closing slash. */
export function pageUrl(site: string, path: string): string {
  return path === "/" ? site : `${site}${path.replace(/^\/+|\/+$/g, "")}`;
}

function escapeHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function escapeXml(s: string): string {
  return escapeHtml(s).replace(/'/g, "&apos;");
}

/** A page's address in a language, absolute. */
export function localizedUrl(site: string, locale: Locale, path: string): string {
  return pageUrl(site, localePath(locale, path));
}

/** The alternates of a page: its address in every language, and `x-default` (English), as search engines
 * want them on every version of the page. */
export function alternateLinks(site: string, path: string): string[] {
  return alternatesFor(path).map((a) => `<link rel="alternate" hreflang="${a.hreflang}" href="${escapeHtml(pageUrl(site, a.path))}" />`);
}

/** The tags a page adds to its head, for the page `r.path` in `locale`: its canonical address (its own, in
 * its own language), the same page in every language, and its card (Open Graph and Twitter). `r.seoTitle`
 * and `r.seoDescription` are already in `locale`. */
export function pageHead(
  site: string,
  r: Pick<Route, "path" | "seoTitle" | "seoDescription">,
  locale: Locale = "en",
  cardAlt: string = CARD.alt,
): string {
  const url = localizedUrl(site, locale, r.path);
  const title = r.seoTitle;
  const image = `${site}${CARD.file}`;
  const meta = (attr: "property" | "name", key: string, value: string) =>
    `<meta ${attr}="${key}" content="${escapeHtml(value)}" />`;
  return [
    `<link rel="canonical" href="${escapeHtml(url)}" />`,
    ...alternateLinks(site, r.path),
    `<link rel="sitemap" type="application/xml" href="${escapeHtml(site)}sitemap.xml" />`,
    meta("property", "og:type", "website"),
    meta("property", "og:site_name", SITE_NAME),
    meta("property", "og:title", title),
    meta("property", "og:description", r.seoDescription),
    meta("property", "og:url", url),
    meta("property", "og:image", image),
    meta("property", "og:image:width", String(CARD.width)),
    meta("property", "og:image:height", String(CARD.height)),
    meta("property", "og:image:alt", cardAlt),
    meta("property", "og:locale", OG_LOCALE[locale]),
    ...LOCALES.filter((l) => l !== locale).map((l) => meta("property", "og:locale:alternate", OG_LOCALE[l])),
    meta("name", "twitter:card", "summary_large_image"),
    meta("name", "twitter:title", title),
    meta("name", "twitter:description", r.seoDescription),
    meta("name", "twitter:image", image),
    meta("name", "twitter:image:alt", cardAlt),
  ].join("\n    ");
}

/** The not-found page's head: kept out of the index. */
export const NOT_FOUND_HEAD = '<meta name="robots" content="noindex" />';

/** robots.txt: everything may be read; the sitemap says where the pages are. */
export function robotsTxt(site: string): string {
  return `User-agent: *\nAllow: /\n\nSitemap: ${site}sitemap.xml\n`;
}

/** The day each page last changed, by path (`page-dates.json`, kept true by seo.test.ts). */
export type PageDates = Readonly<Record<string, { modified: string }>>;

const XML = '<?xml version="1.0" encoding="UTF-8"?>\n';
const URLSET = '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"';

/** sitemap-pages.xml: every page of the route table in every language, by its absolute address, each with
 * the day it last changed and its alternates in all the languages. */
export function sitemapPagesXml(site: string, dates: PageDates, routes: readonly Pick<Route, "path">[] = ROUTES): string {
  const urls = routes
    .flatMap((r) =>
      LOCALES.map((l) => {
        const alternates = alternatesFor(r.path).map(
          (a) => `    <xhtml:link rel="alternate" hreflang="${a.hreflang}" href="${escapeXml(pageUrl(site, a.path))}"/>`,
        );
        const modified = dates[r.path]?.modified;
        if (!modified) throw new Error(`page-dates.json has no date for ${r.path}`);
        return `  <url>\n    <loc>${escapeXml(localizedUrl(site, l, r.path))}</loc>\n    <lastmod>${modified}</lastmod>\n${alternates.join("\n")}\n  </url>`;
      }),
    )
    .join("\n");
  return `${XML}${URLSET} xmlns:xhtml="http://www.w3.org/1999/xhtml">\n${urls}\n</urlset>\n`;
}

/** The project's other hosts, and the pages of each that stand on their own. Single blocks, transactions and
 * addresses are open to search engines but not listed. Hosts that only send elsewhere (www, status) are not
 * here. */
export const APP_PAGES: readonly { host: string; paths: readonly string[] }[] = [
  { host: "explorer", paths: ["", "blocks", "mempool", "insights", "supply", "mining", "outputs", "api-docs"] },
  { host: "wallet", paths: [""] },
  { host: "testnet-explorer", paths: [""] },
  { host: "testnet-wallet", paths: [""] },
  { host: "faucet", paths: [""] },
];

/** The addresses of the project's other hosts. Only for the project's own site: another operator's site has
 * hosts of its own. */
export function appUrls(site: string): string[] {
  if (site !== DEFAULT_SITE_URL) return [];
  const domain = new URL(site).host;
  return APP_PAGES.flatMap((a) => a.paths.map((p) => `https://${a.host}.${domain}/${p}`));
}

/** sitemap-apps.xml: the explorer, the wallets and the faucet. No dates: their pages change with the chain. */
export function sitemapAppsXml(site: string): string {
  const urls = appUrls(site).map((u) => `  <url>\n    <loc>${escapeXml(u)}</loc>\n  </url>\n`);
  return `${XML}${URLSET}>\n${urls.join("")}</urlset>\n`;
}

/** sitemap.xml: the index of the sitemaps. */
export function sitemapXml(site: string, dates: PageDates): string {
  const newest = Object.values(dates)
    .map((d) => d.modified)
    .sort()
    .at(-1);
  const entry = (file: string, date?: string) =>
    `  <sitemap>\n    <loc>${escapeXml(site)}${file}</loc>\n${date ? `    <lastmod>${date}</lastmod>\n` : ""}  </sitemap>\n`;
  const apps = appUrls(site).length > 0 ? entry("sitemap-apps.xml") : "";
  return `${XML}<sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${entry("sitemap-pages.xml", newest)}${apps}</sitemapindex>\n`;
}

/** llms.txt (llmstxt.org): what the site holds, for assistants, from the route table. */
export function llmsTxt(site: string): string {
  const home = ROUTES.find((r) => r.path === "/");
  const pages = ROUTES.filter((r) => r.path !== "/").map((r) => `- [${r.h1}](${pageUrl(site, r.path)}): ${r.seoDescription}`);
  const apps = appUrls(site).length > 0 ? ["", "## Applications", "", ...APP_LINES] : [];
  return [
    `# ${SITE_NAME}`,
    "",
    `> ${home?.seoDescription ?? ""}`,
    "",
    `Every page is also available in ${LOCALES.length - 1} other languages, under its code: ${LOCALES.filter((l) => l !== "en").join(", ")}.`,
    "",
    "## Pages",
    "",
    ...pages,
    ...apps,
    "",
  ].join("\n");
}

const APP_LINES = [
  "- [Explorer](https://explorer.lataris.com/): blocks, transactions, addresses, the mempool, the supply and the network page of the main network",
  "- [Explorer API](https://explorer.lataris.com/api-docs): the explorer's public JSON routes",
  "- [Web wallet](https://wallet.lataris.com/): a wallet in the browser; the keys stay on the device",
  "- [Source code](https://github.com/lataris-network/lataris): the node, the wallets, the miner and the specification, under the MIT licence",
];

/** What a page's structured data needs beyond the route table. */
export interface PageFacts {
  locale: Locale;
  /** The day the page last changed. */
  modified: string;
  /** The name of the home page in `locale`. */
  homeLabel: string;
  /** The FAQ's questions and answers in `locale` (its page only). */
  faq?: readonly { question: string; answer: string }[];
  /** The release the Download page offers. */
  version: string;
}

/** The page's structured data (schema.org, JSON-LD): who publishes the site, what the page is and where it
 * stands, the programs on Download, the questions on the FAQ. Only what the page itself says. */
export function structuredData(site: string, r: Pick<Route, "path" | "label" | "seoTitle" | "seoDescription">, f: PageFacts): string {
  const url = localizedUrl(site, f.locale, r.path);
  const organization = { "@id": `${site}#organization` };
  const website = { "@id": `${site}#website` };
  const graph: object[] = [
    {
      "@type": "Organization",
      ...organization,
      name: SITE_NAME,
      url: site,
      logo: { "@type": "ImageObject", url: `${site}icon-512.png`, width: 512, height: 512 },
      sameAs: ["https://github.com/lataris-network/lataris"],
    },
    { "@type": "WebSite", ...website, name: SITE_NAME, url: site, inLanguage: [...LOCALES], publisher: organization },
    {
      "@type": r.path === "/faq" ? "FAQPage" : "WebPage",
      "@id": url,
      url,
      name: r.seoTitle,
      description: r.seoDescription,
      inLanguage: f.locale,
      dateModified: f.modified,
      isPartOf: website,
      ...(r.path === "/faq" && f.faq
        ? { mainEntity: f.faq.map((q) => ({ "@type": "Question", name: q.question, acceptedAnswer: { "@type": "Answer", text: q.answer } })) }
        : {}),
    },
  ];
  if (r.path !== "/") {
    graph.push({
      "@type": "BreadcrumbList",
      itemListElement: [
        { "@type": "ListItem", position: 1, name: f.homeLabel, item: localizedUrl(site, f.locale, "/") },
        { "@type": "ListItem", position: 2, name: r.label, item: url },
      ],
    });
  }
  if (r.path === "/download") {
    const program = (name: string, applicationCategory: string, operatingSystem: string) => ({
      "@type": "SoftwareApplication",
      name,
      applicationCategory,
      operatingSystem,
      softwareVersion: f.version,
      downloadUrl: url,
      license: "https://opensource.org/license/mit",
      offers: { "@type": "Offer", price: "0", priceCurrency: "USD" },
      publisher: organization,
    });
    graph.push(
      program("Lataris", "FinanceApplication", "Windows, macOS, Linux, Android"),
      program("Lataris Miner", "UtilitiesApplication", "Android"),
    );
  }
  // "<" as an escape: nothing in a text can end the script element.
  const json = JSON.stringify({ "@context": "https://schema.org", "@graph": graph }).replace(/</g, "\\u003c");
  return `<script type="application/ld+json">${json}</script>`;
}
