// The translation helper: t("key") is the text of `key` in the current language, English by
// default (see docs/WALLET.md and docs/DESKTOP.md, "Translations"). Placeholders in the text are
// written {name} and filled from `vars`; a value is turned into text as a template literal would.
import { isolateLtrValue, isolateNumbers, localeDir, isLocale } from "@ltr/ui-kit";
import { en, type MessageKey } from "./en";

export type { MessageKey };

/** A translation: every key of the English catalogue, each with its own text. */
export type Catalogue = { readonly [K in MessageKey]: string };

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
  rtl = isLocale(code) && localeDir(code) === "rtl" && catalogues[code] !== undefined;
}

/** The text of `key`, with each {name} replaced by `vars[name]`. */
export function t(key: MessageKey, vars?: Readonly<Record<string, unknown>>): string {
  const text = current[key];
  if (vars === undefined) return rtl ? isolateNumbers(text) : text;
  const filled = text.replace(/\{(\w+)\}/g, (whole, name: string) =>
    Object.hasOwn(vars, name) ? (rtl ? isolateLtrValue(String(vars[name])) : String(vars[name])) : whole,
  );
  return rtl ? isolateNumbers(filled) : filled;
}
