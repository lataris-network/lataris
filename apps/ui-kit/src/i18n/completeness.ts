// The completeness check for catalogues, for tests: every key in every language, the same {placeholders},
// no empty text, the brand names untouched, no English left behind. It returns the problems as text, so a
// test reads `expect(checkCatalogues(...)).toEqual([])` and a failure names the language, key and fault.
//
//   const problems = checkCatalogues({ en, es, "pt-BR": ptBR, … });

import { pluralCategories } from "./intl";
import { BRAND_NAMES, LOCALES, type Locale } from "./locales";
import { type Catalogue, PLURAL_CATEGORIES, placeholders } from "./t";

export interface CheckOptions {
  /** Keys whose text may equal the English text (a code, a unit, a word the languages share). */
  allowSame?: readonly string[];
  /** Locales that must be present; default: all thirteen. */
  locales?: readonly Locale[];
}

const SCRIPT: Partial<Record<Locale, RegExp>> = {
  ru: /\p{Script=Cyrillic}/u,
  ar: /\p{Script=Arabic}/u,
  ja: /[\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Han}]/u,
  ko: /\p{Script=Hangul}/u,
  "zh-CN": /\p{Script=Han}/u,
};

const SUFFIX = new RegExp(`\\.(${PLURAL_CATEGORIES.join("|")})$`);
/**
 * Every category the language's plural rules can return, so a counted text has every form it can be asked for.
 * `many` in Spanish, French, Italian and Portuguese is the form for millions ("1 000 000 de bloques"): rare, but a
 * block count or a hash count reaches it, so it is written too.
 */
const requiredCategories = (locale: Locale) => pluralCategories(locale);
const baseOf = (key: string) => key.replace(SUFFIX, "");
const isVariant = (key: string) => SUFFIX.test(key);

/** A brand name inside a word, or with a declension ending ("Lataris'in", "LTRs"): not left as written. */
function brandMangled(text: string, brand: string): boolean {
  const re = new RegExp(`(?<![\\p{L}\\p{N}])${brand}(?=[\\p{Ll}’'])|[\\p{L}]${brand}(?![\\p{L}])`, "gu");
  return re.test(text);
}

export function checkCatalogues(catalogues: Readonly<Partial<Record<Locale, Catalogue>>>, { allowSame = [], locales = LOCALES }: CheckOptions = {}): string[] {
  const problems: string[] = [];
  const en = catalogues.en;
  if (!en) return ["en: no English catalogue"];
  const enKeys = Object.keys(en);
  const enBases = [...new Set(enKeys.map(baseOf))];

  for (const locale of locales) {
    const cat = catalogues[locale];
    if (!cat) {
      problems.push(`${locale}: no catalogue`);
      continue;
    }
    const keys = Object.keys(cat);
    const need = new Set<string>();
    for (const base of enBases) {
      const variants = enKeys.filter((k) => isVariant(k) && baseOf(k) === base);
      if (variants.length === 0) need.add(base);
      else for (const c of requiredCategories(locale)) need.add(`${base}.${c}`);
    }
    for (const k of need) if (!(k in cat)) problems.push(`${locale}: missing key ${k}`);
    for (const k of keys) if (!need.has(k)) problems.push(`${locale}: extra key ${k}`);

    for (const key of keys) {
      const text = cat[key];
      if (typeof text !== "string" || text.trim() === "") {
        problems.push(`${locale}: ${key} is empty`);
        continue;
      }
      // The English text of the same thing: the key itself, or the variant's base in its `other` form.
      const source = en[key] ?? en[`${baseOf(key)}.other`];
      if (source === undefined) continue;
      const wantNames = placeholders(source);
      const gotNames = placeholders(text);
      const category = key.match(SUFFIX)?.[1];
      const mayDropCount = category === "zero" || category === "one" || category === "two";
      const expected = mayDropCount ? wantNames.filter((n) => n !== "count") : wantNames;
      const missing = expected.filter((n) => !gotNames.includes(n));
      const extra = gotNames.filter((n) => !wantNames.includes(n));
      if (missing.length > 0 || extra.length > 0) {
        problems.push(`${locale}: ${key} placeholders {${gotNames.join(",")}} differ from English {${wantNames.join(",")}}`);
      }
      for (const brand of BRAND_NAMES) {
        if (source.includes(brand) && !text.includes(brand)) problems.push(`${locale}: ${key} lost the name ${brand}`);
        if (brandMangled(text, brand)) problems.push(`${locale}: ${key} changes the name ${brand} (ending or joined word)`);
      }
      if (/^\s/.test(source) !== /^\s/.test(text) || /\s$/.test(source) !== /\s$/.test(text)) {
        problems.push(`${locale}: ${key} leading or trailing space differs from English`);
      }
      if (locale !== "en") {
        const letters = source.replace(/\{\w+\}/g, "").replace(new RegExp(BRAND_NAMES.join("|"), "g"), "");
        const wordy = /\p{L}{2}/u.test(letters);
        if (wordy && text === source && !allowSame.includes(key) && !allowSame.includes(baseOf(key))) {
          problems.push(`${locale}: ${key} is still the English text`);
        }
        const script = SCRIPT[locale];
        if (script && wordy && !allowSame.includes(key) && !script.test(text)) problems.push(`${locale}: ${key} has no ${locale} script in it`);
      }
    }
  }
  return problems;
}
