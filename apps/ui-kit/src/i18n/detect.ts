// Which language to show, and when to offer another (OPALEVI's rules, in this order):
//
//  1. the reader's own stored choice;
//  2. a browser language that is not English (English is what nearly every browser ships with, so it says
//     little; a browser set to Arabic says a great deal, even second in the list);
//  3. the language of the country the visitor appears to be in (the region hint), never for the neutral
//     countries;
//  4. English.
//
// The offer (`suggestedLocale`) is the same detection, made for somebody who has never chosen: it is
// only ever an offer in one line, never a move, and a link is never rewritten.

import { isLocale, type Locale, localeFromTag } from "./locales";
import { languageForCountry } from "./region";

/** The language tags of an `Accept-Language` header, best first. */
export function parseAcceptLanguage(header: string | null | undefined): string[] {
  if (!header) return [];
  return header
    .split(",")
    .map((part, index) => {
      const [tag = "", ...params] = part.trim().split(";");
      const q = params.map((p) => /^\s*q\s*=\s*([\d.]+)\s*$/.exec(p)?.[1]).find((v) => v !== undefined);
      return { tag: tag.trim(), q: q === undefined ? 1 : Number(q), index };
    })
    .filter((e) => e.tag !== "" && e.tag !== "*" && Number.isFinite(e.q) && e.q > 0)
    .sort((a, b) => b.q - a.q || a.index - b.index)
    .map((e) => e.tag);
}

/** The locales among browser language tags, in order, each once. */
export function acceptedLocales(languages: readonly string[]): Locale[] {
  const out: Locale[] = [];
  for (const tag of languages) {
    const l = localeFromTag(tag);
    if (l !== null && !out.includes(l)) out.push(l);
  }
  return out;
}

export interface DetectSources {
  /** The stored choice, if any. */
  stored?: string | null;
  /** The browser's languages (`navigator.languages`, or the parsed `Accept-Language`). */
  languages?: readonly string[];
  /** The region hint: a two-letter country code. */
  country?: string | null;
}

/** The region hint is worth asking for only when the browser's languages name nothing but English (or nothing). */
export function needsRegionHint(languages: readonly string[]): boolean {
  return !acceptedLocales(languages).some((l) => l !== "en");
}

/** The language the signals point to, or null when there is no signal at all. Not the stored choice. */
export function detectedLocale({ languages = [], country = null }: Pick<DetectSources, "languages" | "country">): Locale | null {
  const asked = acceptedLocales(languages);
  return asked.find((l) => l !== "en") ?? languageForCountry(country) ?? asked[0] ?? null;
}

/** The language to show: the stored choice, else what the signals say, else English. */
export function detectLocale(sources: DetectSources): Locale {
  if (sources.stored && isLocale(sources.stored)) return sources.stored;
  return detectedLocale(sources) ?? "en";
}

/**
 * The language to offer somebody reading the page in `current`: only when they have no stored choice
 * (either answer to an offer stores one, so it never returns) and the signals point elsewhere.
 */
export function suggestedLocale({ current, ...sources }: DetectSources & { current: Locale }): Locale | null {
  if (sources.stored && isLocale(sources.stored)) return null;
  const there = detectedLocale(sources);
  return there !== null && there !== current ? there : null;
}
