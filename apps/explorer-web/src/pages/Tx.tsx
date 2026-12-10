import { Amount, Digits, formatBytes, formatFeeRate, formatNumber, formatTime, Hash, Ledger, NamePlate, NBSP, Sheet, Status, Time } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { Link, useParams } from "react-router";
import { api, type Lock, type Tx } from "../api";
import { usePageTitle } from "../layout";
import { AddressLink, BlockLink, Figures, QueryView, TxLink, WorkBehindView } from "./common";

/** What an output is locked to: its address, or what kind of lock it is when it has none. */
function LockView({ lock }: { lock: Lock }) {
  if (lock.address) return <AddressLink address={lock.address} />;
  if (lock.type === "data") {
    return (
      <span className="io-data">
        <span className="label">data</span> <code>{lock.program || "(empty)"}</code>
      </span>
    );
  }
  return <Status kind="pending" tone="warn">{lock.type} lock</Status>;
}

function TxStatus({ tx }: { tx: Tx }) {
  const s = tx.status;
  if (s.confirmed) {
    return (
      <Status kind="done">
        {formatNumber(s.confirmations)} {s.confirmations === 1 ? "confirmation" : "confirmations"}
      </Status>
    );
  }
  return <Status kind="pending">Unconfirmed</Status>;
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
  const { txid = "" } = useParams();
  const tx = useQuery({ queryKey: ["tx", txid], queryFn: () => api.tx(txid) });
  usePageTitle("Transaction");

  return (
    <>
      <div className="page-head">
        <h1>Transaction</h1>
        {tx.data && <TxStatus tx={tx.data} />}
      </div>
      <QueryView query={tx} what="transaction">
        {(t) => {
          const s = t.status;
          const totalIn = inputTotal(t);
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
                      label="Value out"
                      units={t.value_out}
                      source={
                        s.confirmed ? (
                          <>
                            In block <BlockLink height={s.block_height} hash={s.block_hash} />, mined <Time unix={s.block_time} />
                          </>
                        ) : (
                          <>
                            Waiting in the <Link to="/mempool">mempool</Link>, first seen <Time unix={s.first_seen} />
                          </>
                        )
                      }
                    />
                  </div>
                  <Figures id="tx-identity" title="Identity" className="tx-identity">
                    <Ledger
                      rows={[
                        { label: "Transaction id", value: <Hash value={t.txid} full copy /> },
                        { label: "Witness id", value: <Hash value={t.wtxid} full /> },
                        s.confirmed
                          ? {
                              label: "Block",
                              value: <BlockLink height={s.block_height} hash={s.block_hash} />,
                              sub: formatTime(s.block_time),
                            }
                          : { label: "First seen", value: formatTime(s.first_seen) },
                        { label: "Version", value: t.version },
                        { label: "Lock time", value: <Digits value={t.locktime} /> },
                      ]}
                    />
                  </Figures>
                </div>
                <div className="tx-aside">
                  <Figures id="tx-cost" title="Fee and weight" className="tx-fee">
                    <Ledger
                      rows={[
                        { label: "Fee", value: t.fee === null ? "None (coinbase)" : <Amount units={t.fee} mode="ledger" /> },
                        { label: "Fee rate", value: t.fee_rate === null ? "—" : formatFeeRate(t.fee_rate) },
                        {
                          label: "Size",
                          value: formatBytes(t.size),
                          sub: (
                            <>
                              {formatNumber(t.size)}
                              {NBSP}bytes · {formatNumber(t.vsize)}
                              {NBSP}vB
                            </>
                          ),
                        },
                        { label: "Weight", value: <>{formatNumber(t.weight)}{NBSP}WU</> },
                      ]}
                    />
                  </Figures>
                  {s.confirmed && (
                    <Figures id="tx-work" title="Confirmation" className="tx-confirm">
                      <dl className="work-behind">
                        <div className="ledger-row">
                          <dt>Work behind it</dt>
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
                    Inputs <span className="tx-count">{formatNumber(t.vin.length)}</span>
                  </h2>
                  <Sheet className="io-sheet">
                  <ol className="io" aria-label="Inputs">
                    {t.vin.map((i) => (
                      <li key={i.n}>
                        <span className="io-n">#{i.n}</span>
                        <span className="io-main">
                          {i.coinbase !== undefined ? (
                            "New coins (coinbase)"
                          ) : i.lock ? (
                            <LockView lock={i.lock} />
                          ) : (
                            "Unknown output"
                          )}
                        </span>
                        <span className="io-value">{i.value !== undefined && <Amount units={i.value} mode="ledger" />}</span>
                        {i.txid !== undefined && (
                          <span className="io-sub">
                            from <TxLink txid={i.txid} keep={6} /> output {i.vout}
                          </span>
                        )}
                      </li>
                    ))}
                  </ol>
                  {totalIn !== null && (
                    <p className="io-total">
                      <span>Total in</span>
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
                    Outputs <span className="tx-count">{formatNumber(t.vout.length)}</span>
                  </h2>
                  <Sheet className="io-sheet">
                  <ol className="io" aria-label="Outputs">
                    {t.vout.map((o) => (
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
                            <>
                              {o.spent_by.confirmed ? "Spent" : "Being spent (unconfirmed)"} by{" "}
                              <TxLink txid={o.spent_by.txid} keep={6} />
                            </>
                          ) : o.lock.type === "data" ? (
                            "Unspendable"
                          ) : (
                            "Unspent"
                          )}
                        </span>
                      </li>
                    ))}
                  </ol>
                  <p className="io-total">
                    <span>Total out</span>
                    <Amount units={t.value_out} mode="ledger" />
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
