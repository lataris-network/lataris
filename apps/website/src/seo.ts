// What search engines and link previews read, made from the route table at build time (vite.config.ts), so
// it never drifts from the pages: each page's canonical address and its card (Open Graph and Twitter),
// robots.txt, and sitemap.xml listing every page. Plain data only: vite.config.ts imports this file.
//
// The site's address is LTR_WEBSITE_URL at build time (scripts/release-env.sh sets it from
// contrib/deploy/site.env), default https://lataris.com/: the address of the site's root, its base path
// included. Page addresses have no closing slash, as the site's own links write them.
import { alternatesFor, LOCALES, type Locale, localePath, OG_LOCALE } from "./i18n/paths";
import { documentTitle, type Route, ROUTES, SITE_NAME } from "./routes";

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
 * its own language), the same page in every language, and its card (Open Graph and Twitter). `r.title` and
 * `r.description` are already in `locale`. */
export function pageHead(
  site: string,
  r: Pick<Route, "path" | "title" | "description">,
  locale: Locale = "en",
  cardAlt: string = CARD.alt,
): string {
  const url = localizedUrl(site, locale, r.path);
  const title = documentTitle(r.title);
  const image = `${site}${CARD.file}`;
  const meta = (attr: "property" | "name", key: string, value: string) =>
    `<meta ${attr}="${key}" content="${escapeHtml(value)}" />`;
  return [
    `<link rel="canonical" href="${escapeHtml(url)}" />`,
    ...alternateLinks(site, r.path),
    meta("property", "og:type", "website"),
    meta("property", "og:site_name", SITE_NAME),
    meta("property", "og:title", title),
    meta("property", "og:description", r.description),
    meta("property", "og:url", url),
    meta("property", "og:image", image),
    meta("property", "og:image:width", String(CARD.width)),
    meta("property", "og:image:height", String(CARD.height)),
    meta("property", "og:image:alt", cardAlt),
    meta("property", "og:locale", OG_LOCALE[locale]),
    ...LOCALES.filter((l) => l !== locale).map((l) => meta("property", "og:locale:alternate", OG_LOCALE[l])),
    meta("name", "twitter:card", "summary_large_image"),
    meta("name", "twitter:title", title),
    meta("name", "twitter:description", r.description),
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

/** sitemap.xml: every page of the route table in every language, by its absolute address, each with its
 * alternates in all the languages. No dates: the build is reproducible, and a date it cannot know would be
 * invented. */
export function sitemapXml(site: string, routes: readonly Pick<Route, "path">[] = ROUTES): string {
  const urls = routes
    .flatMap((r) =>
      LOCALES.map((l) => {
        const alternates = alternatesFor(r.path).map(
          (a) => `    <xhtml:link rel="alternate" hreflang="${a.hreflang}" href="${escapeXml(pageUrl(site, a.path))}"/>`,
        );
        return `  <url>\n    <loc>${escapeXml(localizedUrl(site, l, r.path))}</loc>\n${alternates.join("\n")}\n  </url>`;
      }),
    )
    .join("\n");
  return `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">\n${urls}\n</urlset>\n`;
}
