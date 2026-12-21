// Sheets typed in, one at a time: "Sheet 1", then "Sheet 2 of 2" once the first has said how many the set needs.
// Used where sheets are checked (after a new wallet's sheets are written, and in Settings) and where a wallet is
// restored from them. The page that uses it says what to ask for a list of sheets (`run`) and what to do when the
// last one is accepted; this component holds the sheets in between and nothing else, drops them when it is left,
// and clears the field whenever a sheet was taken.
import { useAnnounce } from "@ltr/ui-kit";
import { type FormEvent, type ReactNode, useId, useState } from "react";
import { ApiError } from "../api";
import { reasonSentence } from "../errorreason";
import { t } from "../i18n/t";
import { type Answer, currentNumber, type Entry, hasWords, isLast, type SheetProblem, startEntry, submitSheet } from "../sheets";
import { SheetField, SheetsRead } from "./SheetParts";
import { errorText } from "./common";

/** A failure of the service that names a reason, as the sheet's problem; any other failure is thrown on. */
export function problemOf(e: unknown): SheetProblem | null {
  if (e instanceof ApiError && e.reason !== null) return { reason: e.reason, data: { ...(e.data ?? {}) } };
  return null;
}

/** What a problem says, in the reader's language (the service's own words for a reason this wallet does not know). */
export function problemText(p: SheetProblem): string {
  // A browser session may handle sheets only while a new wallet's backup is being checked (R-11): after that the
  // sentence says where they can still be checked, not "use the desktop app" (the desktop app is such a session too).
  if (p.reason === "not_available_here") return t("sheets.checked_only_by_the_command_line");
  return reasonSentence(p.reason, p.data) ?? t("sheets.the_sheet_was_refused");
}

export function SheetsEntry({
  needed = null,
  run,
  onFinished,
  extra = null,
  canSubmit = true,
  lastLabel,
  fail = errorText,
  describedBy,
}: {
  /** How many sheets the set needs, where the screen knows it already (the check right after the sheets were made). */
  needed?: number | null;
  /** What the service (or the core) says about these sheets: null when every one is accepted. */
  run: (sheets: string[]) => Promise<Answer>;
  /** The last sheet was accepted. */
  onFinished: () => void | Promise<void>;
  /** Other fields of the same form (the wallet password), and whether they allow a submit. */
  extra?: ReactNode;
  canSubmit?: boolean;
  /** The button that takes the last sheet. */
  lastLabel: string;
  /** A failure that names no sheet (a wrong password, a lost connection) as a sentence. */
  fail?: (e: unknown) => string;
  describedBy?: string;
}) {
  const id = useId();
  const announce = useAnnounce();
  const [entry, setEntry] = useState<Entry>(() => startEntry(needed));
  const [text, setText] = useState("");
  const [message, setMessage] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const n = currentNumber(entry);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (busy || !hasWords(text) || !canSubmit) return;
    setBusy(true);
    setMessage(null);
    try {
      const step = await submitSheet(entry, text, run);
      if (step.kind === "more") {
        setEntry(step.entry);
        setText("");
        announce(t("sheets.sheet_n_was_read", { n }));
      } else if (step.kind === "done") {
        setText("");
        setEntry(startEntry(needed));
        await onFinished();
      } else if (step.kind === "mismatch") {
        setText("");
        setEntry(startEntry(needed));
        setMessage(t("sheets.sheets_do_not_match"));
      } else {
        setMessage(problemText(step.problem));
      }
    } catch (err) {
      setMessage(fail(err));
    } finally {
      setBusy(false);
    }
  };
  const again = () => {
    setEntry(startEntry(needed));
    setText("");
    setMessage(null);
  };
  return (
    <form className="form sheets-entry" onSubmit={(e) => void submit(e)} noValidate aria-describedby={describedBy}>
      <SheetsRead count={entry.given.length} />
      <SheetField id={`${id}-sheet`} n={n} total={entry.needed} value={text} onChange={setText} error={message} />
      {extra}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={busy || !hasWords(text) || !canSubmit} aria-busy={busy || undefined}>
          {isLast(entry) ? lastLabel : t("sheets.add_this_sheet")}
        </button>
        {entry.given.length > 0 && (
          <button type="button" className="button-quiet" onClick={again}>
            {t("sheets.start_again")}
          </button>
        )}
      </div>
    </form>
  );
}
