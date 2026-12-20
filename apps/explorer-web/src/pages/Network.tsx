import { Digits, Figure, formatTime, Hash, Ledger, NamePlate } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useSearchParams } from "react-router";
import { type Miners, type Network, api } from "../api";
import { BarChart, ChartData } from "../chart";
import { useTexts } from "../i18n/use";
import { formatTick, outputTypeName, sharePercent } from "../insight";
import { usePageTitle } from "../layout";
import { AddressLink, BlockLink, DataTable, Figures, QueryView, Section } from "./common";
import { InsightsNav } from "./Insights";
import { windowParam, WindowPicker } from "./Mining";

/** The kinds of address a node tells apart, in the order the table lists them. They are the networks' own names, the same in every language. */
const NETWORKS = [
  ["ipv4", "IPv4"],
  ["ipv6", "IPv6"],
  ["onion", "Tor"],
  ["i2p", "I2P"],
] as const;

/** Who found the blocks of the window: the payout addresses with most, as a table. */
function TopPayouts({ spread }: { spread: Miners }) {
  const x = useTexts();
  const { t } = x;
  return (
    <Section title={t("network.top_title")}>
      <p className="card-text">{t("network.operator_note")}</p>
      <DataTable
        reflow={false}
        caption={t("network.top_caption")}
        captionHidden
        rows={spread.top}
        rowKey={(r) => r.address ?? `${r.type}-${r.program}`}
        empty={t("network.no_blocks")}
        columns={[
          {
            header: t("address.title"),
            rowHeader: true,
            cell: (r) =>
              r.address ? (
                <AddressLink address={r.address} />
              ) : (
                <>
                  {outputTypeName(r.type, r.version, x)} · <Hash value={r.program} keep={10} />
                </>
              ),
          },
          { header: t("nav.blocks"), align: "end", cell: (r) => <Digits value={r.blocks} /> },
          { header: t("col.share"), align: "end", cell: (r) => t("network.percent", { value: sharePercent(r.share, x) }) },
        ]}
      />
    </Section>
  );
}

/** The largest share and the count for more than half, by day of blocks. */
function ByDay({ history }: { history: NonNullable<Network["history"]> }) {
  const x = useTexts();
  const { t } = x;
  const { buckets } = history;
  return (
    <Section title={t("network.by_day")}>
      <p className="card-text">
        {t("network.by_day_text")}
        {history.days > buckets.length
          ? ` ${t("mining.latest_days", { count: history.days, shown: x.count(buckets.length), total: x.count(history.days) })}`
          : ""}
      </p>
      <BarChart
        title={t("network.by_day_chart")}
        summary={x.n("mining.days_of_blocks", buckets.length)}
        bars={buckets.map((b) => ({
          label: x.count(b.from_height),
          value: Number(b.largest_share) * 100,
          text: t("network.bar_text", {
            from: x.count(b.from_height),
            to: x.count(b.to_height),
            share: t("network.percent", { value: sharePercent(b.largest_share, x) }),
          }),
        }))}
        yLabel={(v) => t("network.percent", { value: formatTick(v, x) })}
      />
      <ChartData>
        <DataTable
          reflow={false}
          caption={t("network.day_table")}
          rows={[...buckets].reverse()}
          rowKey={(b) => String(b.index)}
          columns={[
            { header: t("nav.blocks"), rowHeader: true, cell: (b) => `${x.count(b.from_height)}–${x.count(b.to_height)}` },
            { header: t("mining.ended"), hideNarrow: true, cell: (b) => formatTime(b.last_time) },
            { header: t("network.addresses"), align: "end", cell: (b) => x.count(b.addresses) },
            { header: t("network.col_largest"), align: "end", cell: (b) => t("network.percent", { value: sharePercent(b.largest_share, x) }) },
            { header: t("network.col_half"), align: "end", hideNarrow: true, cell: (b) => (b.half_count === null ? "—" : x.count(b.half_count)) },
          ]}
        />
      </ChartData>
    </Section>
  );
}

/** The reorganisations this explorer followed: its own sentence (the mining page's), the newest few, a way to the rest. */
function Reorganisations({ reorgs }: { reorgs: NonNullable<Network["reorgs"]> }) {
  const x = useTexts();
  const { t } = x;
  return (
    <Section title={t("mining.reorgs_title")}>
      <p className="card-text">
        {t("mining.reorgs_text", { recorded: x.count(reorgs.recorded), kept: x.count(reorgs.kept), count: reorgs.kept, max: x.n("blocks", reorgs.max_reorg) })}
      </p>
      <DataTable
        reflow={false}
        caption={t("mining.reorgs_caption")}
        captionHidden
        rows={reorgs.reorgs}
        rowKey={(e) => String(e.seq)}
        empty={t("mining.none")}
        columns={[
          { header: t("mining.when"), rowHeader: true, cell: (e) => formatTime(e.time) },
          { header: t("mining.depth"), align: "end", cell: (e) => x.n("blocks", e.depth) },
          { header: t("mining.forked"), hideNarrow: true, cell: (e) => <BlockLink height={e.fork_height} /> },
        ]}
      />
      <p className="card-text">
        <Link to="/mining">{t("insights.mining.go")}</Link>
      </p>
    </Section>
  );
}

/** What the explorer's node knows of other nodes: counts, never addresses. */
function Nodes({ nodes }: { nodes: Network["nodes"] }) {
  const x = useTexts();
  const { t } = x;
  const counts = nodes.available ? nodes : null;
  const rows = counts
    ? [
        { key: "all", name: t("network.all"), known: counts.known, tried: counts.tried },
        ...NETWORKS.map(([key, name]) => ({ key, name, ...counts.networks[key] })),
      ]
    : [];
  return (
    <Section title={t("network.nodes_title")}>
      <p className="card-text">{t("network.known_text")}</p>
      <p className="card-text">{t("network.tried_text")}</p>
      {counts ? (
        <>
          <DataTable
            reflow={false}
            caption={t("network.nodes_title")}
            captionHidden
            rows={rows}
            rowKey={(r) => r.key}
            columns={[
              { header: t("network.col_net"), rowHeader: true, cell: (r) => r.name },
              { header: t("network.known"), align: "end", cell: (r) => x.count(r.known) },
              { header: t("network.tried"), align: "end", cell: (r) => x.count(r.tried) },
            ]}
          />
          <p className="card-text">{t("network.nodes_as_of", { when: formatTime(counts.fetched_at) })}</p>
        </>
      ) : (
        <p className="card-text">{t("network.nodes_unavailable")}</p>
      )}
    </Section>
  );
}

export function NetworkPage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("insights.network.name"));
  const [params] = useSearchParams();
  const win = windowParam(params);
  const network = useQuery({
    queryKey: ["network", win],
    queryFn: () => api.network(win),
    placeholderData: keepPreviousData,
  });

  return (
    <>
      <div className="page-head">
        <h1>{t("insights.network.name")}</h1>
        <p className="lede">{t("network.lede")}</p>
      </div>
      <InsightsNav />
      <QueryView query={network} what="network">
        {(n) => {
          const m = n.miners;
          const counted = m !== undefined && m.blocks > 0;
          return (
            <div className="stack">
              {/* The largest share is the view's key figure, on its name plate (1–8); the fewest addresses that found
                  more than half of the blocks stands beside it on its sheet (9–12), with the figures it comes from
                  and the window they are worked out over. */}
              <div className="grid-12 network-top">
                <div className="col-figure">
                  <NamePlate
                    label={t("network.largest")}
                    value={counted ? t("network.percent", { value: sharePercent(m.largest_share, x) }) : "—"}
                    source={counted ? t("network.largest_source") : t("network.no_blocks")}
                  />
                </div>
                <Figures id="network-figures" title={t("network.figures")} className="col-context" after={<WindowPicker value={win} to="/network" />}>
                  <Figure label={t("network.half")} value={counted && m.half_count !== null ? x.count(m.half_count) : "—"} />
                  <Ledger
                    rows={[
                      { label: t("network.blocks_counted"), value: x.count(m?.blocks ?? 0) },
                      { label: t("network.addresses"), value: x.count(m?.addresses ?? 0) },
                      ...(m && m.unattributed > 0 ? [{ label: t("network.unattributed"), value: x.count(m.unattributed) }] : []),
                    ]}
                  />
                </Figures>
              </div>
              {m && <TopPayouts spread={m} />}
              {n.history && n.history.buckets.length > 0 && <ByDay history={n.history} />}
              {n.reorgs && <Reorganisations reorgs={n.reorgs} />}
              <Nodes nodes={n.nodes} />
            </div>
          );
        }}
      </QueryView>
    </>
  );
}
