// What the pay page says, in one language: `textsFor(locale)` gives the translator and the few formatting
// helpers a sentence needs. Amounts and digits come from the kit (Latin digits, the language's decimal mark).
import { createTranslator, formatCoinsL, type Locale, localeDir, networkLabelL, type Translate } from "@ltr/ui-kit";
import { CATALOGUES } from "./index";

export interface Texts {
  locale: Locale;
  t: Translate<string>;
  /** Coins with the ticker, which is never translated: `1,5 LTR`. */
  ltr: (units: number | bigint) => string;
  /** A network as a noun in a sentence: "testnet", "the main network". */
  network: (network: string) => string;
  /** Text kept left to right inside a right-to-left sentence (an amount, a name). */
  iso: (text: string) => string;
}

const cache = new Map<Locale, Texts>();

export function textsFor(locale: Locale): Texts {
  const hit = cache.get(locale);
  if (hit) return hit;
  const t = createTranslator(CATALOGUES, locale) as Translate<string>;
  const rtl = localeDir(locale) === "rtl";
  const texts: Texts = {
    locale,
    t,
    ltr: (units) => `${formatCoinsL(locale, units)}\u00a0LTR`,
    network: (network) => {
      switch (network) {
        case "main":
        case "mainnet":
          return t("net.main");
        case "devnet":
        case "testnet":
          return t("net.testnet");
        case "regtest":
          return t("net.regtest");
        default:
          return networkLabelL(locale, network);
      }
    },
    iso: (text) => (rtl ? `⁦${text}⁩` : text),
  };
  cache.set(locale, texts);
  return texts;
}
