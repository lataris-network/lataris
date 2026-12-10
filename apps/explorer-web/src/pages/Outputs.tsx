import { Amount, Digits, formatNumber, Ledger, NamePlate, Table } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { api } from "../api";
import { BarChart, ChartData } from "../chart";
import { outputTypeName } from "../insight";
import { usePageTitle } from "../layout";
import { BlockLink, Figures, QueryView, Section } from "./common";
import { InsightsNav } from "./Insights";

export function OutputsPage() {
  usePageTitle("Outputs and signatures");
  const outputs = useQuery({ queryKey: ["outputs"], queryFn: api.outputs });
  const mining = useQuery({ queryKey: ["mining", 120], queryFn: () => api.mining(120) });

  return (
    <>
      <div className="page-head">
        <h1>Outputs and signatures</h1>
        <p className="lede">What the chain’s outputs are locked with, and how many signatures blocks carry.</p>
      </div>
      <InsightsNav />
      <QueryView query={outputs} what="output statistics">
        {(o) => {
          const most = Math.max(1, ...o.classes.map((c) => c.created.count));
          return (
          <div className="stack">
            {/* Signatures are what this chain is built around (ML-DSA-65, and SLH-DSA where ADR 0016 is active): their
                count is the view's key figure, on its name plate (1–8), the other counts on a sheet beside it (9–12). */}
            <div className="grid-12 outputs-top">
              <div className="col-figure">
                <NamePlate
                  label="Signatures"
                  value={<Digits value={o.signatures} />}
                  source={
                    o.height === null
                      ? "Nothing is indexed yet."
                      : <>In the inputs of blocks 1 to <BlockLink height={o.height} />, counted by this explorer as it indexed them.</>
                  }
                />
              </div>
              <Figures id="output-figures" title="Output figures" className="col-context">
                <Ledger
                  rows={[
                    { label: "Transactions", value: <Digits value={o.txs} /> },
                    { label: "Inputs", value: <Digits value={o.inputs} /> },
                    { label: "Unspent outputs", value: <Digits value={o.total.unspent.count} /> },
                  ]}
                />
              </Figures>
            </div>
            <Section title="Outputs by type">
              {/* One table, its counts drawn as engraved bars beside them (the bar is the drawing; the numbers are
                  in the cells, so nothing is said only by the bar). */}
              <Table
                reflow={false}
                caption="Outputs by lock type: created, spent and unspent, with each type’s share of the most created"
                captionHidden
                rows={o.classes}
                rowKey={(c) => `${c.type}-${c.version ?? "m"}`}
                columns={[
                  { header: "Type", rowHeader: true, cell: (c) => outputTypeName(c.type, c.version) },
                  { header: "Created", align: "end", cell: (c) => <Digits value={c.created.count} /> },
                  {
                    header: "Share",
                    hideNarrow: true,
                    cell: (c) => (
                      <span className="share" aria-hidden="true">
                        <span className="share-bar" style={{ width: `${c.created.count === 0 ? 0 : Math.max(1, Math.round((c.created.count / most) * 100))}%` }} />
                      </span>
                    ),
                  },
                  { header: "Value created (LTR)", align: "end", hideNarrow: true, cell: (c) => <Amount units={c.created.value} mode="ledger" ticker={false} /> },
                  { header: "Spent", align: "end", hideNarrow: true, cell: (c) => <Digits value={c.spent.count} /> },
                  { header: "Unspent", align: "end", cell: (c) => <Digits value={c.unspent.count} /> },
                  { header: "Value unspent (LTR)", align: "end", hideNarrow: true, cell: (c) => <Amount units={c.unspent.value} mode="ledger" ticker={false} /> },
                ]}
              />
              <p className="card-text">
                Data carriers cannot be spent and hold no coins. The genesis block’s message is one.{" "}
                {o.slh_dsa_active
                  ? "On this network versions 0x03 and 0x04 are P2SLH and hybrid outputs. Spending a P2SLH output takes an SLH-DSA signature. Spending a hybrid output takes both an ML-DSA-65 and an SLH-DSA signature. Versions 0x05 to 0xFF are reserved for future upgrades. Consensus lets anyone spend them, and nodes do not relay them."
                  : "Versions 0x03 to 0xFF are reserved on this network for future upgrades. Consensus lets anyone spend them, and nodes do not relay them. A proposed upgrade would make 0x03 and 0x04 P2SLH and hybrid outputs here. It has not been decided."}
              </p>
            </Section>
            <Section title="Signatures per block">
              <p className="card-text">
                Signatures in each block’s inputs. One ML-DSA-65 signature per P2PQH spend, one per signing key of a
                multisig spend
                {o.slh_dsa_active
                  ? ", one SLH-DSA signature per P2SLH spend and two (ML-DSA-65 and SLH-DSA) per hybrid spend"
                  : ""}
                . Spends of reserved versions carry none that consensus checks.
              </p>
              <QueryView query={mining} what="signature counts">
                {(m) => (
                  <>
                    <BarChart
                      title="Signatures per block"
                      summary={`Signatures in each of the last ${m.recent.length} blocks.`}
                      bars={m.recent.map((r) => ({
                        label: formatNumber(r.height),
                        value: r.sigs,
                        text: `Block ${formatNumber(r.height)}: ${formatNumber(r.sigs)} ${r.sigs === 1 ? "signature" : "signatures"}, ${formatNumber(r.tx_count)} transactions`,
                      }))}
                      yLabel={(v) => formatNumber(Math.round(v))}
                    />
                    <ChartData>
                      <Table
                        reflow={false}
                        caption="Signatures and transactions per block"
                        rows={[...m.recent].reverse()}
                        rowKey={(r) => String(r.height)}
                        columns={[
                          { header: "Block", rowHeader: true, cell: (r) => <BlockLink height={r.height} /> },
                          { header: "Transactions", align: "end", cell: (r) => formatNumber(r.tx_count) },
                          { header: "Signatures", align: "end", cell: (r) => formatNumber(r.sigs) },
                        ]}
                      />
                    </ChartData>
                    <Table
                      reflow={false}
                      caption="Signatures per day of blocks"
                      rows={[...m.history.buckets].reverse()}
                      rowKey={(b) => String(b.index)}
                      columns={[
                        {
                          header: "Blocks",
                          rowHeader: true,
                          cell: (b) => `${formatNumber(b.from_height)}–${formatNumber(b.to_height)}`,
                        },
                        { header: "Transactions", align: "end", cell: (b) => formatNumber(b.txs) },
                        { header: "Signatures", align: "end", cell: (b) => formatNumber(b.sigs) },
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
