// The translation helper, compatible with the web wallet's and the desktop's catalogues
// (apps/wallet-web/src/i18n/t.ts): a catalogue is `{ key: "text with {placeholders}" }`, `t(key, vars)` fills
// each {name} from `vars`, English is the fallback. What this adds:
//
//  - plurals. A key that has variants is written `key.one`, `key.few`, `key.other` …, one per category the
//    language needs (`Intl.PluralRules`), and `t("key", { count })` picks the variant. English needs `one`
//    and `other`; Japanese only `other`; Russian `one`, `few`, `many`, `other`; Arabic all six. A key
//    without variants works as before, so a catalogue can migrate to this one without change.
//  - one translator per locale, no module state: `createTranslator(catalogues, locale)`.

import { pluralCategory } from "./intl";
import type { Locale } from "./locales";

/** A catalogue: every key, each with its text. */
export type Catalogue<K extends string = string> = Readonly<Record<K, string>>;

export type Vars = Readonly<Record<string, unknown>>;

export const PLURAL_CATEGORIES = ["zero", "one", "two", "few", "many", "other"] as const;
type PluralSuffix = (typeof PLURAL_CATEGORIES)[number];

/** The key as the caller writes it: `"confirmations.one"` and `".other"` are written `"confirmations"`. */
export type BaseKey<K extends string> = K extends `${infer B}.${PluralSuffix}` ? B | K : K;

/** Fill each {name} from `vars`; a placeholder with no value stays as written. */
export function interpolate(text: string, vars?: Vars): string {
  if (vars === undefined) return text;
  return text.replace(/\{(\w+)\}/g, (whole, name: string) => (Object.hasOwn(vars, name) ? String(vars[name]) : whole));
}

/** The {names} in a text. */
export function placeholders(text: string): string[] {
  return [...new Set([...text.matchAll(/\{(\w+)\}/g)].map((m) => m[1] as string))].sort();
}

export type Translate<K extends string> = (key: BaseKey<K>, vars?: Vars) => string;

/**
 * The translator of `locale` over `catalogues` (a catalogue per locale; any may be missing or partial and
 * English fills the gaps). A key found nowhere comes back as the key itself, which a completeness test
 * (completeness.ts) keeps from ever reaching a reader.
 */
export function createTranslator<K extends string>(
  catalogues: Readonly<Partial<Record<Locale, Readonly<Partial<Record<K, string>>>>>>,
  locale: Locale,
): Translate<K> {
  const mine = catalogues[locale] as Readonly<Record<string, string | undefined>> | undefined;
  const english = catalogues.en as Readonly<Record<string, string | undefined>> | undefined;
  const find = (key: string): string | undefined => mine?.[key] ?? english?.[key];
  return (key, vars) => {
    const count = vars?.count;
    let text: string | undefined;
    if (typeof count === "number") {
      // The variants of the language, then of English (a language with a missing variant reads better with
      // the English sentence than with a key), then the key as one text.
      const own = mine?.[`${key}.${pluralCategory(locale, count)}`] ?? mine?.[`${key}.other`];
      text = own ?? english?.[`${key}.${pluralCategory("en", count)}`] ?? english?.[`${key}.other`];
    }
    text ??= find(key);
    return interpolate(text ?? key, vars);
  };
}
