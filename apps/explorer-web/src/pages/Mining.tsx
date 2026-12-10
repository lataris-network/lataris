import { formatNumber, formatTime, Hash, Ledger, NamePlate, Table } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useNavigate, useSearchParams } from "react-router";
import { api } from "../api";
import { BarChart, ChartData, LineChart } from "../chart";
import {
  depthRange,
  formatDuration,
  formatHashes,
  formatRate,
  formatSeconds,
  formatTick,
  intervalRange,
  trimDecimal,
} from "../insight";
import { usePageTitle } from "../layout";
import { BlockLink, Figures, QueryView, Section } from "./common";
import { InsightsNav } from "./Insights";

/** Windows offered, in blocks. */
export const WINDOWS = [30, 120, 500, 1000];

function windowParam(params: URLSearchParams): number {
  const n = Number(params.get("window") ?? "120");
  return WINDOWS.includes(n) ? n : 120;
}

function WindowPicker({ value }: { value: number }) {
  const navigate = useNavigate();
  return (
    <form className="window-picker" onSubmit={(e) => e.preventDefault()}>
      <label htmlFor="window">Blocks to look back over</label>
      <select
        id="window"
        value={value}
        onChange={(e) => void navigate(`/mining?window=${e.target.value}`, { replace: true })}
      >
        {WINDOWS.map((w) => (
          <option key={w} value={w}>
            {formatNumber(w)}
          </option>
        ))}
      </select>
    </form>
  );
}

function Reorgs() {
  const reorgs = useQuery({ queryKey: ["reorgs"], queryFn: api.reorgs });
  return (
    <Section title="Reorganisations seen by this explorer">
      <QueryView query={reorgs} what="reorganisations">
        {(r) => (
          <>
            <p className="card-text">
              Blocks this explorer indexed and then undid when its node switched to another chain. Other nodes may have
              seen different ones. {formatNumber(r.recorded)} recorded since this index began, and the latest{" "}
              {formatNumber(r.kept)} are kept. The explorer undoes at most {formatNumber(r.max_reorg)} blocks at once.
            </p>
            <h3 className="card-subhead">By depth</h3>
            {/* No chart of nine empty bars: with nothing kept there is nothing to count. */}
            {r.histogram.entries === 0 ? (
              <p className="card-text">
                No reorganisations yet, so no depths to count.
              </p>
            ) : (
              <>
                <p className="card-text">
                  How many blocks each of the {formatNumber(r.histogram.entries)} kept{" "}
                  {r.histogram.entries === 1 ? "reorganisation" : "reorganisations"} undid. Deep ones are rare on a healthy
                  network. One deeper than a few blocks is worth a look at the node.
                </p>
                <BarChart
                  title="Reorganisations by depth"
                  summary={`How many of the ${r.histogram.entries} kept reorganisations undid each number of blocks.`}
                  bars={r.histogram.buckets.map((b) => ({
                    label: b.max === null ? `${b.min}+` : b.min === b.max ? String(b.min) : `${b.min}–${b.max}`,
                    value: b.count,
                    text: `${depthRange(b.min, b.max)}: ${formatNumber(b.count)}`,
                  }))}
                  yLabel={(v) => formatNumber(Math.round(v))}
                />
                <ChartData>
                  <Table
                    reflow={false}
                    caption="Reorganisations by depth"
                    rows={r.histogram.buckets}
                    rowKey={(b) => String(b.min)}
                    columns={[
                      { header: "Blocks undone", rowHeader: true, cell: (b) => depthRange(b.min, b.max) },
                      { header: "Reorganisations", align: "end", cell: (b) => formatNumber(b.count) },
                    ]}
                  />
                </ChartData>
              </>
            )}
            <h3 className="card-subhead">The latest</h3>
            <Table
              reflow={false}
              caption="Reorganisations, newest first"
              captionHidden
              rows={r.reorgs}
              rowKey={(x) => String(x.seq)}
              empty="None so far."
              columns={[
                { header: "When", rowHeader: true, cell: (x) => formatTime(x.time) },
                { header: "Depth", align: "end", cell: (x) => `${formatNumber(x.depth)} ${x.depth === 1 ? "block" : "blocks"}` },
                { header: "Forked after", hideNarrow: true, cell: (x) => <BlockLink height={x.fork_height} /> },
                {
                  header: "Blocks undone",
                  cell: (x) => (
                    <ul className="plain-list">
                      {x.blocks.map((b) => (
                        <li key={b.hash}>
                          {formatNumber(b.height)} · <Hash value={b.hash} keep={8} />
                        </li>
                      ))}
                    </ul>
                  ),
                },
              ]}
            />
          </>
        )}
      </QueryView>
    </Section>
  );
}

/** A rate as the figure: the number at display size, its unit ("H/s", "kH/s") set smaller beside it. */
function FigureRate({ text }: { text: string }) {
  const at = text.search(/\s\S+$/);
  if (at < 0) return <>{text}</>;
  return (
    <>
      {text.slice(0, at)}
      <span className="figure-unit">{text.slice(at + 1)}</span>
    </>
  );
}

export function MiningPage() {
  usePageTitle("Mining and security");
  const [params] = useSearchParams();
  const win = windowParam(params);
  const mining = useQuery({
    queryKey: ["mining", win],
    queryFn: () => api.mining(win),
    placeholderData: keepPreviousData,
  });

  return (
    <>
      <div className="page-head">
        <h1>Mining and security</h1>
        <p className="lede">How much work the chain gets, and how much stands behind a confirmation.</p>
      </div>
      <InsightsNav />
      <QueryView query={mining} what="mining figures">
        {(m) => {
          const rate = m.hashrate;
          const iv = m.intervals;
          return (
            <div className="stack">
              {/* The hash rate is the view's key figure, on its name plate (1–8), with how it was estimated as its
                  source; the other figures on a sheet beside it (9–12), with the window they are worked out over. */}
              <div className="grid-12 mining-top">
                <div className="col-figure">
                  <NamePlate
                    label="Hash rate (estimate)"
                    value={rate ? <FigureRate text={formatRate(rate.hashes_per_second)} /> : "—"}
                    source={
                      rate
                        ? `The work of the last ${formatNumber(rate.blocks)} blocks (${formatHashes(rate.work)}) divided by the ${formatDuration(rate.seconds)} they took. Block times and intervals vary, so it is an estimate.`
                        : "Not enough blocks yet to estimate a hash rate."
                    }
                  />
                </div>
                <Figures id="mining-figures" title="Mining figures" className="col-context" after={<WindowPicker value={win} />}>
                  <Ledger
                    rows={[
                      { label: "Difficulty", value: trimDecimal(m.difficulty) },
                      { label: "Median interval", value: iv.median === null ? "—" : formatSeconds(iv.median) },
                      { label: "Target interval", value: formatSeconds(m.target_spacing) },
                    ]}
                  />
                </Figures>
              </div>
              <Section title={`Difficulty, last ${formatNumber(m.recent.length)} blocks`}>
                <LineChart
                  title="Difficulty by block height"
                  summary={`Difficulty from block ${m.recent[0]?.height ?? 0} to ${m.recent.at(-1)?.height ?? 0}; now ${trimDecimal(m.difficulty)}.`}
                  points={m.recent.map((r) => ({
                    x: r.height,
                    y: Number(r.difficulty),
                    text: `Block ${formatNumber(r.height)}: difficulty ${trimDecimal(r.difficulty)}`,
                  }))}
                  xLabel={(x) => `block ${formatNumber(x)}`}
                  yLabel={formatTick}
                />
                <ChartData>
                  <Table
                    reflow={false}
                    caption="Difficulty, interval and transactions per block"
                    rows={[...m.recent].reverse()}
                    rowKey={(r) => String(r.height)}
                    columns={[
                      { header: "Block", rowHeader: true, cell: (r) => <BlockLink height={r.height} /> },
                      { header: "Mined", hideNarrow: true, cell: (r) => formatTime(r.time) },
                      { header: "Interval", align: "end", cell: (r) => formatSeconds(r.interval) },
                      { header: "Difficulty", align: "end", cell: (r) => trimDecimal(r.difficulty) },
                      { header: "Transactions", align: "end", cell: (r) => formatNumber(r.tx_count) },
                    ]}
                  />
                </ChartData>
              </Section>
              <Section title="Block intervals">
                <p className="card-text">
                  Time between consecutive blocks over the last {formatNumber(iv.count)}. Mean{" "}
                  {iv.mean === null ? "—" : formatSeconds(iv.mean)}, shortest {iv.min === null ? "—" : formatSeconds(iv.min)},
                  longest {iv.max === null ? "—" : formatSeconds(iv.max)}. A block&rsquo;s time only has to be later than the
                  median of the eleven before it, so an interval can be 0 or less.
                </p>
                <BarChart
                  title="Blocks by interval"
                  summary={`How many of the last ${iv.count} intervals fall in each range of seconds.`}
                  bars={iv.buckets.map((b) => ({
                    label: intervalRange(b.min, b.max),
                    value: b.count,
                    text: `${intervalRange(b.min, b.max)}: ${formatNumber(b.count)} ${b.count === 1 ? "block" : "blocks"}`,
                  }))}
                  yLabel={(v) => formatNumber(Math.round(v))}
                />
                <ChartData>
                  <Table
                    reflow={false}
                    caption="Intervals by range"
                    rows={iv.buckets}
                    rowKey={(b) => b.label}
                    columns={[
                      { header: "Interval", rowHeader: true, cell: (b) => intervalRange(b.min, b.max) },
                      { header: "Relative to the target", cell: (b) => b.label },
                      { header: "Blocks", align: "end", cell: (b) => formatNumber(b.count) },
                    ]}
                  />
                </ChartData>
              </Section>
              <Section title="Hash rate by day (estimate)">
                <p className="card-text">
                  Each bar is {formatNumber(m.history.bucket_blocks)} blocks, a day at the target interval. Its height is
                  their work divided by the time they took. The first starts at block 1, because the genesis block&rsquo;s
                  time is set before launch.{" "}
                  {m.history.days > m.history.buckets.length
                    ? `The latest ${formatNumber(m.history.buckets.length)} of ${formatNumber(m.history.days)} days.`
                    : ""}
                </p>
                <BarChart
                  title="Estimated hash rate per day of blocks"
                  summary={`${m.history.buckets.length} days of blocks.`}
                  bars={m.history.buckets.map((b) => ({
                    label: `${formatNumber(b.from_height)}`,
                    value: Number(b.hashes_per_second),
                    text: `Blocks ${formatNumber(b.from_height)}–${formatNumber(b.to_height)}: ${formatRate(b.hashes_per_second)}`,
                  }))}
                  yLabel={(v) => (v >= 1000 ? formatRate(v.toFixed(3)) : `${formatTick(v)} H/s`)}
                />
                <ChartData>
                  <Table
                    reflow={false}
                    caption="Blocks per day bucket"
                    rows={[...m.history.buckets].reverse()}
                    rowKey={(b) => String(b.index)}
                    columns={[
                      {
                        header: "Blocks",
                        rowHeader: true,
                        cell: (b) => `${formatNumber(b.from_height)}–${formatNumber(b.to_height)}`,
                      },
                      { header: "Ended", hideNarrow: true, cell: (b) => formatTime(b.last_time) },
                      { header: "Took", align: "end", cell: (b) => formatDuration(b.seconds) },
                      { header: "Hash rate", align: "end", cell: (b) => formatRate(b.hashes_per_second) },
                      { header: "Difficulty at the end", align: "end", hideNarrow: true, cell: (b) => trimDecimal(b.difficulty) },
                      { header: "Transactions", align: "end", cell: (b) => formatNumber(b.txs) },
                    ]}
                  />
                </ChartData>
              </Section>
              <Section title="Work behind a confirmation">
                <p className="card-text">
                  A confirmation is as strong as the work on top of it. To undo a block, an attacker must redo that work
                  and overtake the chain. Each block and transaction page shows this work, in hashes and in time at the
                  network&rsquo;s hash rate. Hash power can be rented, so on a young network, wait longer for large
                  amounts.
                </p>
                <p className="card-text">
                  The whole chain to block {m.tip ? formatNumber(m.tip.height) : "—"}: {formatHashes(m.chain_work)}.
                </p>
              </Section>
              <Reorgs />
            </div>
          );
        }}
      </QueryView>
    </>
  );
}
