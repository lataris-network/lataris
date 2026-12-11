// The current language of a page, held in one place: the provider keeps `<html lang dir>` in step with it
// and remembers the reader's choice; `useLocale()` gives it to any component.

import { createContext, type ReactNode, useCallback, useContext, useEffect, useMemo, useState } from "react";
import { type Locale, localeDir } from "./locales";
import { rememberLocale } from "./storage";

interface LocaleState {
  locale: Locale;
  /** Switch language. By default the choice is remembered (`remember: false` for a change that is not the reader's own). */
  setLocale: (locale: Locale, options?: { remember?: boolean }) => void;
}

const LocaleContext = createContext<LocaleState>({ locale: "en", setLocale: () => {} });

/** Put the language on the document: `lang` for screen readers and hyphenation, `dir` for layout. */
export function applyDocumentLocale(locale: Locale, doc: Document = document): void {
  doc.documentElement.lang = locale;
  doc.documentElement.dir = localeDir(locale);
}

export function LocaleProvider({ initial, children }: { initial: Locale; children: ReactNode }) {
  const [locale, set] = useState<Locale>(initial);
  const setLocale = useCallback((next: Locale, { remember = true }: { remember?: boolean } = {}) => {
    if (remember) rememberLocale(next);
    set(next);
  }, []);
  useEffect(() => applyDocumentLocale(locale), [locale]);
  const value = useMemo(() => ({ locale, setLocale }), [locale, setLocale]);
  return <LocaleContext.Provider value={value}>{children}</LocaleContext.Provider>;
}

export function useLocale(): LocaleState {
  return useContext(LocaleContext);
}
