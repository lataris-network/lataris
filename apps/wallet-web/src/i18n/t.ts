// The translation helper: t("key") is the text of `key` in the current language, English by
// default (see docs/WALLET.md and docs/DESKTOP.md, "Translations"). Placeholders in the text are
// written {name} and filled from `vars`; a value is turned into text as a template literal would.
//
// A counted text is a key with a variant per plural category of the language (`Intl.PluralRules`):
// `confirmations.one` and `confirmations.other` in English, `.few` and `.many` more in Russian, all six in
// Arabic, only `.other` in Japanese. `t("confirmations", { count: 3 })` picks the variant of the language
// for 3 and writes {count} as the language writes numbers. The same convention as the kit's createTranslator.
import { type BaseKey, formatCountL, isLocale, isolateLtrValue, isolateNumbers, type Locale, localeDir, pluralCategory } from "@ltr/ui-kit";
import { en, type MessageKey } from "./en";

export type { MessageKey };

/** The key a caller writes: a plain key, or the base of one that has plural variants. */
export type TextKey = BaseKey<MessageKey>;

/** The keys that are one variant of a counted text. */
type VariantKey = Extract<MessageKey, `${string}.${"zero" | "one" | "two" | "few" | "many" | "other"}`>;

/**
 * A translation: every key of the English catalogue that is not a plural variant, each with its own text,
 * and for a counted text the variants its language needs (checked by the catalogue test, not the type).
 */
export type Catalogue = { readonly [K in Exclude<MessageKey, VariantKey>]: string } & { readonly [variant: string]: string };

/** The catalogues loaded so far, by code: English always, every other language once `loadLanguage` has fetched it. */
export const catalogues: Record<string, Catalogue> = { en };

/** The other languages' files, fetched only when the reader's language is that one (each is its own chunk). */
const loaders: Readonly<Record<string, () => Promise<Catalogue>>> = {
  es: () => import("./es").then((m) => m.es),
  "pt-BR": () => import("./pt-BR").then((m) => m.ptBR),
  fr: () => import("./fr").then((m) => m.fr),
  de: () => import("./de").then((m) => m.de),
  "zh-CN": () => import("./zh-CN").then((m) => m.zhCN),
  ja: () => import("./ja").then((m) => m.ja),
  it: () => import("./it").then((m) => m.it),
  tr: () => import("./tr").then((m) => m.tr),
  ko: () => import("./ko").then((m) => m.ko),
  ru: () => import("./ru").then((m) => m.ru),
  ar: () => import("./ar").then((m) => m.ar),
  sq: () => import("./sq").then((m) => m.sq),
};

/** Every language code of the wallet: English and the keys of `loaders`. */
export const LANGUAGE_CODES: readonly string[] = ["en", ...Object.keys(loaders)];

let current: Catalogue = en;
let locale: Locale = "en";
/** A right-to-left language: figures, amounts and addresses in a sentence are isolated as left-to-right units. */
let rtl = false;

/** Fetch the catalogue of `code` (a no-op for English or one already loaded). Await it before the first render. */
export async function loadLanguage(code: string): Promise<void> {
  const load = loaders[code];
  if (load !== undefined && catalogues[code] === undefined) catalogues[code] = await load();
}

/**
 * Use the catalogue of `code` (`"en"` if there is none loaded). Call it before the first render: text
 * that modules compute when they load stays in the language they loaded with, so a change of language
 * is a reload.
 */
export function setLanguage(code: string): void {
  current = catalogues[code] ?? en;
  locale = isLocale(code) && catalogues[code] !== undefined ? code : "en";
  rtl = isLocale(code) && localeDir(code) === "rtl" && catalogues[code] !== undefined;
}

/** The language the texts are in now (English where the catalogue of the reader's language is not loaded). */
export function currentLocale(): Locale {
  return locale;
}

/** The text of `key` for `vars.count` (the variant of the language, else its `other`, else English's), or of the plain key. */
function textOf(key: string, vars: Readonly<Record<string, unknown>> | undefined): string {
  const mine = current as Readonly<Record<string, string | undefined>>;
  const english = en as Readonly<Record<string, string | undefined>>;
  const count = vars?.count;
  if (typeof count === "number") {
    const own = mine[`${key}.${pluralCategory(locale, count)}`] ?? mine[`${key}.other`];
    const text = own ?? english[`${key}.${pluralCategory("en", count)}`] ?? english[`${key}.other`];
    if (text !== undefined) return text;
  }
  return mine[key] ?? english[key] ?? key;
}

/** The text of `key`, with each {name} replaced by `vars[name]`; `vars.count` (a number) also chooses the plural variant. */
export function t(key: TextKey, vars?: Readonly<Record<string, unknown>>): string {
  const text = textOf(key, vars);
  if (vars === undefined) return rtl ? isolateNumbers(text) : text;
  const filled = text.replace(/\{(\w+)\}/g, (whole, name: string) => {
    if (!Object.hasOwn(vars, name)) return whole;
    const value = name === "count" && typeof vars[name] === "number" ? formatCountL(locale, vars[name]) : String(vars[name]);
    return rtl ? isolateLtrValue(value) : value;
  });
  return rtl ? isolateNumbers(filled) : filled;
}
