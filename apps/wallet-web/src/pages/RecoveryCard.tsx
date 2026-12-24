import { Digits, formatTime, Hash, Ledger, Logo, networkName } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { Link } from "react-router";
import { type RecoveryCard, wallet } from "../api";
import { can } from "../backend";
import { usePageTitle } from "../layout";
import { QueryView, Section } from "./common";
import { t } from "../i18n/t";

/** The printed card: the non-secret facts a restore needs, and an empty grid for the words. The
 * browser never sees the words after the wallet is created (review finding R-11), so they are
 * written by hand. */
function PrintedCard({ card }: { card: RecoveryCard }) {
  const today = new Date().toISOString().slice(0, 10);
  const facts: [string, ReactNode][] = [
    // As people know it (testnet for the identifier devnet): every program's --network takes that name.
    [t("recoverycard.network"), networkName(card.network)],
    // walletd's scheme already names the count ("BIP39 English, 24 words (SPEC [WAL-1])").
    [t("recoverycard.recovery_words"), <span className="ledger-text">{card.scheme}</span>],
    [t("recoverycard.derivation"), card.derivation],
    [t("recoverycard.wallet_file_version"), String(card.wallet_file_version)],
    [t("recoverycard.software"), card.software],
    [t("recoverycard.wallet_created"), card.created ? formatTime(card.created) : <span className="ledger-text">{t("recoverycard.not_recorded")}</span>],
    [t("recoverycard.scan_from_block"), <Digits value={card.birth_height} />],
    [t("recoverycard.card_printed"), today],
  ];
  return (
    <section className="recovery-card" aria-labelledby="recovery-card-title">
      {/* The card as it prints: a sheet of paper, its title beside the mark, a seam under them. */}
      <div className="recovery-body">
      <div className="recovery-head">
        <h2 id="recovery-card-title">{t("recoverycard.lataris_wallet_recovery_card")}</h2>
        <Logo size={20} />
      </div>
      <Ledger rows={facts.map(([label, value]) => ({ label, value }))} />
      <h3>{t("recoverycard.recovery_words")}</h3>
      <p className="hint">{t("recoverycard.write_each_word_by_hand_in")}</p>
      <ol className="word-grid" aria-label={t("recoverycard.spaces_for_the_24_words")}>
        {Array.from({ length: card.words }, (_, i) => (
          <li key={i}>
            <span className="word-line" aria-hidden="true" />
          </li>
        ))}
      </ol>
      <p>
        {t("recoverycard.passphrase_used_no_yes_if_yes")}
      </p>
      <h3>{t("recoverycard.self_test")}</h3>
      <p>
        {t("recoverycard.a_correct_restore_derives_this_address")}{card.self_test_path}{t("recoverycard.once_it_has_been_paid_receive")}
      </p>
      {/* Grouped by four like every address a person compares by eye. */}
      <p className="self-test-address">
        {card.self_test_address ? <Hash value={card.self_test_address} full group={4} /> : t("recoverycard.unknown")}
      </p>
      </div>
    </section>
  );
}

/**
 * How to test a restore. A full test needs all 24 words, and after the wallet is created the
 * words never pass through a browser (review finding R-11): the service refuses `testrestore` to
 * a browser session. The test runs on the machine that runs the service; the browser offers the
 * three-word check of Settings instead. The browser wallet has neither a service of the owner's nor that
 * check, so its page does not show this.
 */
function TestRestore() {
  return (
    <div className="stack">
      <p>
        {t("recoverycard.a_restore_test_needs_all_24")}
      </p>
      <p>
        {t("recoverycard.to_check_your_written_copy_from")}{" "}
        <Link to="/settings">{t("recoverycard.settings")}</Link>{t("recoverycard.it_asks_for_three_of_the")}
      </p>
    </div>
  );
}

export function RecoveryCardPage() {
  usePageTitle(t("recoverycard.recovery_card"));
  const card = useQuery({
    queryKey: ["recovery-card"],
    queryFn: wallet.recoveryCard,
    staleTime: Number.POSITIVE_INFINITY,
    refetchOnWindowFocus: false,
  });
  return (
    <>
      <div className="page-head no-print">
        <h1>{t("recoverycard.recovery_card")}</h1>
      </div>
      <QueryView query={card} what={t("recoverycard.recovery_card_2")}>
        {(c) => (
          <div className="stack">
            <div className="no-print stack-s">
              <p>
                {t("recoverycard.print_this_card_then_write_your")}
              </p>
              <div className="actions">
                <button type="button" className="key-tag" onClick={() => window.print()}>
                  {t("recoverycard.print_the_card")}
                </button>
              </div>
            </div>
            <PrintedCard card={c} />
            {can("restore_test") && (
              <div className="no-print">
                <Section title={t("recoverycard.test_a_restore")}>
                  <TestRestore />
                </Section>
              </div>
            )}
          </div>
        )}
      </QueryView>
    </>
  );
}
