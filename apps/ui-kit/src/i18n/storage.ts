import { isLocale, type Locale } from "./locales";

/** Where the reader's choice is kept in the browser. */
export const LOCALE_KEY = "ltr-locale";

type Reader = Pick<Storage, "getItem">;
type Writer = Pick<Storage, "setItem">;

function defaultStorage(): Storage | undefined {
  try {
    return globalThis.localStorage;
  } catch {
    return undefined; // reading `localStorage` itself throws where storage is blocked
  }
}

/** The stored choice, or null for none, for a value that is no longer a locale, or for blocked storage. */
export function readStoredLocale(storage: Reader | undefined = defaultStorage()): Locale | null {
  try {
    const value = storage?.getItem(LOCALE_KEY) ?? null;
    return isLocale(value) ? value : null;
  } catch {
    return null;
  }
}

/** Remember the reader's choice (also what × on the offer means: "keep this language"). */
export function rememberLocale(locale: Locale, storage: Writer | undefined = defaultStorage()): void {
  try {
    storage?.setItem(LOCALE_KEY, locale);
  } catch {
    // Storage may be unavailable: the choice then lasts for the page only.
  }
}
