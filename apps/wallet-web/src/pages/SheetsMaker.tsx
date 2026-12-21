// "Split the backup into sheets": an optional second way to back up a new wallet, shown beside the 24 words while
// the words are being written and before they are checked. The person chooses how many sheets and how many restore
// (2 of 3 to begin with); the sheets are then shown one at a time, each to be written on its own paper, with a print
// view of that sheet. The 24 words remain a valid backup. The wallet makes the sheets (`make`: the service's
// `splitrecoverywords`, or the browser wallet's core); this screen holds them only while they are shown and drops them
// as soon as the last is written, when the page is left, and (`dropOnHide`) when the tab is hidden.
import { type ReactNode, useEffect, useRef, useState } from "react";
import { t } from "../i18n/t";
import { DEFAULT_COUNT, DEFAULT_THRESHOLD } from "../sheets";
import { PrintedSheet, SheetChoice } from "./SheetParts";

/** What the chosen sheets were, once they are written: no words. */
export interface MadeSheets {
  threshold: number;
  count: number;
}

/** What `make` brings: the sheets, each as a string of words, and whether a recovery passphrase was set (null: not yet known). */
export interface NewSheets {
  sheets: string[];
  passphrase: boolean | null;
}

export function SheetsMaker({
  make,
  fail,
  network,
  address,
  replacing,
  dropOnHide = false,
  onDone,
  onBack,
}: {
  make: (threshold: number, count: number) => Promise<NewSheets>;
  /** A failure of `make` as a sentence. */
  fail: (e: unknown) => string;
  network: string;
  /** The wallet's first address for the printed sheet, where it is known. */
  address: string | null;
  /** Sheets were made before: a new set does not combine with them. */
  replacing: boolean;
  /** The sheets cannot be shown again (a new set is made each time): drop them when the tab is hidden. */
  dropOnHide?: boolean;
  /** Every sheet written: the check comes next. */
  onDone: (made: MadeSheets) => void;
  onBack: () => void;
}) {
  const [choice, setChoice] = useState({ count: DEFAULT_COUNT, threshold: DEFAULT_THRESHOLD });
  const [shown, setShown] = useState<{ sheets: string[][]; passphrase: boolean | null } | null>(null);
  const [index, setIndex] = useState(0);
  const [written, setWritten] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [hidden, setHidden] = useState(false);
  const head = useRef<HTMLDivElement>(null);

  // The sheets leave memory with the screen, and (where they cannot be shown again) with the tab.
  const showing = shown !== null;
  useEffect(() => {
    if (!showing || !dropOnHide) return;
    const drop = () => {
      setShown(null);
      setIndex(0);
      setWritten(false);
      setHidden(true);
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") drop();
    };
    window.addEventListener("pagehide", drop);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("pagehide", drop);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [showing, dropOnHide]);
  useEffect(() => {
    if (showing) head.current?.focus();
  }, [showing, index]);

  const start = async () => {
    setBusy(true);
    setError(null);
    setHidden(false);
    try {
      const r = await make(choice.threshold, choice.count);
      setShown({ sheets: r.sheets.map((s) => s.split(" ")), passphrase: r.passphrase });
      setIndex(0);
      setWritten(false);
    } catch (e) {
      setError(fail(e));
    } finally {
      setBusy(false);
    }
  };

  if (shown) {
    const total = shown.sheets.length;
    const words = shown.sheets[index] ?? [];
    const last = index + 1 >= total;
    const next = () => {
      if (last) {
        const made = { threshold: choice.threshold, count: total };
        setShown(null);
        onDone(made);
        return;
      }
      setIndex(index + 1);
      setWritten(false);
    };
    return (
      <div className="stack-s sheets-maker">
        <div ref={head} tabIndex={-1} className="stack-s sheet-focus">
          <p className="lead-in no-print">{t("sheets.write_this_sheet_on_its_own_paper")}</p>
          <PrintedSheet
            n={index + 1}
            total={total}
            threshold={choice.threshold}
            words={words}
            network={network}
            address={address}
            passphrase={shown.passphrase === true}
          />
        </div>
        <div className="no-print stack-s">
          <label className="check written">
            <input type="checkbox" checked={written} onChange={(e) => setWritten(e.target.checked)} />
            <span>{t("sheets.i_have_written_every_word_of_this_sheet")}</span>
          </label>
          <div className="actions">
            <button type="button" className="button-secondary" onClick={() => window.print()}>
              {t("sheets.print_this_sheet")}
            </button>
            <button type="button" className="key-tag" disabled={!written} onClick={next}>
              {last ? t("sheets.check_the_sheets") : t("sheets.next_sheet")}
            </button>
          </div>
        </div>
      </div>
    );
  }
  const notice = (body: ReactNode) => <div className="notice notice-warn">{body}</div>;
  return (
    <div className="stack-s sheets-maker">
      <h2 className="sheets-heading">
        {t("sheets.split_the_backup_into_sheets")}
      </h2>
      <p>{t("sheets.optional_the_24_words_stay_valid")}</p>
      <SheetChoice count={choice.count} threshold={choice.threshold} onChange={setChoice} />
      <p>{t("sheets.either_the_words_or_sheets_restore", { threshold: choice.threshold, count: choice.count })}</p>
      {notice(<p>{t("sheets.passphrase_never_on_a_sheet")}</p>)}
      {replacing && notice(<p>{t("sheets.a_new_set_does_not_combine_with_earlier_sheets")}</p>)}
      {hidden && notice(<p>{t("sheets.the_sheets_were_hidden")}</p>)}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button type="button" className="key-tag" disabled={busy} aria-busy={busy || undefined} onClick={() => void start()}>
          {t("sheets.make_the_sheets")}
        </button>
        <button type="button" className="button-quiet" onClick={onBack}>
          {t("sheets.back_to_the_24_words")}
        </button>
      </div>
    </div>
  );
}
