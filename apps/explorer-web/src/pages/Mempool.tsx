import { Amount, Digits, EmptyState, formatFeeRate, Ledger, NamePlate, NBSP, useTick } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router";
import { api } from "../api";
import { TimeText } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { DataTable, Figures, QueryView, Section, TxLink } from "./common";

export function MempoolPage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("nav.mempool"));
  useTick(15_000);
  const pool = useQuery({ queryKey: ["mempool"], queryFn: api.mempool });

  return (
    <>
      <div className="page-head">
        <h1>{t("nav.mempool")}</h1>
        <p className="lede">{t("mempool.lede")}</p>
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
                    label={t("mempool.waiting")}
                    value={<Digits value={m.count} />}
                    source={
                      m.count === 0
                        ? t("mempool.none")
                        : t("mempool.some")
                    }
                  />
                </div>
                <Figures id="pool-totals" title={t("mempool.totals")} className="col-context">
                  <Ledger
                    rows={[
                      {
                        label: t("col.size"),
                        value: (
                          <>
                            {x.count(m.vsize)}
                            {NBSP}vB
                          </>
                        ),
                      },
                      { label: t("block.fees"), value: <Amount units={m.fees} mode="ledger" /> },
                    ]}
                  />
                </Figures>
              </div>
              {m.count === 0 ? (
                <div className="sheet empty-sheet">
                  <EmptyState action={<Link className="button button-quiet" to="/blocks">{t("search.latest")}</Link>}>
                    {t("mempool.empty")}
                  </EmptyState>
                </div>
              ) : (
                <>
                  <Section title={t("mempool.by_rate")} className="fee-rates">
                      <DataTable
                        caption={t("mempool.rate_caption")}
                        captionHidden
                        reflow={false}
                        rows={buckets}
                        rowKey={(b) => String(b.min_fee_rate)}
                        empty={t("mempool.empty_short")}
                        columns={[
                          { header: t("tx.fee_rate"), rowHeader: true, cell: (b) => t("mempool.from", { rate: x.dec(formatFeeRate(b.min_fee_rate * 1000)) }) },
                          { header: t("col.transactions"), align: "end", cell: (b) => <Digits value={b.count} /> },
                          { header: t("col.size"), align: "end", cell: (b) => x.si(b.vsize, "B") },
                          {
                            header: t("col.share"),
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
                  <Section title={t("mempool.newest")}>
                    <DataTable
                      caption={t("mempool.newest_caption", { count: m.txs.length, n: x.count(m.txs.length) })}
                      captionHidden
                      reflow={false}
                      rows={m.txs}
                      rowKey={(r) => r.txid}
                      empty={t("mempool.nothing")}
                      columns={[
                        { header: t("col.transaction"), rowHeader: true, cell: (r) => <TxLink txid={r.txid} /> },
                        { header: t("col.seen"), cell: (r) => <TimeText x={x} unix={r.time} /> },
                        { header: t("tx.fee_rate"), align: "end", hideNarrow: true, cell: (r) => x.dec(formatFeeRate(r.fee_rate)) },
                        { header: t("col.fee"), align: "end", cell: (r) => <Amount units={r.fee} mode="ledger" ticker={false} /> },
                        {
                          header: t("col.size"),
                          align: "end",
                          hideNarrow: true,
                          cell: (r) => (
                            <>
                              {x.count(r.vsize)}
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
