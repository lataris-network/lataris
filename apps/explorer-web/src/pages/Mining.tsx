import { formatTime, Hash, Ledger, NamePlate, NBSP } from "@ltr/ui-kit";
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
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { BlockLink, DataTable, Figures, QueryView, Section } from "./common";
import { InsightsNav } from "./Insights";

/** Windows offered, in blocks. */
export const WINDOWS = [30, 120, 500, 1000];

export function windowParam(params: URLSearchParams): number {
  const n = Number(params.get("window") ?? "120");
  return WINDOWS.includes(n) ? n : 120;
}

/** The choice of how many blocks to look back over; it keeps the page it is on (`to`). */
export function WindowPicker({ value, to = "/mining" }: { value: number; to?: string }) {
  const x = useTexts();
  const navigate = useNavigate();
  return (
    <form className="window-picker" onSubmit={(e) => e.preventDefault()}>
      <label htmlFor="window">{x.t("mining.window")}</label>
      <select
        id="window"
        value={value}
        onChange={(e) => void navigate(`${to}?window=${e.target.value}`, { replace: true })}
      >
        {WINDOWS.map((w) => (
          <option key={w} value={w}>
            {x.count(w)}
          </option>
        ))}
      </select>
    </form>
  );
}

function Reorgs() {
  const x = useTexts();
  const { t } = x;
  const reorgs = useQuery({ queryKey: ["reorgs"], queryFn: api.reorgs });
  return (
    <Section title={t("mining.reorgs_title")}>
      <QueryView query={reorgs} what="reorgs">
        {(r) => (
          <>
            <p className="card-text">
              {t("mining.reorgs_text", { recorded: x.count(r.recorded), kept: x.count(r.kept), count: r.kept, max: x.n("blocks", r.max_reorg) })}
            </p>
            <h3 className="card-subhead">{t("mining.by_depth")}</h3>
            {/* No chart of nine empty bars: with nothing kept there is nothing to count. */}
            {r.histogram.entries === 0 ? (
              <p className="card-text">
                {t("mining.no_reorgs")}
              </p>
            ) : (
              <>
                <p className="card-text">
                  {x.n("mining.depth_text", r.histogram.entries)}
                </p>
                <BarChart
                  title={t("mining.depth_title")}
                  summary={x.n("mining.depth_summary", r.histogram.entries)}
                  bars={r.histogram.buckets.map((b) => ({
                    label: b.max === null ? `${b.min}+` : b.min === b.max ? String(b.min) : `${b.min}–${b.max}`,
                    value: b.count,
                    text: `${depthRange(b.min, b.max, x)}: ${x.count(b.count)}`,
                  }))}
                  yLabel={(v) => x.count(Math.round(v))}
                />
                <ChartData>
                  <DataTable
                    reflow={false}
                    caption={t("mining.depth_title")}
                    rows={r.histogram.buckets}
                    rowKey={(b) => String(b.min)}
                    columns={[
                      { header: t("mining.undone"), rowHeader: true, cell: (b) => depthRange(b.min, b.max, x) },
                      { header: t("mining.reorgs"), align: "end", cell: (b) => x.count(b.count) },
                    ]}
                  />
                </ChartData>
              </>
            )}
            <h3 className="card-subhead">{t("mining.latest")}</h3>
            <DataTable
              reflow={false}
              caption={t("mining.reorgs_caption")}
              captionHidden
              rows={r.reorgs}
              rowKey={(e) => String(e.seq)}
              empty={t("mining.none")}
              columns={[
                { header: t("mining.when"), rowHeader: true, cell: (e) => formatTime(e.time) },
                { header: t("mining.depth"), align: "end", cell: (e) => x.n("blocks", e.depth) },
                { header: t("mining.forked"), hideNarrow: true, cell: (e) => <BlockLink height={e.fork_height} /> },
                {
                  header: t("mining.undone"),
                  cell: (e) => (
                    <ul className="plain-list">
                      {e.blocks.map((b) => (
                        <li key={b.hash}>
                          {x.count(b.height)} · <Hash value={b.hash} keep={8} />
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
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("insights.mining.name"));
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
        <h1>{t("insights.mining.name")}</h1>
        <p className="lede">{t("mining.lede")}</p>
      </div>
      <InsightsNav />
      <QueryView query={mining} what="mining">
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
                    label={t("mining.rate_label")}
                    value={rate ? <FigureRate text={formatRate(rate.hashes_per_second, x)} /> : "—"}
                    source={
                      rate
                        ? t("mining.rate_source", { count: rate.blocks, n: x.count(rate.blocks), work: formatHashes(rate.work, x), duration: formatDuration(rate.seconds, x) })
                        : t("mining.rate_few")
                    }
                  />
                </div>
                <Figures id="mining-figures" title={t("mining.figures")} className="col-context" after={<WindowPicker value={win} />}>
                  <Ledger
                    rows={[
                      { label: t("col.difficulty"), value: trimDecimal(m.difficulty, x) },
                      { label: t("mining.median"), value: iv.median === null ? "—" : formatSeconds(iv.median, x) },
                      { label: t("mining.target"), value: formatSeconds(m.target_spacing, x) },
                    ]}
                  />
                </Figures>
              </div>
              <Section title={x.n("mining.diff_title", m.recent.length)}>
                <LineChart
                  title={t("mining.diff_chart")}
                  summary={t("mining.diff_summary", { from: x.count(m.recent[0]?.height ?? 0), to: x.count(m.recent.at(-1)?.height ?? 0), now: trimDecimal(m.difficulty, x) })}
                  points={m.recent.map((r) => ({
                    x: r.height,
                    y: Number(r.difficulty),
                    text: t("mining.diff_point", { height: x.count(r.height), value: trimDecimal(r.difficulty, x) }),
                  }))}
                  xLabel={(v) => t("mining.x_block", { height: x.count(v) })}
                  yLabel={(v) => formatTick(v, x)}
                />
                <ChartData>
                  <DataTable
                    reflow={false}
                    caption={t("mining.diff_table")}
                    rows={[...m.recent].reverse()}
                    rowKey={(r) => String(r.height)}
                    columns={[
                      { header: t("col.block"), rowHeader: true, cell: (r) => <BlockLink height={r.height} /> },
                      { header: t("col.mined"), hideNarrow: true, cell: (r) => formatTime(r.time) },
                      { header: t("col.interval"), align: "end", cell: (r) => formatSeconds(r.interval, x) },
                      { header: t("col.difficulty"), align: "end", cell: (r) => trimDecimal(r.difficulty, x) },
                      { header: t("col.transactions"), align: "end", cell: (r) => x.count(r.tx_count) },
                    ]}
                  />
                </ChartData>
              </Section>
              <Section title={t("mining.intervals")}>
                <p className="card-text">
                  {t("mining.intervals_text", {
                    count: iv.count,
                    n: x.count(iv.count),
                    mean: iv.mean === null ? "—" : formatSeconds(iv.mean, x),
                    min: iv.min === null ? "—" : formatSeconds(iv.min, x),
                    max: iv.max === null ? "—" : formatSeconds(iv.max, x),
                  })}
                </p>
                <BarChart
                  title={t("mining.by_interval")}
                  summary={x.n("mining.interval_summary", iv.count)}
                  bars={iv.buckets.map((b) => ({
                    label: intervalRange(b.min, b.max, x),
                    value: b.count,
                    text: `${intervalRange(b.min, b.max, x)}: ${x.n("blocks", b.count)}`,
                  }))}
                  yLabel={(v) => x.count(Math.round(v))}
                />
                <ChartData>
                  <DataTable
                    reflow={false}
                    caption={t("mining.interval_table")}
                    rows={iv.buckets}
                    rowKey={(b) => b.label}
                    columns={[
                      { header: t("col.interval"), rowHeader: true, cell: (b) => intervalRange(b.min, b.max, x) },
                      { header: t("mining.relative"), cell: (b) => b.label },
                      { header: t("nav.blocks"), align: "end", cell: (b) => x.count(b.count) },
                    ]}
                  />
                </ChartData>
              </Section>
              <Section title={t("mining.by_day")}>
                <p className="card-text">
                  {t("mining.by_day_text", { count: m.history.bucket_blocks, n: x.count(m.history.bucket_blocks) })}
                  {m.history.days > m.history.buckets.length
                    ? ` ${t("mining.latest_days", { count: m.history.days, shown: x.count(m.history.buckets.length), total: x.count(m.history.days) })}`
                    : ""}
                </p>
                <BarChart
                  title={t("mining.by_day_chart")}
                  summary={x.n("mining.days_of_blocks", m.history.buckets.length)}
                  bars={m.history.buckets.map((b) => ({
                    label: x.count(b.from_height),
                    value: Number(b.hashes_per_second),
                    text: t("mining.bar_text", { from: x.count(b.from_height), to: x.count(b.to_height), rate: formatRate(b.hashes_per_second, x) }),
                  }))}
                  yLabel={(v) => (v >= 1000 ? formatRate(v.toFixed(3), x) : `${formatTick(v, x)}${NBSP}H/s`)}
                />
                <ChartData>
                  <DataTable
                    reflow={false}
                    caption={t("mining.day_table")}
                    rows={[...m.history.buckets].reverse()}
                    rowKey={(b) => String(b.index)}
                    columns={[
                      {
                        header: t("nav.blocks"),
                        rowHeader: true,
                        cell: (b) => `${x.count(b.from_height)}–${x.count(b.to_height)}`,
                      },
                      { header: t("mining.ended"), hideNarrow: true, cell: (b) => formatTime(b.last_time) },
                      { header: t("mining.took"), align: "end", cell: (b) => formatDuration(b.seconds, x) },
                      { header: t("col.hashrate"), align: "end", cell: (b) => formatRate(b.hashes_per_second, x) },
                      { header: t("mining.diff_end"), align: "end", hideNarrow: true, cell: (b) => trimDecimal(b.difficulty, x) },
                      { header: t("col.transactions"), align: "end", cell: (b) => x.count(b.txs) },
                    ]}
                  />
                </ChartData>
              </Section>
              <Section title={t("mining.work_title")}>
                <p className="card-text">
                  {t("mining.work_text")}
                </p>
                <p className="card-text">
                  {t("mining.chain", { height: m.tip ? x.count(m.tip.height) : "—", work: formatHashes(m.chain_work, x) })}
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
