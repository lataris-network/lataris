// The site's addresses in every language. English lives at the root (`/why`); each other language under
// its own code (`/es/why`, `/pt-BR/why`, `/ar`). Plain data and functions only: vite.config.ts and seo.ts
// import this file, so it takes nothing from React or the kit's components.
import { LOCALE_INFO, LOCALES, type Locale } from "../../../ui-kit/src/i18n/locales";

export { LOCALE_INFO, LOCALES, type Locale };

/** The languages that have a prefix (every one but English). */
export const PREFIXED: readonly Locale[] = LOCALES.filter((l) => l !== "en");

/** Open Graph's name for each language (`og:locale`). */
export const OG_LOCALE: Readonly<Record<Locale, string>> = {
  en: "en_US",
  es: "es_LA",
  "pt-BR": "pt_BR",
  fr: "fr_FR",
  de: "de_DE",
  "zh-CN": "zh_CN",
  ja: "ja_JP",
  it: "it_IT",
  tr: "tr_TR",
  ko: "ko_KR",
  ru: "ru_RU",
  ar: "ar_AR",
  sq: "sq_AL",
};

/** The address of `path` (`/why`, `/`) in `locale`, without the site's base path: `/es/why`, `/ar`. */
export function localePath(locale: Locale, path: string): string {
  if (locale === "en") return path;
  return path === "/" ? `/${locale}` : `/${locale}${path}`;
}

/** The language and the page of an address without the base path: `/es/why` is `es` and `/why`. An address
 * with no language prefix is English. A locale code alone (`/es`) is that language's home page. */
export function splitLocale(pathname: string): { locale: Locale; path: string } {
  const m = /^\/([A-Za-z]{2}(?:-[A-Za-z]{2})?)(?=\/|$)(.*)$/.exec(pathname);
  const code = m?.[1];
  const found = PREFIXED.find((l) => l === code);
  if (found) return { locale: found, path: m?.[2] ? m[2] : "/" };
  return { locale: "en", path: pathname === "" ? "/" : pathname };
}

/** `pathname` with its base path removed (the base is "/" or ends in "/"). */
export function stripBase(pathname: string, base: string): string {
  const b = base.replace(/\/+$/, "");
  if (b !== "" && (pathname === b || pathname.startsWith(`${b}/`))) return pathname.slice(b.length) || "/";
  return pathname;
}

/** The writing direction of `locale`. */
export const dirOf = (locale: Locale): "ltr" | "rtl" => LOCALE_INFO[locale].dir;

/** The alternates of a page: its address in every language, then `x-default` (English). */
export function alternatesFor(path: string): { hreflang: string; path: string }[] {
  return [...LOCALES.map((l) => ({ hreflang: l as string, path: localePath(l, path) })), { hreflang: "x-default", path: localePath("en", path) }];
}
