// The translation helper: t("key") is the text of `key` in the current language, English by
// default (see docs/WALLET.md and docs/DESKTOP.md, "Translations"). Placeholders in the text are
// written {name} and filled from `vars`; a value is turned into text as a template literal would.
import { en, type MessageKey } from "./en";

export type { MessageKey };

/** A translation: every key of the English catalogue, each with its own text. */
export type Catalogue = { readonly [K in MessageKey]: string };

/** The languages there are, by code. Add one here after adding its catalogue file. */
export const catalogues: Readonly<Record<string, Catalogue>> = { en };

let current: Catalogue = en;

/**
 * Use the catalogue of `code` (`"en"` if there is none). Call it before the first render: text
 * that modules compute when they load stays in the language they loaded with.
 */
export function setLanguage(code: string): void {
  current = catalogues[code] ?? en;
}

/** The text of `key`, with each {name} replaced by `vars[name]`. */
export function t(key: MessageKey, vars?: Readonly<Record<string, unknown>>): string {
  const text = current[key];
  if (vars === undefined) return text;
  return text.replace(/\{(\w+)\}/g, (whole, name: string) =>
    Object.hasOwn(vars, name) ? String(vars[name]) : whole,
  );
}
