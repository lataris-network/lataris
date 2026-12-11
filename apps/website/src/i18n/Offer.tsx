// The language offer and the language menu of the site, on the kit's core (apps/ui-kit/src/i18n): the offer
// follows OPALEVI's rules (detect.ts): only for a visitor with no stored choice; the browser's languages
// first, then the region hint, and only when the browser named nothing but English; one line in the offered
// language; its own name or × and the offer never returns; a link is never rewritten.
import {
  fetchRegionHint,
  LanguageMenu,
  LanguageOfferBar,
  type Locale,
  needsRegionHint,
  readStoredLocale,
  suggestedLocale,
} from "@ltr/ui-kit";
import { useEffect, useState } from "react";
import { useLocation } from "react-router";
import { TESTNET_SERVICES } from "../links";
import { localePath, splitLocale } from "./paths";
import { useI18n } from "./use";

/** Where the region hint is asked: the explorer's `/api/region`, which allows this site (CORS). */
export const REGION_URL = new URL("api/region", TESTNET_SERVICES.explorer).href;

/** The address of the page the reader is on, in `locale`: the same page, its hash and query kept. */
export function addressIn(locale: Locale, base: string, pathname: string, search: string, hash: string): string {
  const b = base.replace(/\/+$/, "");
  const rest = pathname.startsWith(b) ? pathname.slice(b.length) || "/" : pathname;
  const { path } = splitLocale(rest);
  const target = `${b}${localePath(locale, path)}`;
  return `${target === "" ? "/" : target}${search}${hash}`;
}

/** Opens the page the reader is on in another language: a full page load of that language's own file. */
export function useSwitchLanguage(): (locale: Locale) => void {
  return (locale) => {
    const { pathname, search, hash } = window.location;
    window.location.assign(addressIn(locale, import.meta.env.BASE_URL, pathname, search, hash));
  };
}

export function SiteLanguageMenu({ compact = false }: { compact?: boolean }) {
  const open = useSwitchLanguage();
  return <LanguageMenu compact={compact} onChange={open} />;
}

/** The offer, above the page. Nothing for a visitor who has chosen, or whose signals say nothing else. */
export function SiteLanguageOffer() {
  const { locale } = useI18n();
  useLocation(); // the offer belongs to the page: it is asked again on a new page only if still unanswered
  const open = useSwitchLanguage();
  const [suggested, setSuggested] = useState<Locale | null>(null);
  useEffect(() => {
    let cancelled = false;
    const languages = typeof navigator === "undefined" ? [] : [...(navigator.languages ?? [navigator.language])];
    const stored = readStoredLocale();
    const decide = (country: string | null) => {
      if (!cancelled) setSuggested(suggestedLocale({ current: locale, stored, languages, country }));
    };
    decide(null);
    // The region hint only when the browser's languages named nothing but English, and never for a visitor
    // who has chosen: nothing is asked of the explorer otherwise.
    if (stored === null && needsRegionHint(languages)) void fetchRegionHint({ url: REGION_URL }).then(decide);
    return () => {
      cancelled = true;
    };
  }, [locale]);
  if (suggested === null) return null;
  return <LanguageOfferBar suggested={suggested} current={locale} onChoose={(chosen) => (chosen === locale ? setSuggested(null) : open(chosen))} />;
}
