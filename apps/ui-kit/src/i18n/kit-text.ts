// What the kit's own components say, in the current language: read from the nearest <LocaleProvider>
// (English without one). Only words the components write themselves live here; a label an app passes in
// stays the app's.

import { useLocale } from "./locale";
import { LOCALE_INFO, type Locale } from "./locales";
import { type KitKey, MESSAGES } from "./messages";

export function useKitText(): (key: KitKey) => string {
  const { locale } = useLocale();
  return (key) => MESSAGES[locale][key];
}

/** The decimal mark of the current language, for components that draw an amount. */
export function useDecimalMark(): "." | "," {
  return LOCALE_INFO[useLocale().locale].decimal;
}

/** A network's name as people know it, in the language: Testnet for the identifier `devnet`; other names as written. */
export function networkLabelL(locale: Locale, network: string): string {
  switch (network) {
    case "main":
    case "mainnet":
      return "Main";
    case "devnet":
    case "testnet":
      return MESSAGES[locale]["net.testnet"];
    case "regtest":
      return MESSAGES[locale]["net.regtest"];
    default:
      return network.charAt(0).toUpperCase() + network.slice(1);
  }
}
