import { Amount, Digits, Field, formatNumber, formatTime, Hash, Ledger, NamePlate, NBSP, Sheet, Table, useAnnounce } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useParams } from "react-router";
import { can } from "../backend";
import { wallet } from "../api";
import { ConfirmationMeter } from "../ConfirmationMeter";
import { workSeconds } from "../confirm";
import { usePageTitle } from "../layout";
import { Block, errorText, QueryView } from "./common";
import { netUnits, receivedUnverified, StatusBadge, txKind } from "./Overview";
import { useConnection } from "./NetworkSettings";
import { paymentVerified } from "../network";
import { isShared } from "../shared";
import { useLoaded } from "../wallet";
import { CancelPayment, SpeedUp, speedUpKind } from "./SpeedUp";
import { displayLabel } from "../text";
import { t as tr } from "../i18n/t";

/** The label this wallet keeps for a transaction ("Rent", "Refund from Dana"): kept in the wallet, never sent
 * anywhere, exported with the other labels. Saving an empty label removes it. */
function TxLabel({ txid, current }: { txid: string; current: string | undefined }) {
  const client = useQueryClient();
  const announce = useAnnounce();
  const [text, setText] = useState(current ?? "");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await wallet.setLabelOf(txid, text.trim());
      await client.invalidateQueries({ queryKey: ["tx", txid] });
      void client.invalidateQueries({ queryKey: ["history"] });
      announce(text.trim() ? tr("tx.label_saved") : tr("tx.label_removed"));
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section aria-labelledby="tx-label-heading">
      <h2 className="context-label" id="tx-label-heading">
        {tr("tx.label")}
      </h2>
      <form className="tx-label-form" onSubmit={(e) => void save(e)} noValidate>
        <Field id="tx-label" label={tr("tx.what_is_this_payment_for")} hint={tr("tx.only_you_see_it_it_stays_in_this_wallet")} error={error}>
          {(p) => <input {...p} type="text" autoComplete="off" value={text} onChange={(e) => setText(e.target.value)} />}
        </Field>
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={busy || text.trim() === (current ?? "")}>
            {text.trim() === "" && current ? tr("tx.remove_the_label") : tr("tx.save_the_label")}
          </button>
        </div>
      </form>
    </section>
  );
}

export function TxPage() {
  const { txid = "" } = useParams();
  usePageTitle(tr("tx.transaction_2"));
  const tx = useQuery({ queryKey: ["tx", txid], queryFn: () => wallet.tx(txid) });
  const book = useQuery({ queryKey: ["book"], queryFn: wallet.addressBook });
  // Address-book labels as shown (displayLabel); one with nothing visible left is no label.
  const labels = new Map((book.data ?? []).map((b) => [b.address, displayLabel(b.label)]));
  const connection = useConnection();
  const shared = isShared(useLoaded());
  return (
    <QueryView query={tx} what={tr("tx.transaction")}>
      {(t) => (
        <>
          <div className="page-head">
            <h1>{txKind(t)}</h1>
            <StatusBadge tx={t} />
          </div>
          <div className="stack">
            {t.pre_restore_address && <p className="notice">{tr("tx.paid_to_an_address_from_before_the_restore")}</p>}
            {t.status === "dropped" && <p className="notice notice-warn">{tr("tx.this_transaction_is_no_longer_in")}</p>}
            {receivedUnverified(t, (h) => paymentVerified(connection, h)) && (
              <p className="notice notice-warn">{tr("network.payment_not_yet_verified")}</p>
            )}
            {/* What it did to the balance is the view's key figure, on its name plate; the work on top of
                it under the plate, words first; the details as a ledger beside them. */}
            <div className="tx-top">
              <div className="stack-s">
                <NamePlate label={tr("tx.change_to_your_balance")} units={netUnits(t)} />
                {t.status !== "dropped" && can("work") && (
                  <section className="work" aria-labelledby="work-on-top">
                    <h2 className="context-label" id="work-on-top">
                      {workSeconds(t) === null ? tr("tx.safe_to_rely_on") : tr("tx.work_on_top")}
                    </h2>
                    <ConfirmationMeter confirmations={t.confirmations} workSeconds={workSeconds(t)} />
                  </section>
                )}
              </div>
              <section aria-labelledby="tx-details">
                <h2 className="context-label" id="tx-details">
                  {tr("tx.details")}
                </h2>
                <Ledger
                  rows={[
                    {
                      label: tr("tx.network_fee"),
                      value: t.fee_units === undefined ? "—" : <Amount units={t.fee_units} mode="ledger" />,
                    },
                    {
                      label: tr("tx.first_seen"),
                      value: <time dateTime={new Date(t.time * 1000).toISOString()}>{formatTime(t.time)}</time>,
                    },
                    {
                      label: tr("tx.block"),
                      value:
                        t.height !== undefined
                          ? tr("tx.height_confirmations", { height: formatNumber(t.height), confirmations: tr("common.n_confirmations", { count: t.confirmations }) })
                          : tr("tx.not_yet_in_a_block"),
                    },
                    {
                      label: tr("tx.size"),
                      value: (
                        <>
                          <Digits value={t.decoded.vsize} />
                          {`${NBSP}vB`}
                        </>
                      ),
                    },
                  ]}
                />
              </section>
            </div>
            <TxLabel key={`${t.txid}-${t.label ?? ""}`} txid={t.txid} current={t.label} />
            <section className="txid" aria-labelledby="txid-label">
              <h2 className="context-label" id="txid-label">
                {tr("tx.transaction_id")}
              </h2>
              <Sheet className="txid-sheet">
                <Hash value={t.txid} full copy />
              </Sheet>
            </section>
            {/* A shared wallet's replacement needs the other cosigners' signatures: it is not made here. */}
            {!shared && speedUpKind(t) && (speedUpKind(t) === "replace" || can("cpfp")) && (
              <SpeedUp key={t.txid} tx={t} kind={speedUpKind(t) ?? "replace"} />
            )}
            {!shared && speedUpKind(t) === "replace" && <CancelPayment key={`cancel-${t.txid}`} tx={t} />}
            <Block id="tx-outputs" title={tr("tx.outputs")}>
              <Table
                moreLabel={tr("common.more_columns")}
                caption={tr("tx.what_this_transaction_pays")}
                captionHidden
                reflow={false}
                rows={t.decoded.vout}
                rowKey={(o) => String(o.n)}
                columns={[
                  {
                    header: tr("tx.to"),
                    rowHeader: true,
                    cell: (o) =>
                      o.lock.address ? (
                        <span className="payee-cell">
                          {labels.get(o.lock.address) && <strong>{labels.get(o.lock.address)}</strong>}
                          <Hash value={o.lock.address} full group={4} />
                        </span>
                      ) : (
                        tr("tx.type_output", { type: o.lock.type })
                      ),
                  },
                  {
                    header: tr("tx.amount_ltr"),
                    align: "end",
                    cell: (o) => <Amount units={o.value_units} mode="ledger" ticker={false} />,
                  },
                ]}
              />
            </Block>
          </div>
        </>
      )}
    </QueryView>
  );
}
