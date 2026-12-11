// The language a visitor's country most likely reads, and the hint's fetcher. An address says where a
// network was registered, not who is reading: the hint only ever *offers* a language, beneath the
// reader's own choice and their browser's languages (detect.ts).

import type { Locale } from "./locales";

/**
 * Countries whose location never chooses a language and is never named to the visitor (OPALEVI's owner
 * decision of 2026-09-28): many Kosovo networks are geolocated as Serbia, and Albanians live in Serbia,
 * Montenegro and North Macedonia. Greeting them in the wrong language is not a small mistake, so for these
 * countries only the browser's languages count.
 */
export const NEUTRAL_COUNTRIES: readonly string[] = ["RS", "ME", "MK"];

export function isNeutralCountry(code: string | null | undefined): boolean {
  return Boolean(code) && NEUTRAL_COUNTRIES.includes((code as string).toUpperCase());
}

const COUNTRIES: Readonly<Record<Exclude<Locale, "en">, readonly string[]>> = {
  es: ["ES", "MX", "AR", "CO", "CL", "PE", "VE", "EC", "GT", "CU", "BO", "DO", "HN", "PY", "SV", "NI", "CR", "PA", "UY"],
  "pt-BR": ["BR", "PT", "AO", "MZ"],
  fr: ["FR", "MC", "SN", "CI", "CM", "ML", "BF", "NE", "TD", "CD", "CG", "GA", "MG", "BJ", "TG", "GN", "HT"],
  de: ["DE", "AT", "LI"],
  "zh-CN": ["CN"],
  ja: ["JP"],
  it: ["IT", "SM", "VA"],
  tr: ["TR"],
  ko: ["KR", "KP"],
  ru: ["RU", "BY", "KZ", "KG"],
  ar: ["SA", "AE", "EG", "IQ", "JO", "KW", "LB", "LY", "MA", "DZ", "TN", "OM", "QA", "BH", "YE", "SY", "SD", "PS", "MR"],
  sq: ["AL", "XK"],
};

/**
 * The language a visitor from this country most likely reads, or null: for a country none of our
 * languages belongs to, for English-speaking countries (English is the default) and for the neutral
 * countries. Countries where several of our languages are official (Switzerland, Belgium, Canada) give
 * none either: they say nothing about the person.
 */
export function languageForCountry(code: string | null | undefined): Locale | null {
  if (!code || isNeutralCountry(code)) return null;
  const upper = code.toUpperCase();
  for (const [locale, countries] of Object.entries(COUNTRIES)) {
    if (countries.includes(upper)) return locale as Locale;
  }
  return null;
}

/** A country code from the answer of `/api/region`: two letters, not the edge's "unknown" (XX) or Tor (T1). */
export function countryFromAnswer(body: unknown): string | null {
  if (body === null || typeof body !== "object") return null;
  const value = (body as { country?: unknown }).country;
  if (typeof value !== "string") return null;
  const code = value.trim().toUpperCase();
  return /^[A-Z]{2}$/.test(code) && code !== "XX" ? code : null;
}

/**
 * Ask the site's own `/api/region` for the visitor's country: `{"country":"KW"}`. Call it only when the
 * browser's languages did not decide (`needsRegionHint`). Any failure (no such endpoint, a network error,
 * a slow answer, something that is not JSON) is no hint, never an error.
 */
export async function fetchRegionHint(
  { url = "/api/region", timeoutMs = 2500, fetchFn }: { url?: string; timeoutMs?: number; fetchFn?: typeof fetch } = {},
): Promise<string | null> {
  const doFetch = fetchFn ?? (typeof fetch === "function" ? fetch.bind(globalThis) : null);
  if (!doFetch) return null;
  const ac = new AbortController();
  const timer = setTimeout(() => ac.abort(), timeoutMs);
  try {
    const res = await doFetch(url, { credentials: "omit", cache: "no-store", signal: ac.signal, headers: { accept: "application/json" } });
    if (!res.ok) return null;
    return countryFromAnswer(await res.json());
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}
