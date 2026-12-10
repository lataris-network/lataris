import { Amount, Digits, formatNumber, formatTime, Hash, Ledger, NamePlate, NBSP, Sheet, Table } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { useParams } from "react-router";
import { wallet } from "../api";
import { ConfirmationMeter } from "../ConfirmationMeter";
import { workSeconds } from "../confirm";
import { usePageTitle } from "../layout";
import { Block, QueryView } from "./common";
import { netUnits, StatusBadge, txKind } from "./Overview";
import { SpeedUp, speedUpKind } from "./SpeedUp";
import { displayLabel } from "../text";
import { t as tr } from "../i18n/t";

export function TxPage() {
  const { txid = "" } = useParams();
  usePageTitle(tr("tx.transaction_2"));
  const tx = useQuery({ queryKey: ["tx", txid], queryFn: () => wallet.tx(txid) });
  const book = useQuery({ queryKey: ["book"], queryFn: wallet.addressBook });
  // Address-book labels as shown (displayLabel); one with nothing visible left is no label.
  const labels = new Map((book.data ?? []).map((b) => [b.address, displayLabel(b.label)]));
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
            {/* What it did to the balance is the view's key figure, on its name plate; the work on top of
                it under the plate, words first; the details as a ledger beside them. */}
            <div className="tx-top">
              <div className="stack-s">
                <NamePlate label={tr("tx.change_to_your_balance")} units={netUnits(t)} />
                {t.status !== "dropped" && (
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
                          ? tr("tx.height_confirmations", { height: formatNumber(t.height), confirmations: formatNumber(t.confirmations) })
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
            <section className="txid" aria-labelledby="txid-label">
              <h2 className="context-label" id="txid-label">
                {tr("tx.transaction_id")}
              </h2>
              <Sheet className="txid-sheet">
                <Hash value={t.txid} full copy />
              </Sheet>
            </section>
            {speedUpKind(t) && <SpeedUp key={t.txid} tx={t} kind={speedUpKind(t) ?? "replace"} />}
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
