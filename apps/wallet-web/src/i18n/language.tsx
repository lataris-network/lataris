// The wallet's language: the reader's stored choice, else the browser's language, else English; the catalogue is
// loaded before the first render and a change of language is a reload (text that modules compute when they load
// stays in the language they loaded with). The menu (Settings and the header) and the offer bar are the kit's.
import {
  applyDocumentLocale,
  DEFAULT_LOCALE,
  detectedLocale,
  fetchRegionHint,
  LanguageMenu,
  LanguageOfferBar,
  type Locale,
  LocaleProvider,
  needsRegionHint,
  readStoredLocale,
  rememberLocale,
  suggestedLocale,
  useLocale,
} from "@ltr/ui-kit";
import { type ReactNode, useEffect, useState } from "react";
import { loadLanguage, setLanguage } from "./t";

/** Where the region hint is asked: this origin's own `/api/region` (the wallet's site passes it on, no CORS). */
const REGION_URL = "/api/region";

function browserLanguages(): string[] {
  return typeof navigator === "undefined" ? [] : [...(navigator.languages ?? [navigator.language])];
}

/**
 * The language of this visit: the stored choice. Without one the browser wallet starts in English and offers the
 * browser's language (the offer bar), as every Lataris site does; the desktop app has no offer, so it takes the
 * browser's language (English if the wallet has none).
 */
export function chosenLocale(offers: boolean): Locale {
  return readStoredLocale() ?? (offers ? DEFAULT_LOCALE : (detectedLocale({ languages: browserLanguages(), country: null }) ?? DEFAULT_LOCALE));
}

/** Load the catalogue of the visit's language, use it and put it on the document. Await before the first render. */
export async function startLanguage(offers: boolean): Promise<Locale> {
  const locale = chosenLocale(offers);
  await loadLanguage(locale);
  setLanguage(locale);
  applyDocumentLocale(locale);
  return locale;
}

/** Makes `locale` the reader's choice and reloads the page in it. */
export function switchLanguage(locale: Locale): void {
  rememberLocale(locale);
  window.location.reload();
}

export function LanguageProvider({ initial, children }: { initial: Locale; children: ReactNode }) {
  return <LocaleProvider initial={initial}>{children}</LocaleProvider>;
}

/** The language menu: a native select; a change reloads the wallet in that language. */
export function WalletLanguageMenu({ compact = false }: { compact?: boolean }) {
  return <LanguageMenu compact={compact} onChange={switchLanguage} />;
}

/**
 * The offer bar, above the page: nothing for a reader who has chosen. The browser's languages first; the region
 * hint only when the browser named nothing but English.
 */
export function WalletLanguageOffer() {
  const { locale } = useLocale();
  const [suggested, setSuggested] = useState<Locale | null>(null);
  useEffect(() => {
    let cancelled = false;
    const languages = browserLanguages();
    const stored = readStoredLocale();
    const decide = (country: string | null) => {
      if (!cancelled) setSuggested(suggestedLocale({ current: locale, stored, languages, country }));
    };
    decide(null);
    if (stored === null && needsRegionHint(languages)) void fetchRegionHint({ url: REGION_URL }).then(decide);
    return () => {
      cancelled = true;
    };
  }, [locale]);
  if (suggested === null) return null;
  return <LanguageOfferBar suggested={suggested} current={locale} onChoose={(chosen) => (chosen === locale ? setSuggested(null) : switchLanguage(chosen))} />;
}
