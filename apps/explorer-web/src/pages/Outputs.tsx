import { Amount, Digits, Ledger, NamePlate } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { api } from "../api";
import { BarChart, ChartData } from "../chart";
import { outputTypeName } from "../insight";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { BlockLink, DataTable, Figures, QueryView, Section } from "./common";
import { rich } from "../i18n/parts";
import { InsightsNav } from "./Insights";

export function OutputsPage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("insights.outputs.name"));
  const outputs = useQuery({ queryKey: ["outputs"], queryFn: api.outputs });
  const mining = useQuery({ queryKey: ["mining", 120], queryFn: () => api.mining(120) });

  return (
    <>
      <div className="page-head">
        <h1>{t("insights.outputs.name")}</h1>
        <p className="lede">{t("outputs.lede")}</p>
      </div>
      <InsightsNav />
      <QueryView query={outputs} what="outputs">
        {(o) => {
          const most = Math.max(1, ...o.classes.map((c) => c.created.count));
          return (
          <div className="stack">
            {/* Signatures are what this chain is built around (ML-DSA-65, and SLH-DSA where ADR 0016 is active): their
                count is the view's key figure, on its name plate (1–8), the other counts on a sheet beside it (9–12). */}
            <div className="grid-12 outputs-top">
              <div className="col-figure">
                <NamePlate
                  label={t("block.signatures")}
                  value={<Digits value={o.signatures} />}
                  source={
                    o.height === null
                      ? t("outputs.nothing")
                      : rich(x, "outputs.counted", { block: <BlockLink height={o.height} /> })
                  }
                />
              </div>
              <Figures id="output-figures" title={t("outputs.figures")} className="col-context">
                <Ledger
                  rows={[
                    { label: t("col.transactions"), value: <Digits value={o.txs} /> },
                    { label: t("tx.inputs"), value: <Digits value={o.inputs} /> },
                    { label: t("address.unspent"), value: <Digits value={o.total.unspent.count} /> },
                  ]}
                />
              </Figures>
            </div>
            <Section title={t("outputs.by_type")}>
              {/* One table, its counts drawn as engraved bars beside them (the bar is the drawing; the numbers are
                  in the cells, so nothing is said only by the bar). */}
              <DataTable
                reflow={false}
                caption={t("outputs.type_caption")}
                captionHidden
                rows={o.classes}
                rowKey={(c) => `${c.type}-${c.version ?? "m"}`}
                columns={[
                  { header: t("outputs.type"), rowHeader: true, cell: (c) => outputTypeName(c.type, c.version, x) },
                  { header: t("outputs.created"), align: "end", cell: (c) => <Digits value={c.created.count} /> },
                  {
                    header: t("col.share"),
                    hideNarrow: true,
                    cell: (c) => (
                      <span className="share" aria-hidden="true">
                        <span className="share-bar" style={{ width: `${c.created.count === 0 ? 0 : Math.max(1, Math.round((c.created.count / most) * 100))}%` }} />
                      </span>
                    ),
                  },
                  { header: t("outputs.value_created"), align: "end", hideNarrow: true, cell: (c) => <Amount units={c.created.value} mode="ledger" ticker={false} /> },
                  { header: t("outputs.spent"), align: "end", hideNarrow: true, cell: (c) => <Digits value={c.spent.count} /> },
                  { header: t("outputs.unspent"), align: "end", cell: (c) => <Digits value={c.unspent.count} /> },
                  { header: t("outputs.value_unspent"), align: "end", hideNarrow: true, cell: (c) => <Amount units={c.unspent.value} mode="ledger" ticker={false} /> },
                ]}
              />
              <p className="card-text">
                {t(o.slh_dsa_active ? "outputs.note_active" : "outputs.note_reserved")}
              </p>
            </Section>
            <Section title={t("outputs.sigs_per_block")}>
              <p className="card-text">
                {t(o.slh_dsa_active ? "outputs.sigs_note_active" : "outputs.sigs_note")}
              </p>
              <QueryView query={mining} what="signatures">
                {(m) => (
                  <>
                    <BarChart
                      title={t("outputs.sigs_per_block")}
                      summary={x.n("outputs.sigs_summary", m.recent.length)}
                      bars={m.recent.map((r) => ({
                        label: x.count(r.height),
                        value: r.sigs,
                        text: t("outputs.bar_text", { height: x.count(r.height), sigs: x.n("signatures", r.sigs), txs: x.n("txs_full", r.tx_count) }),
                      }))}
                      yLabel={(v) => x.count(Math.round(v))}
                    />
                    <ChartData>
                      <DataTable
                        reflow={false}
                        caption={t("outputs.table_caption")}
                        rows={[...m.recent].reverse()}
                        rowKey={(r) => String(r.height)}
                        columns={[
                          { header: t("col.block"), rowHeader: true, cell: (r) => <BlockLink height={r.height} /> },
                          { header: t("col.transactions"), align: "end", cell: (r) => x.count(r.tx_count) },
                          { header: t("block.signatures"), align: "end", cell: (r) => x.count(r.sigs) },
                        ]}
                      />
                    </ChartData>
                    <DataTable
                      reflow={false}
                      caption={t("outputs.per_day_caption")}
                      rows={[...m.history.buckets].reverse()}
                      rowKey={(b) => String(b.index)}
                      columns={[
                        {
                          header: t("nav.blocks"),
                          rowHeader: true,
                          cell: (b) => `${x.count(b.from_height)}–${x.count(b.to_height)}`,
                        },
                        { header: t("col.transactions"), align: "end", cell: (b) => x.count(b.txs) },
                        { header: t("block.signatures"), align: "end", cell: (b) => x.count(b.sigs) },
                      ]}
                    />
                  </>
                )}
              </QueryView>
            </Section>
          </div>
          );
        }}
      </QueryView>
    </>
  );
}
