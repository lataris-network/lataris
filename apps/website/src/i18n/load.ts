// The running site loads one catalogue: the language of the page (English is always in the bundle, as the
// fallback). Each other language is its own chunk.
import type { Catalogue } from "./texts";
import type { Locale } from "./paths";

const LOADERS: Readonly<Record<Exclude<Locale, "en">, () => Promise<Catalogue>>> = {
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

/** The catalogue of `locale`, or English's own if it cannot be loaded (the page then reads in English, never
 * as keys). */
export async function loadCatalogue(locale: Locale): Promise<Catalogue | undefined> {
  if (locale === "en") return undefined;
  try {
    return await LOADERS[locale]();
  } catch {
    return undefined;
  }
}
