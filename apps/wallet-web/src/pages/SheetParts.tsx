// The parts of the split-recovery-words screens that both wallets share (the service-backed web wallet, which the
// desktop and Android apps show, and the browser wallet): the choice of how many sheets, a sheet as a card (on the
// screen and on paper), and the field one sheet is typed into. No request is made here: the pages around these bring
// the sheets and take the answers. See docs/WALLET.md, "Split recovery words".
import { Field, Hash, Ledger, Logo, networkName, secretInput, Status } from "@ltr/ui-kit";
import { useId } from "react";
import { t } from "../i18n/t";
import { COUNTS, fitThreshold, thresholdsFor } from "../sheets";

/** The sentence that says what a choice means, whatever the numbers. */
export function ChoiceSentence({ threshold, count }: { threshold: number; count: number }) {
  return <p className="sheet-choice-sentence">{t("sheets.any_t_of_n_restore", { threshold, count })}</p>;
}

/** How many sheets, and how many of them restore the wallet (2 of 3 to begin with). */
export function SheetChoice({
  count,
  threshold,
  onChange,
}: {
  count: number;
  threshold: number;
  onChange: (next: { count: number; threshold: number }) => void;
}) {
  const id = useId();
  return (
    <div className="stack-s sheet-choice">
      <div className="sheet-choice-fields">
        <Field id={`${id}-count`} label={t("sheets.number_of_sheets")}>
          {(p) => (
            <select
              {...p}
              value={count}
              onChange={(e) => {
                const c = Number(e.target.value);
                onChange({ count: c, threshold: fitThreshold(threshold, c) });
              }}
            >
              {COUNTS.map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
            </select>
          )}
        </Field>
        <Field id={`${id}-threshold`} label={t("sheets.sheets_needed_to_restore")}>
          {(p) => (
            <select {...p} value={threshold} onChange={(e) => onChange({ count, threshold: Number(e.target.value) })}>
              {thresholdsFor(count).map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
            </select>
          )}
        </Field>
      </div>
      <ChoiceSentence threshold={threshold} count={count} />
    </div>
  );
}

/** The words of one sheet, numbered, left to right in every language. Words are for paper: no copy, no cut. */
export function SheetWords({ words, n, total }: { words: readonly string[]; n: number; total: number }) {
  return (
    <ol
      className="words sheet-words"
      dir="ltr"
      aria-label={t("sheets.words_of_sheet_in_order", { n, total })}
      onCopy={(e) => e.preventDefault()}
      onCut={(e) => e.preventDefault()}
    >
      {words.map((w, i) => (
        <li key={i}>{w}</li>
      ))}
    </ol>
  );
}

/**
 * One sheet as a card, in the style of the recovery card: what it is, which sheet of how many, how many restore,
 * the network and (where the wallet is known) its first address, the date, the numbered words, and the one line that
 * keeps the sheets apart. It is the sheet on the screen and the page that prints. Nothing on it says where the other
 * sheets are.
 */
export function PrintedSheet({
  n,
  total,
  threshold,
  words,
  network,
  address,
  passphrase,
  date = new Date().toISOString().slice(0, 10),
}: {
  n: number;
  total: number;
  threshold: number;
  words: readonly string[];
  network: string;
  /** The wallet's first address, when it is known (a browser wallet is not sealed yet while it makes its sheets). */
  address: string | null;
  /** A recovery passphrase was set: it is on no sheet, and the sheet says so. */
  passphrase: boolean;
  date?: string;
}) {
  const id = useId();
  const rows = [
    { label: t("recoverycard.network"), value: networkName(network) },
    ...(address ? [{ label: t("sheets.first_address"), value: <Hash value={address} full group={4} /> }] : []),
    { label: t("sheets.printed"), value: date },
  ];
  return (
    <section className="recovery-card sheet-card" aria-labelledby={`${id}-title`}>
      <div className="recovery-body">
        <div className="recovery-head">
          <h2 id={`${id}-title`}>{t("sheets.lataris_wallet_recovery_sheet")}</h2>
          <Logo size={20} />
        </div>
        <p className="sheet-line">{t("sheets.sheet_n_of_total_any_t_restore", { n, total, threshold })}</p>
        <Ledger rows={rows} />
        <SheetWords words={words} n={n} total={total} />
        {passphrase && <p className="sheet-passphrase">{t("sheets.this_wallet_has_a_passphrase")}</p>}
        <p className="sheet-keep">{t("sheets.keep_each_sheet_in_a_different_place")}</p>
      </div>
    </section>
  );
}

/**
 * The field one sheet is typed into: all its words, in order. A sheet is secret text, so the field takes the kit's
 * `secretInput` (the keyboard's help off, no stored or filled text, src/secretfields.test.ts renders it).
 */
export function SheetField({
  id,
  n,
  total,
  value,
  onChange,
  error,
}: {
  id: string;
  n: number;
  /** How many sheets the set needs, once known. */
  total: number | null;
  value: string;
  onChange: (v: string) => void;
  error?: string | null;
}) {
  return (
    <Field
      id={id}
      label={total === null ? t("sheets.sheet_n", { n }) : t("sheets.sheet_n_of_total", { n, total })}
      hint={t("sheets.all_the_words_of_the_sheet")}
      error={error}
    >
      {(p) => <textarea {...p} {...secretInput} rows={4} dir="ltr" value={value} onChange={(e) => onChange(e.target.value)} />}
    </Field>
  );
}

/** The sheets read correctly so far, as a short list of ticks: which sheets are in, never their words. */
export function SheetsRead({ count }: { count: number }) {
  if (count === 0) return null;
  return (
    <ul className="sheets-read" aria-label={t("sheets.sheets_read_correctly")}>
      {Array.from({ length: count }, (_, i) => (
        <li key={i}>
          <Status kind="done">{t("sheets.sheet_n_was_read", { n: i + 1 })}</Status>
        </li>
      ))}
    </ul>
  );
}

/** The second, optional way to back up: sheets. Said plainly: the 24 words alone are still a valid backup. */
export function SheetsOffer({ made, onSplit }: { made: { threshold: number; count: number } | null; onSplit: () => void }) {
  return (
    <div className="sheets-offer stack-s no-print">
      {made ? (
        <>
          <p className="notice notice-ok">
            <span>{t("sheets.your_sheets_are_made_checked_next")}</span>
          </p>
          <p>{t("sheets.either_the_words_or_sheets_restore", { threshold: made.threshold, count: made.count })}</p>
        </>
      ) : (
        <p>{t("sheets.offer_a_second_way_to_back_up")}</p>
      )}
      <div className="actions">
        <button type="button" className="button-secondary" onClick={onSplit}>
          {made ? t("sheets.make_new_sheets") : t("sheets.split_the_backup_into_sheets")}
        </button>
      </div>
    </div>
  );
}
