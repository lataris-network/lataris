import { Amount, Digits, EmptyState, formatBytes, formatFeeRate, formatNumber, Ledger, NamePlate, NBSP, Table, Time, useTick } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router";
import { api } from "../api";
import { usePageTitle } from "../layout";
import { Figures, QueryView, Section, TxLink } from "./common";

export function MempoolPage() {
  usePageTitle("Mempool");
  useTick(15_000);
  const pool = useQuery({ queryKey: ["mempool"], queryFn: api.mempool });

  return (
    <>
      <div className="page-head">
        <h1>Mempool</h1>
        <p className="lede">Transactions waiting to be mined.</p>
      </div>
      <QueryView query={pool} what="mempool">
        {(m) => {
          const busiest = Math.max(1, ...m.histogram.map((b) => b.vsize));
          const buckets = m.histogram.filter((b) => b.count > 0);
          return (
            <div className="stack">
              {/* How many wait is the view's key figure, on its name plate (1–8); their size and fees on a sheet
                  beside it (9–12). */}
              <div className="grid-12 pool-top">
                <div className="col-figure">
                  <NamePlate
                    label="Waiting"
                    value={<Digits value={m.count} />}
                    source={
                      m.count === 0
                        ? "Nothing is waiting. Every transaction this node knows of is in a block."
                        : "Transactions this node knows of that are not in a block yet."
                    }
                  />
                </div>
                <Figures id="pool-totals" title="Mempool totals" className="col-context">
                  <Ledger
                    rows={[
                      {
                        label: "Size",
                        value: (
                          <>
                            {formatNumber(m.vsize)}
                            {NBSP}vB
                          </>
                        ),
                      },
                      { label: "Fees", value: <Amount units={m.fees} mode="ledger" /> },
                    ]}
                  />
                </Figures>
              </div>
              {m.count === 0 ? (
                <div className="sheet empty-sheet">
                  <EmptyState action={<Link className="button button-quiet" to="/blocks">See the latest blocks</Link>}>
                    The mempool is empty. A payment appears here as soon as this node sees it, and leaves once it is mined.
                  </EmptyState>
                </div>
              ) : (
                <>
                  <Section title="By fee rate" className="fee-rates">
                      <Table
                        caption="Mempool transactions grouped by fee rate, with each group’s share of the busiest"
                        captionHidden
                        reflow={false}
                        rows={buckets}
                        rowKey={(b) => String(b.min_fee_rate)}
                        empty="The mempool is empty."
                        columns={[
                          { header: "Fee rate", rowHeader: true, cell: (b) => `from ${formatFeeRate(b.min_fee_rate * 1000)}` },
                          { header: "Transactions", align: "end", cell: (b) => <Digits value={b.count} /> },
                          { header: "Size", align: "end", cell: (b) => formatBytes(b.vsize) },
                          {
                            header: "Share",
                            hideNarrow: true,
                            cell: (b) => (
                              <span className="share" aria-hidden="true">
                                <span className="share-bar" style={{ width: `${Math.max(1, Math.round((b.vsize / busiest) * 100))}%` }} />
                              </span>
                            ),
                          },
                        ]}
                      />
                  </Section>
                  <Section title="Newest transactions">
                    <Table
                      caption={`The newest ${m.txs.length} transactions`}
                      captionHidden
                      reflow={false}
                      rows={m.txs}
                      rowKey={(t) => t.txid}
                      empty="Nothing is waiting."
                      columns={[
                        { header: "Transaction", rowHeader: true, cell: (t) => <TxLink txid={t.txid} /> },
                        { header: "Seen", cell: (t) => <Time unix={t.time} /> },
                        { header: "Fee rate", align: "end", hideNarrow: true, cell: (t) => formatFeeRate(t.fee_rate) },
                        { header: "Fee (LTR)", align: "end", cell: (t) => <Amount units={t.fee} mode="ledger" ticker={false} /> },
                        {
                          header: "Size",
                          align: "end",
                          hideNarrow: true,
                          cell: (t) => (
                            <>
                              {formatNumber(t.vsize)}
                              {NBSP}vB
                            </>
                          ),
                        },
                      ]}
                    />
                  </Section>
                </>
              )}
            </div>
          );
        }}
      </QueryView>
    </>
  );
}
