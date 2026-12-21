// Create, step 1 (wallet-words-closed and wallet-words comps): the 24 words wait behind a closed slot until
// the person has a pen and asks for them. Then 24 numbered slots; "Continue" stays off until the tick.
// The words panel blocks copy and cut, and hides the words when the window loses focus, the tab is hidden
// or the page is left. There is no copy button: the words are for paper.

import { useCallback, useEffect, useState } from "react";
import { t } from "../../i18n/t";
import { Steps } from "../../pages/common";
import { SheetsOffer } from "../../pages/SheetParts";
import { type MadeSheets, SheetsMaker } from "../../pages/SheetsMaker";
import { BROWSER_NETWORK } from "../network";
import { useBrowserTitle, useFocusHeading, vaultErrorText } from "../BrowserLayout";
import { useVault } from "../vault";

/** The three steps of a create, the current one marked. */
export function CreateSteps({ current }: { current: number }) {
  return (
    <Steps
      label={t("createwords.steps")}
      steps={[t("createwords.step_recovery_words"), t("createwords.step_check"), t("createwords.step_password")]}
      current={current}
    />
  );
}

/** The rules beside the words, on seams. */
export function PaperRules() {
  return (
    <aside className="flow-aside paper-rules" aria-labelledby="why-paper">
      <h2 id="why-paper" className="context-label">
        {t("createwords.keep_them_safe")}
      </h2>
      <ul className="rules">
        <li>{t("createwords.anyone_who_has_the_words_can")}</li>
        <li>{t("createwords.never_photograph_them_or_type_them")}</li>
        <li>{t("createwords.dont_copy_them_other_software_can")}</li>
        <li>{t("createwords.lataris_never_asks_for_them")}</li>
        <li>{t("createwords.keep_the_paper_where_you_keep")}</li>
      </ul>
    </aside>
  );
}

export function CreateWords({
  again,
  made,
  onMade,
  onNext,
}: {
  again: boolean;
  /** Sheets were made for this wallet (their words are gone): they are checked next, in place of three of the words. */
  made: MadeSheets | null;
  /** The sheets are all written (optional second backup, docs/WALLET.md, "Split recovery words"): on to their check. */
  onMade: (made: MadeSheets) => void;
  onNext: () => void;
}) {
  useBrowserTitle(t("createwords.write_down_your_recovery_words"));
  const vault = useVault();
  const heading = useFocusHeading();
  // The words live here only while they are shown; hiding drops them.
  const [words, setWords] = useState<string[] | null>(null);
  const [fetched, setFetched] = useState(false);
  const [written, setWritten] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [everShown, setEverShown] = useState(false);
  const [splitting, setSplitting] = useState(false);

  const show = useCallback(
    async (first: boolean) => {
      setBusy(true);
      setError(null);
      try {
        const w = await (first ? vault.newWords() : vault.showWords());
        setWords(w);
        setFetched(true);
        setEverShown(true);
      } catch (e) {
        setError(vaultErrorText(e));
      } finally {
        setBusy(false);
      }
    },
    [vault],
  );

  // Coming back from the check ("Show the words again"): the person asked for them, so they show.
  useEffect(() => {
    if (again) void show(false);
  }, [again, show]);

  // Hide on blur, a hidden tab and leaving the page.
  const shown = words !== null;
  useEffect(() => {
    if (!shown) return;
    const hide = () => setWords(null);
    const onVisibility = () => {
      if (document.visibilityState === "hidden") hide();
    };
    window.addEventListener("blur", hide);
    window.addEventListener("pagehide", hide);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("blur", hide);
      window.removeEventListener("pagehide", hide);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [shown]);

  return (
    <div className="stack create">
      <div className="page-head flow-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("createwords.write_down_your_recovery_words")}
        </h1>
        <CreateSteps current={0} />
      </div>
      <div className="flow">
        <section className="panel flow-plate stack-s" aria-label={t("createwords.recovery_words")}>
          {splitting ? (
            <SheetsMaker
              make={async (threshold, count) => ({ sheets: await vault.newSheets(threshold, count), passphrase: null })}
              fail={vaultErrorText}
              network={BROWSER_NETWORK}
              address={null}
              replacing={made !== null}
              dropOnHide
              onDone={onMade}
              onBack={() => setSplitting(false)}
            />
          ) : (
          <>
          <p className="lead-in">
            {words === null ? t("createwords.have_a_pen_and_paper_ready") : t("createwords.write_these_words_on_paper_in")}
          </p>
          {words === null ? (
            <div className="words-door" role="group" aria-label={t("createwords.the_recovery_words_are_hidden")}>
              <svg
                className="keyhole"
                width="56"
                height="56"
                viewBox="0 0 40 40"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.5"
                aria-hidden="true"
                focusable="false"
              >
                <path d="M3 3H37V37H3Z" />
                <circle cx="17.5" cy="15" r="4" />
                <path d="M17.5 19V27H24" strokeLinecap="square" />
              </svg>
              <p className="words-door-text">{t("createwords.make_sure_nobody_can_see_your")}</p>
              <button type="button" className="key-tag" disabled={busy} onClick={() => void show(!fetched)}>
                {t("createwords.show_the_words")}
              </button>
            </div>
          ) : (
            <>
              <ol
                className="words words-24"
                aria-label={t("createwords.recovery_words_in_order")}
                onCopy={(e) => e.preventDefault()}
                onCut={(e) => e.preventDefault()}
              >
                {words.map((w, i) => (
                  <li key={i}>{w}</li>
                ))}
              </ol>
              <div className="words-tools">
                <button type="button" className="button-quiet" onClick={() => setWords(null)}>
                  {t("createwords.hide_the_words")}
                </button>
              </div>
            </>
          )}
          {error && (
            <p className="field-error" role="alert">
              {error}
            </p>
          )}
          <label className="check written">
            <input
              type="checkbox"
              checked={written}
              disabled={!everShown}
              onChange={(e) => setWritten(e.target.checked)}
            />
            <span>{t("createwords.i_have_written_down_all_24")}</span>
          </label>
          {everShown && (
            <SheetsOffer
              made={made}
              onSplit={() => {
                // The words leave the page while the sheets are made; "Show the words" brings them back.
                setWords(null);
                setSplitting(true);
              }}
            />
          )}
          <div className="actions">
            <button type="button" className="key-tag" disabled={!written} onClick={onNext}>
              {t("createwords.continue")}
            </button>
          </div>
          </>
          )}
        </section>
        <PaperRules />
      </div>
    </div>
  );
}
