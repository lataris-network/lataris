import { Amount, Digits, formatFeeRate, formatTime, Hash, Ledger, NamePlate, NBSP, Sheet, Status } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { Link, useParams } from "react-router";
import { api, type Lock, type Tx } from "../api";
import { rich, TimeText } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { AddressLink, BlockLink, Figures, QueryView, TxLink, WorkBehindView } from "./common";

/** What an output is locked to: its address, or what kind of lock it is when it has none. */
function LockView({ lock }: { lock: Lock }) {
  const { t } = useTexts();
  if (lock.address) return <AddressLink address={lock.address} />;
  if (lock.type === "data") {
    return (
      <span className="io-data">
        <span className="label">{t("tx.data")}</span> <code>{lock.program || t("tx.empty")}</code>
      </span>
    );
  }
  return <Status kind="pending" tone="warn">{t("tx.lock", { type: lock.type })}</Status>;
}

function TxStatus({ tx }: { tx: Tx }) {
  const x = useTexts();
  const s = tx.status;
  if (s.confirmed) {
    return <Status kind="done">{x.n("confirmations", s.confirmations)}</Status>;
  }
  return <Status kind="pending">{x.t("tx.unconfirmed")}</Status>;
}

/** The inputs' total, when every input's value is known (a coinbase's is not: it makes new coins). */
function inputTotal(t: Tx): number | null {
  let sum = 0;
  for (const i of t.vin) {
    if (i.value === undefined) return null;
    sum += i.value;
  }
  return sum;
}

export function TxPage() {
  const x = useTexts();
  const { t } = x;
  const { txid = "" } = useParams();
  const tx = useQuery({ queryKey: ["tx", txid], queryFn: () => api.tx(txid) });
  usePageTitle(t("col.transaction"));

  return (
    <>
      <div className="page-head">
        <h1>{t("col.transaction")}</h1>
        {tx.data && <TxStatus tx={tx.data} />}
      </div>
      <QueryView query={tx} what="transaction">
        {(r) => {
          const s = r.status;
          const totalIn = inputTotal(r);
          return (
            <div className="stack">
              {/* Two stacks at 1024 px and up, as on the overview: the value moved (the view's key figure, on its
                  name plate) and what identifies the transaction in columns 1–8; its fee and weight, and the work
                  behind it, in 9–12. Below that the stacks dissolve in the order plate, fee, identity, work
                  (app.css). */}
              <div className="grid-12 tx-split">
                <div className="tx-main">
                  <div className="tx-figure">
                    <NamePlate
                      label={t("tx.value_out")}
                      units={r.value_out}
                      source={
                        s.confirmed ? (
                          rich(x, "tx.in_block", {
                            block: <BlockLink height={s.block_height} hash={s.block_hash} />,
                            when: <TimeText x={x} unix={s.block_time} />,
                          })
                        ) : (
                          rich(x, "tx.waiting", {
                            mempool: <Link to="/mempool">{t("tx.mempool")}</Link>,
                            when: <TimeText x={x} unix={s.first_seen} />,
                          })
                        )
                      }
                    />
                  </div>
                  <Figures id="tx-identity" title={t("tx.identity")} className="tx-identity">
                    <Ledger
                      rows={[
                        { label: t("tx.id"), value: <Hash value={r.txid} full copy /> },
                        { label: t("tx.wid"), value: <Hash value={r.wtxid} full /> },
                        s.confirmed
                          ? {
                              label: t("tx.block"),
                              value: <BlockLink height={s.block_height} hash={s.block_hash} />,
                              sub: formatTime(s.block_time),
                            }
                          : { label: t("tx.first_seen"), value: formatTime(s.first_seen) },
                        { label: t("block.version"), value: r.version },
                        { label: t("tx.locktime"), value: <Digits value={r.locktime} /> },
                      ]}
                    />
                  </Figures>
                </div>
                <div className="tx-aside">
                  <Figures id="tx-cost" title={t("tx.cost")} className="tx-fee">
                    <Ledger
                      rows={[
                        { label: t("col.fee_word"), value: r.fee === null ? t("tx.no_fee") : <Amount units={r.fee} mode="ledger" /> },
                        { label: t("tx.fee_rate"), value: r.fee_rate === null ? "—" : x.dec(formatFeeRate(r.fee_rate)) },
                        {
                          label: t("col.size"),
                          value: x.si(r.size, "B"),
                          sub: (
                            <>
                              {t("unit.bytes", { n: x.count(r.size) })} · {x.count(r.vsize)}
                              {NBSP}vB
                            </>
                          ),
                        },
                        { label: t("block.weight"), value: <>{x.count(r.weight)}{NBSP}WU</> },
                      ]}
                    />
                  </Figures>
                  {s.confirmed && (
                    <Figures id="tx-work" title={t("tx.confirmation")} className="tx-confirm">
                      <dl className="work-behind">
                        <div className="ledger-row">
                          <dt>{t("block.work_behind")}</dt>
                          <dd>
                            <WorkBehindView work={s.work_behind} />
                          </dd>
                        </div>
                      </dl>
                    </Figures>
                  )}
                </div>
              </div>

              {/* Inputs and outputs as two numbered lists on recessed sheets, each with its total under an ink
                  line: what came in on the left, where it went on the right; the fee (above) is the difference. */}
              <div className="grid-12 tx-flow">
                <section className="tx-side tx-in" aria-labelledby="tx-inputs">
                  <h2 className="io-head" id="tx-inputs">
                    {t("tx.inputs")} <span className="tx-count">{x.count(r.vin.length)}</span>
                  </h2>
                  <Sheet className="io-sheet">
                  <ol className="io" aria-label={t("tx.inputs")}>
                    {r.vin.map((i) => (
                      <li key={i.n}>
                        <span className="io-n">#{i.n}</span>
                        <span className="io-main">
                          {i.coinbase !== undefined ? (
                            t("tx.new_coins")
                          ) : i.lock ? (
                            <LockView lock={i.lock} />
                          ) : (
                            t("tx.unknown_output")
                          )}
                        </span>
                        <span className="io-value">{i.value !== undefined && <Amount units={i.value} mode="ledger" />}</span>
                        {i.txid !== undefined && (
                          <span className="io-sub">
                            {rich(x, "tx.from", { tx: <TxLink txid={i.txid} keep={6} />, output: i.vout })}
                          </span>
                        )}
                      </li>
                    ))}
                  </ol>
                  {totalIn !== null && (
                    <p className="io-total">
                      <span>{t("tx.total_in")}</span>
                      <Amount units={totalIn} mode="ledger" />
                    </p>
                  )}
                  </Sheet>
                </section>
                <div className="tx-arrow" aria-hidden="true">
                  →
                </div>
                <section className="tx-side tx-out" aria-labelledby="tx-outputs">
                  <h2 className="io-head" id="tx-outputs">
                    {t("tx.outputs")} <span className="tx-count">{x.count(r.vout.length)}</span>
                  </h2>
                  <Sheet className="io-sheet">
                  <ol className="io" aria-label={t("tx.outputs")}>
                    {r.vout.map((o) => (
                      <li key={o.n}>
                        <span className="io-n">#{o.n}</span>
                        <span className="io-main">
                          <LockView lock={o.lock} />
                        </span>
                        <span className="io-value">
                          <Amount units={o.value} mode="ledger" />
                        </span>
                        <span className="io-sub">
                          {o.spent_by ? (
                            rich(x, o.spent_by.confirmed ? "tx.spent_by" : "tx.spending_by", { tx: <TxLink txid={o.spent_by.txid} keep={6} /> })
                          ) : o.lock.type === "data" ? (
                            t("tx.unspendable")
                          ) : (
                            t("tx.unspent")
                          )}
                        </span>
                      </li>
                    ))}
                  </ol>
                  <p className="io-total">
                    <span>{t("tx.total_out")}</span>
                    <Amount units={r.value_out} mode="ledger" />
                  </p>
                  </Sheet>
                </section>
              </div>
            </div>
          );
        }}
      </QueryView>
    </>
  );
}
