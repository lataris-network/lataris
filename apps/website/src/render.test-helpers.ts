// Test helpers: every page rendered to its visible text, the words a reader sees.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { PAGES } from "./App";
import { CATALOGUES } from "./i18n/catalogues";
import { type Locale, localePath } from "./i18n/paths";
import { I18nProvider } from "./i18n/use";
import { Layout } from "./layout";
import { NotFoundPage } from "./pages/NotFound";

/** Elements that break the text, as a reader sees it; the others (links, code, emphasis) run on inline. */
const BLOCK = /<\/?(p|li|ul|ol|h[1-6]|div|section|article|header|footer|nav|main|table|caption|thead|tbody|tr|th|td|dl|dt|dd|pre|details|summary|br|img|figure|figcaption)\b[^>]*>/gi;

/** HTML to text: tags dropped, entities decoded, whitespace collapsed. */
export function htmlText(html: string): string {
  return html
    .replace(BLOCK, " ")
    .replace(/<[^>]*>/g, "")
    .replace(/&nbsp;/g, " ")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#x27;|&#39;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ")
    .trim();
}

/** A page rendered in `locale` (English by default): the language's provider around the page, at the
 * address the site serves it from. */
function inLanguage(locale: Locale, path: string, node: ReturnType<typeof createElement>) {
  return renderToStaticMarkup(
    createElement(
      I18nProvider,
      { locale, catalogue: CATALOGUES[locale], children: createElement(MemoryRouter, { initialEntries: [localePath(locale, path)] }, node) },
    ),
  );
}

/** The markup of the page at `path`, as the server would render it. */
export function pageHtml(path: string, locale: Locale = "en"): string {
  const Page = PAGES[path];
  if (!Page) throw new Error(`no page for ${path}`);
  return inLanguage(locale, path, createElement(Page));
}

/** The markup of the page at `path` inside the site's frame (the header and the footer), as a reader gets
 * it; `null` renders the not-found page. */
export function siteHtml(path: string | null, locale: Locale = "en"): string {
  const Page = path === null ? NotFoundPage : PAGES[path];
  if (!Page) throw new Error(`no page for ${path}`);
  return inLanguage(locale, path ?? "/no-such-page", createElement(Layout, null, createElement(Page)));
}

/** The visible text of the page at `path`. */
export function pageText(path: string, locale: Locale = "en"): string {
  return htmlText(pageHtml(path, locale));
}

/** The visible text of the page at `path` outside its blocks of literal text (commands, code listings). */
export function proseText(path: string, locale: Locale = "en"): string {
  return htmlText(pageHtml(path, locale).replace(/<pre\b[^>]*>[\s\S]*?<\/pre>/gi, " "));
}

/** Every page's visible text, by path. */
export function allPageTexts(locale: Locale = "en"): { path: string; text: string }[] {
  return Object.keys(PAGES).map((path) => ({ path, text: pageText(path, locale) }));
}

/** Every page's visible text inside the site's frame (header, navigation and footer included), by path; the
 * not-found page as "404". */
export function allSiteTexts(locale: Locale = "en"): { path: string; text: string }[] {
  return [...Object.keys(PAGES), null].map((path) => ({ path: path ?? "404", text: htmlText(siteHtml(path, locale)) }));
}
