// The languages of the Lataris apps and sites: thirteen, each with its own name (endonym), its
// writing direction and the face its script is drawn in. Brand and product names (Lataris, LTR, RandomX) are
// never translated in any of them.

export const LOCALES = ["en", "es", "pt-BR", "fr", "de", "zh-CN", "ja", "it", "tr", "ko", "ru", "ar", "sq"] as const;
export type Locale = (typeof LOCALES)[number];

export const DEFAULT_LOCALE: Locale = "en";

/** The names that stay as written in every language and script. */
export const BRAND_NAMES = ["Lataris", "LTR", "RandomX"] as const;

export interface LocaleInfo {
  code: Locale;
  /** The language's name in itself: what its readers look for in a menu. */
  endonym: string;
  dir: "ltr" | "rtl";
  /** The decimal separator of the language's own numbers (amounts are always written with Latin digits). */
  decimal: "." | ",";
  /** A font stack that draws the language's script; Latin scripts use the design's own faces. */
  font: string;
}

const LATIN = "var(--font-sans)";
const CJK = (first: string) => `${first}, "Noto Sans CJK SC", "Noto Sans CJK JP", "Noto Sans CJK KR", system-ui, sans-serif`;

export const LOCALE_INFO: Readonly<Record<Locale, LocaleInfo>> = {
  en: { code: "en", endonym: "English", dir: "ltr", decimal: ".", font: LATIN },
  es: { code: "es", endonym: "Español", dir: "ltr", decimal: ",", font: LATIN },
  "pt-BR": { code: "pt-BR", endonym: "Português (Brasil)", dir: "ltr", decimal: ",", font: LATIN },
  fr: { code: "fr", endonym: "Français", dir: "ltr", decimal: ",", font: LATIN },
  de: { code: "de", endonym: "Deutsch", dir: "ltr", decimal: ",", font: LATIN },
  "zh-CN": { code: "zh-CN", endonym: "简体中文", dir: "ltr", decimal: ".", font: CJK('"PingFang SC", "Microsoft YaHei", "Noto Sans SC"') },
  ja: { code: "ja", endonym: "日本語", dir: "ltr", decimal: ".", font: CJK('"Hiragino Sans", "Yu Gothic", "Noto Sans JP"') },
  it: { code: "it", endonym: "Italiano", dir: "ltr", decimal: ",", font: LATIN },
  tr: { code: "tr", endonym: "Türkçe", dir: "ltr", decimal: ",", font: LATIN },
  ko: { code: "ko", endonym: "한국어", dir: "ltr", decimal: ".", font: CJK('"Apple SD Gothic Neo", "Malgun Gothic", "Noto Sans KR"') },
  ru: { code: "ru", endonym: "Русский", dir: "ltr", decimal: ",", font: LATIN },
  ar: { code: "ar", endonym: "العربية", dir: "rtl", decimal: ".", font: '"Noto Sans Arabic", "Segoe UI", Tahoma, system-ui, sans-serif' },
  sq: { code: "sq", endonym: "Shqip", dir: "ltr", decimal: ",", font: LATIN },
};

export function isLocale(value: unknown): value is Locale {
  return typeof value === "string" && (LOCALES as readonly string[]).includes(value);
}

export function localeDir(locale: Locale): "ltr" | "rtl" {
  return LOCALE_INFO[locale].dir;
}

/** The BCP 47 tag to hand to `Intl`: Latin digits for amounts, whatever the language's own default. */
export function intlTag(locale: Locale): string {
  return `${locale}-u-nu-latn`;
}

/**
 * One of our locales for a browser language tag (`de-AT` → `de`, `pt` → `pt-BR`, `zh-Hans-SG` → `zh-CN`,
 * `no`/`nb` → none), or null for a language we do not have. Traditional Chinese is not Simplified:
 * `zh-TW`, `zh-HK` and `zh-Hant` give null.
 */
export function localeFromTag(tag: string): Locale | null {
  const parts = tag.trim().replace(/_/g, "-").split("-");
  const lang = (parts[0] ?? "").toLowerCase();
  const rest = parts.slice(1).map((p) => p.toLowerCase());
  if (lang === "zh") {
    if (rest.includes("hant") || rest.includes("tw") || rest.includes("hk") || rest.includes("mo")) return null;
    return "zh-CN";
  }
  if (lang === "pt") return "pt-BR";
  return isLocale(lang) ? lang : null;
}
