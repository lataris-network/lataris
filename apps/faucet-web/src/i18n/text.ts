// What the faucet says, in one language: `textsFor(locale)` gives the translator and the few formatting
// helpers a sentence needs, so a sentence is composed in one place and a language's own word order,
// plurals, units and numerals come from its catalogue and `Intl`, never from English fragments.
import { createTranslator, formatCoinsL, formatCountL, formatNumberL, type Locale, LOCALE_INFO, localeDir, networkLabelL, type Translate } from "@ltr/ui-kit";
import { CATALOGUES } from "./index";

export interface Texts {
  locale: Locale;
  t: Translate<string>;
  /** Coins as the language writes them, without the ticker. */
  coins: (units: number | bigint) => string;
  /** Coins with the ticker, which is never translated: `1,5 LTR`. */
  ltr: (units: number | bigint) => string;
  /** A whole number with the design's gap between groups: `1 186`. */
  count: (n: number) => string;
  /** `3 h 20 min`, `45 s`: a wait in the language's short units. */
  wait: (seconds: number) => string;
  /** `n hashes`, in the language's plural. */
  hashes: (n: number) => string;
  /** The hash rate with an SI prefix and three significant figures: `18,6 MH/s`. */
  hashrate: (perSecond: number) => string;
  /** A network as a noun in a sentence: "testnet", "the main network". */
  network: (network: string) => string;
  /** Text kept left to right inside a right-to-left sentence (an address, a hash, a prefix, a name). */
  iso: (text: string) => string;
}

const cache = new Map<Locale, Texts>();
const SI = ["", "k", "M", "G", "T", "P", "E"];

export function textsFor(locale: Locale): Texts {
  const hit = cache.get(locale);
  if (hit) return hit;
  const t = createTranslator(CATALOGUES, locale) as Translate<string>;
  const rtl = localeDir(locale) === "rtl";
  const count = (n: number) => formatCountL(locale, Math.round(n));
  const texts: Texts = {
    locale,
    t,
    coins: (units) => formatCoinsL(locale, units),
    ltr: (units) => `${formatCoinsL(locale, units)}\u00a0LTR`,
    count,
    wait: (seconds) => {
      const s = Math.max(0, Math.round(seconds));
      if (s < 60) return t("wait.s", { n: count(s) });
      const m = Math.ceil(s / 60);
      if (m < 60) return t("wait.min", { n: count(m) });
      const h = Math.floor(m / 60);
      const rest = m % 60;
      const hours = t("wait.h", { n: count(h) });
      return rest ? t("wait.h_min", { h: hours, min: t("wait.min", { n: count(rest) }) }) : hours;
    },
    hashes: (n) => t("hashes", { count: Math.round(n), n: count(n) }),
    hashrate: (perSecond) => {
      if (!Number.isFinite(perSecond) || perSecond <= 0) return "0\u00a0H/s";
      let i = 0;
      let v = perSecond;
      while (v >= 1000 && i < SI.length - 1) {
        v /= 1000;
        i += 1;
      }
      if (Number(v.toPrecision(3)) >= 1000 && i < SI.length - 1) {
        v /= 1000;
        i += 1;
      }
      const text = i === 0 && v < 1 ? formatNumberL(locale, v, { maximumSignificantDigits: 3 }) : formatNumberL(locale, v, { minimumSignificantDigits: 3, maximumSignificantDigits: 3 });
      return `${text}\u00a0${SI[i]}H/s`;
    },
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
