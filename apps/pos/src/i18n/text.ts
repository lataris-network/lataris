// What the point of sale says, in one language: `textsFor(locale)` gives the translator and the few
// formatting helpers a sentence needs, so a sentence is composed in one place and a language's own word
// order, plurals, units and numerals come from its catalogue and `Intl`, never from English fragments.
import { BLOCK_SECONDS, type Meter, type MeterStep, type Network } from "@ltr/sdk";
import { createTranslator, formatCoinsL, formatUnitL, type Locale, LOCALE_INFO, networkLabelL, type Translate } from "@ltr/ui-kit";
import { CATALOGUES } from "./index";

export interface Texts {
  locale: Locale;
  t: Translate<string>;
  /** The decimal mark of the language. */
  decimal: "." | ",";
  /** Coins as the language writes them, without the ticker: `1,5`. */
  coins: (units: bigint) => string;
  /** Coins with the ticker, which is never translated: `1,5 LTR`. */
  ltr: (units: bigint) => string;
  /** `2 confirmations`, in the language's plural. */
  confirmations: (n: number) => string;
  /** `about 9 min`: the time the network takes on average to add `blocks` blocks. */
  about: (blocks: number, network: Network) => string;
  /** The network's name as people know it. */
  network: (network: string) => string;
  /** Sentences joined as the language writes them (no space between sentences in Chinese and Japanese). */
  sentences: (...parts: (string | null | false | undefined)[]) => string;
}

const cache = new Map<Locale, Texts>();

export function textsFor(locale: Locale): Texts {
  const hit = cache.get(locale);
  if (hit) return hit;
  const t = createTranslator(CATALOGUES, locale) as Translate<string>;
  const joiner = locale === "zh-CN" || locale === "ja" ? "" : " ";
  const texts: Texts = {
    locale,
    t,
    decimal: LOCALE_INFO[locale].decimal,
    coins: (units) => formatCoinsL(locale, units),
    ltr: (units) => `${formatCoinsL(locale, units)} LTR`,
    confirmations: (n) => t("confirmations", { count: n }),
    about: (blocks, network) => {
      const seconds = blocks * BLOCK_SECONDS[network];
      let time: string;
      if (seconds < 90) time = formatUnitL(locale, seconds, "second");
      else {
        const minutes = Math.round(seconds / 60);
        time = minutes < 60 ? formatUnitL(locale, minutes, "minute") : formatUnitL(locale, Math.round(minutes / 60), "hour");
      }
      return t("meter.about", { time });
    },
    network: (network) => networkLabelL(locale, network),
    sentences: (...parts) => parts.filter((p): p is string => typeof p === "string" && p !== "").join(joiner),
  };
  cache.set(locale, texts);
  return texts;
}

/** A step's name: "Small payments", "Large amounts"; steps that need the same confirmations on this network
 * are one line, named from them all. */
export function stepName(x: Texts, stages: MeterStep["stages"]): string {
  const key = stages.join("_");
  switch (key) {
    case "small":
      return x.t("steps.small");
    case "everyday":
      return x.t("steps.everyday");
    case "large":
      return x.t("steps.large");
    case "small_everyday":
      return x.t("steps.small_everyday");
    case "everyday_large":
      return x.t("steps.everyday_large");
    default:
      return x.t("steps.all");
  }
}

/** One sentence on where a payment stands on the confirmation meter (ADR 0011), never "final". */
export function meterSummary(x: Texts, meter: Meter, confirmations: number, network: Network): string {
  const togo = (target: number) =>
    x.t("meter.togo", { confirmations: x.confirmations(target - confirmations), about: x.about(target - confirmations, network) });
  switch (meter.stage) {
    case "seen":
      return confirmations === 0
        ? x.t("meter.seen_none", { confirmations: x.confirmations(meter.small), about: x.about(meter.small, network) })
        : x.t("meter.seen", { togo: togo(meter.small) });
    case "small":
      return x.t("meter.small", { togo: togo(meter.everyday) });
    case "everyday":
      return x.t("meter.everyday", { togo: togo(meter.large) });
    case "large":
      return x.t("meter.large");
  }
}
