// Create, step 2 (wallet-check comp): all 24 slots in place, 21 closed and 3 open to type in, so each word
// is found where it was on the previous screen. The worker holds the words and checks the answer; this
// page never has them. What is typed is cleared on every submit.

import { NodeGlyph, secretInput } from "@ltr/ui-kit";
import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import { t } from "../../i18n/t";
import { SheetsEntry } from "../../pages/SheetsEntry";
import type { MadeSheets } from "../../pages/SheetsMaker";
import type { Answer } from "../../sheets";
import { useBrowserTitle, useFocusHeading, vaultErrorText } from "../BrowserLayout";
import { useVault } from "../vault";
import { CreateSteps } from "./CreateWords";

/**
 * Create, step 2 once sheets were made (docs/WALLET.md, "Split recovery words"): as many sheets as the set needs,
 * typed in full one at a time, in place of three words. The core reads each sheet first (`sheetsProblem`: a sheet
 * with a wrong word is named by its position), and the worker holds the words and says whether they match.
 */
function CreateSheetsCheck({ made, onBack, onDone }: { made: MadeSheets; onBack: () => void; onDone: () => void }) {
  useBrowserTitle(t("sheets.check_your_sheets"));
  const vault = useVault();
  const heading = useFocusHeading();
  const run = async (list: string[]): Promise<Answer> => {
    const problem = await vault.sheetsProblem(list);
    if (problem !== null) return problem;
    return (await vault.confirmSheets(list)) ? null : "mismatch";
  };
  return (
    <div className="stack create">
      <div className="page-head flow-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("sheets.check_your_sheets")}
        </h1>
        <CreateSteps current={1} />
      </div>
      <div className="flow">
        <div className="panel flow-plate stack-s">
          <p className="lead-in">{t("sheets.to_make_sure_your_paper_is_right", { threshold: made.threshold })}</p>
          <SheetsEntry needed={made.threshold} run={run} fail={vaultErrorText} onFinished={onDone} lastLabel={t("sheets.check_the_sheets")} />
          <div className="actions">
            <button type="button" className="button-quiet" onClick={onBack}>
              {t("sheets.back_to_the_24_words")}
            </button>
          </div>
        </div>
        <aside className="flow-aside">
          <p className="hint">{t("sheets.each_sheet_is_typed_in_full")}</p>
        </aside>
      </div>
    </div>
  );
}

/** The check of a new wallet's backup: its sheets when they were made, else three of its words. */
export function CreateCheck({ made, onBack, onDone }: { made: MadeSheets | null; onBack: () => void; onDone: () => void }) {
  return made ? <CreateSheetsCheck made={made} onBack={onBack} onDone={onDone} /> : <CreateWordsCheck onBack={onBack} onDone={onDone} />;
}

function CreateWordsCheck({ onBack, onDone }: { onBack: () => void; onDone: () => void }) {
  useBrowserTitle(t("createcheck.check_your_recovery_words"));
  const vault = useVault();
  const heading = useFocusHeading();
  const id = useId();
  const [positions, setPositions] = useState<number[] | null>(null);
  const [given, setGiven] = useState<string[]>(["", "", ""]);
  const [wrong, setWrong] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const first = useRef<HTMLInputElement>(null);

  useEffect(() => {
    let live = true;
    vault.quiz().then(
      (p) => live && setPositions(p),
      (e: unknown) => live && setError(vaultErrorText(e)),
    );
    return () => {
      live = false;
    };
  }, [vault]);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!positions) return;
    const typed = given.map((g) => g.trim().toLowerCase());
    // Cleared on every submit, right or wrong.
    setGiven(["", "", ""]);
    setBusy(true);
    setError(null);
    try {
      const ok = await vault.confirmWords(typed);
      if (ok) {
        onDone();
        return;
      }
      setWrong(true);
      requestAnimationFrame(() => first.current?.focus());
    } catch (err) {
      setError(vaultErrorText(err));
    } finally {
      setBusy(false);
    }
  };

  const message = wrong ? t("createcheck.some_words_do_not_match_check") : error;
  const errorId = `${id}-error`;
  return (
    <div className="stack create">
      <div className="page-head flow-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("createcheck.check_your_recovery_words")}
        </h1>
        <CreateSteps current={1} />
      </div>
      <div className="flow">
        <form className="panel flow-plate stack-s" aria-label={t("createcheck.check_three_words")} onSubmit={(e) => void submit(e)} noValidate>
          <p className="lead-in">
            {positions ? t("createcheck.type_words_a_b_and_c", { a: positions[0] ?? 0, b: positions[1] ?? 0, c: positions[2] ?? 0 }) : t("createcheck.type_three_words_from_your_paper")}
          </p>
          <ol className="words words-24 words-quiz">
            {Array.from({ length: 24 }, (_, i) => {
              const n = i + 1;
              const slot = positions ? positions.indexOf(n) : -1;
              if (slot < 0) return <li key={n} className="word-closed" aria-hidden="true" />;
              return (
                <li key={n} className="word-open">
                  <label className="visually-hidden" htmlFor={`${id}-${n}`}>
                    {t("createcheck.word_n", { n })}
                  </label>
                  <input
                    {...secretInput}
                    ref={slot === 0 ? first : undefined}
                    id={`${id}-${n}`}
                    type="text"
                    value={given[slot] ?? ""}
                    aria-invalid={wrong || undefined}
                    aria-describedby={message ? errorId : undefined}
                    onChange={(e) => {
                      const v = e.target.value;
                      setWrong(false);
                      setGiven((g) => g.map((x, j) => (j === slot ? v : x)));
                    }}
                  />
                </li>
              );
            })}
          </ol>
          {message && (
            <p className="field-error" id={errorId} role="alert">
              <NodeGlyph kind="failed" />
              {message}
            </p>
          )}
          <div className="actions">
            <button type="submit" className="key-tag" disabled={!positions || busy} aria-busy={busy || undefined}>
              {t("createcheck.check")}
            </button>
            <button type="button" className="button-quiet" onClick={onBack}>
              {t("createcheck.show_the_words_again")}
            </button>
          </div>
        </form>
        <aside className="flow-aside">
          <p className="hint">{t("createcheck.each_word_sits_in_the_slot_it")}</p>
        </aside>
      </div>
    </div>
  );
}
