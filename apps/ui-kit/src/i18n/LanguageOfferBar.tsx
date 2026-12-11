import { Icon } from "../components";
import { isLocale, LOCALE_INFO, type Locale } from "./locales";
import { MESSAGES } from "./messages";
import { rememberLocale } from "./storage";

/**
 * "This page is also available in your language": one line in the offered language (its `lang`, `dir` and
 * script face), the language's own name as a button, and × beside it.
 *
 * Both answers remember the choice, so the offer never returns: the name remembers the offered language
 * and calls `onChoose` with it (the app switches, or opens the same page in it); × remembers the language
 * the page is in now and calls `onChoose` with that. A link is never rewritten for the reader: the offer is
 * a question, not a move. Show it only for `suggestedLocale(...)` (detect.ts), which already knows there is
 * nothing to offer to somebody who has chosen.
 */
export function LanguageOfferBar({
  suggested,
  current,
  onChoose,
}: {
  suggested: Locale;
  current: Locale;
  onChoose: (locale: Locale) => void;
}) {
  if (!isLocale(suggested) || suggested === current) return null;
  const info = LOCALE_INFO[suggested];
  const m = MESSAGES[suggested];
  const choose = (locale: Locale) => {
    rememberLocale(locale);
    onChoose(locale);
  };
  return (
    <aside className="lang-offer no-print" lang={suggested} dir={info.dir} style={{ fontFamily: info.font }} aria-label={m["offer.text"]} data-language-offer={suggested}>
      <div className="lang-offer-inner">
        <p className="lang-offer-text">{m["offer.text"]}</p>
        <button type="button" className="button-secondary lang-offer-yes" onClick={() => choose(suggested)}>
          {info.endonym}
        </button>
        <button type="button" className="button-quiet lang-offer-close" aria-label={m["offer.close"]} title={m["offer.close"]} onClick={() => choose(current)}>
          <Icon name="close" size={18} />
        </button>
      </div>
    </aside>
  );
}
