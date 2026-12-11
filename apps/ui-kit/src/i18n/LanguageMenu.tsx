import { useId } from "react";
import { useLocale } from "./locale";
import { isLocale, LOCALE_INFO, LOCALES, type Locale } from "./locales";
import { MESSAGES } from "./messages";

/**
 * The language menu: a native select (it works with every keyboard, screen reader and right-to-left
 * layout) listing the languages by their own names, each option marked with its own `lang`. The choice is
 * remembered. The visible label is the word "Language" in the current language; it is hidden on narrow
 * bars with `compact`, and stays the control's accessible name.
 */
export function LanguageMenu({ compact = false, onChange }: { compact?: boolean; onChange?: (locale: Locale) => void }) {
  const { locale, setLocale } = useLocale();
  const id = useId();
  const label = MESSAGES[locale]["menu.label"];
  return (
    <div className="lang-menu">
      <label htmlFor={id} className={compact ? "visually-hidden" : "lang-menu-label"}>
        {label}
      </label>
      <select
        id={id}
        value={locale}
        onChange={(e) => {
          const next = e.target.value;
          if (!isLocale(next)) return;
          setLocale(next);
          onChange?.(next);
        }}
      >
        {LOCALES.map((l) => (
          <option key={l} value={l} lang={l} dir={LOCALE_INFO[l].dir}>
            {LOCALE_INFO[l].endonym}
          </option>
        ))}
      </select>
    </div>
  );
}
