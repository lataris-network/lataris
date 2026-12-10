import { Amount, Digits, formatCoins, formatNumber, formatTime, Ledger, NamePlate, NBSP, Sheet, Status, Table } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { type ReactNode, useState } from "react";
import { api, type HalvingCountdown, type Supply } from "../api";
import { ChartData, useWidth } from "../chart";
import { formatDay, formatSeconds, ordinal } from "../insight";
import { type Era, issuanceEras } from "../issuance";
import { usePageTitle } from "../layout";
import { BlockLink, Figures, QueryView, Section } from "./common";
import { InsightsNav } from "./Insights";

/** A small mono tag after a value that is worked out rather than read from the chain. */
function Estimate() {
  return <span className="label tag">estimate</span>;
}

function NodeCheck({ s }: { s: Supply }) {
  const n = s.node;
  if (!n.compared) {
    return (
      <>
        <p className="card-text">Not compared: {n.reason}.</p>
        {n.utxo_value !== undefined && n.height !== undefined && (
          <Sheet className="figures-sheet">
          <Ledger
            rows={[
              { label: "Node’s count, at block", value: <Digits value={n.height} /> },
              { label: "Unspent value there", value: <Amount units={n.utxo_value} mode="ledger" /> },
              { label: "Unspent outputs there", value: <Digits value={n.utxo_count ?? 0} /> },
            ]}
          />
          </Sheet>
        )}
      </>
    );
  }
  const same = n.difference === 0 && n.count_difference === 0;
  return (
    <Split
      note={
        <p className="card-text">
          {same ? <Status kind="done">Matches</Status> : <Status kind="failed">Does not match</Status>} The node&rsquo;s own
          count at block {formatNumber(n.height)}, asked at {formatTime(n.fetched_at)}. Counting takes the node a while, so
          the explorer asks every few minutes at most.
        </p>
      }
    >
      <Sheet className="figures-sheet">
        <Ledger
          rows={[
            { label: "Unspent value (node)", value: <Amount units={n.utxo_value} mode="ledger" /> },
            { label: "Unspent outputs (node)", value: <Digits value={n.utxo_count} /> },
            { label: "Index minus node, value", value: <Amount units={n.difference} signed mode="ledger" /> },
            { label: "Index minus node, outputs", value: <Digits value={n.count_difference} /> },
          ]}
        />
      </Sheet>
    </Split>
  );
}

/** The next halving and the launch's free period, counted from the tip. */
function Countdown({ c }: { c: HalvingCountdown }) {
  const next = c.next_halving;
  const launch = c.launch_period;
  const note = (
    <>
      {launch && (
        <p className="card-text">
          {launch.ended ? (
            <>
              The launch period is over. Blocks 1 to {formatNumber(launch.last_free_height)} paid no subsidy, and
              block {formatNumber(launch.first_paid_height)} was the first to pay one.
            </>
          ) : (
            <>
              The launch period is still running. Blocks 1 to {formatNumber(launch.last_free_height)} pay no subsidy.
              Block {formatNumber(launch.first_paid_height)}, {formatNumber(launch.blocks_left)}{" "}
              {launch.blocks_left === 1 ? "block" : "blocks"} away, will be the first to pay{" "}
              <Amount units={launch.first_subsidy} />
              {launch.estimated_time === null ? "." : <>, around {formatDay(launch.estimated_time)}.</>}
            </>
          )}
        </p>
      )}
      <p className="card-text estimate-note">
        <Estimate /> Dates assume one block every {formatSeconds(c.target_spacing)}, the target interval, from the
        tip&rsquo;s time. Blocks arrive by luck, so a halving comes with its block, not on a date.
      </p>
    </>
  );
  return (
    <Section title="Next halving">
      <Split note={note}>
        {next ? (
          <Sheet className="figures-sheet">
          <Ledger
            rows={[
              { label: "At block", value: <Digits value={next.height} /> },
              {
                label: "Blocks to go",
                value: <Digits value={next.blocks_left} />,
                sub: (
                  <>
                    after block <Digits value={c.tip_height} />
                  </>
                ),
              },
              {
                label: "Subsidy",
                // One line: "50 → 25 LTR", the ticker once.
                value: (
                  <span className="nowrap">
                    <Amount units={next.subsidy_before} ticker={false} /> → <Amount units={next.subsidy_after} />
                  </span>
                ),
                sub: `a block, now and after the ${ordinal(next.number)} halving`,
              },
              {
                label: "Estimated date",
                value:
                  next.estimated_time === null ? (
                    "—"
                  ) : (
                    <>
                      {formatDay(next.estimated_time)} <Estimate />
                    </>
                  ),
              },
            ]}
          />
          </Sheet>
        ) : (
          <p className="card-text">No halvings are left. Blocks now pay fees only.</p>
        )}
      </Split>
    </Section>
  );
}

const DRAW_H = 160;
const AXIS = 26;

/** Three significant figures of a share, in per cent: `0.000762`, `12.5`, `100`. */
function percent(part: number, whole: number): string {
  if (whole <= 0) return "—";
  const p = (part / whole) * 100;
  if (p === 0) return "0";
  return String(Number(p.toPrecision(3)));
}

/** The schedule drawn: what it has issued by each height, era by era, with the tip marked. An engraved ink line
 * on a recessed sheet, as the overview's strip; its sentence and its table say the same in words and numbers. */
function IssuanceDrawing({ eras, s, tip }: { eras: Era[]; s: Supply; tip: number }) {
  const [ref, width] = useWidth();
  const [hover, setHover] = useState<Era | null>(null);
  const end = (eras.at(-1) as Era).to;
  const most = s.schedule.most_ever;
  const x = (height: number) => (height / end) * width;
  const y = (units: number) => DRAW_H - (units / most) * (DRAW_H - 8);
  let path = `M0,${DRAW_H}`;
  let before = 0;
  for (const e of eras) {
    path += `L${x(e.from).toFixed(1)},${y(before).toFixed(1)}L${x(e.to + 1).toFixed(1)},${y(e.issuedAtEnd).toFixed(1)}`;
    before = e.issuedAtEnd;
  }
  const halfway = eras.find((e) => e.issuedAtEnd * 2 >= most);
  // A tick every 4 eras, or every 8 or 16 when the labels would run into each other (about 84 px each).
  const eraWidth = width / Math.max(1, eras.length);
  const step = [4, 8, 16].find((n) => n * eraWidth >= 84) ?? 32;
  const ticks = eras.filter((e) => e.index % step === 0 && e.index > 0);
  const tipX = Math.max(0.5, Math.round(x(tip)) + 0.5);
  return (
    <div className="issuance">
      <div className="sheet chart-sheet">
      <div className="issuance-plot" ref={ref} style={{ height: DRAW_H + AXIS }}>
        {width > 0 && (
            <svg
              className="issuance-svg"
              width={width}
              height={DRAW_H + AXIS}
              viewBox={`0 0 ${width} ${DRAW_H + AXIS}`}
              aria-hidden="true"
              focusable="false"
              onPointerMove={(e) => {
                const box = e.currentTarget.getBoundingClientRect();
                const h = ((e.clientX - box.left) / Math.max(1, box.width)) * end;
                setHover(eras.find((era) => h >= era.from && h <= era.to + 1) ?? null);
              }}
              onPointerLeave={() => setHover(null)}
            >
              <line className="issuance-cap" x1={0} x2={width} y1={y(most) + 0.5} y2={y(most) + 0.5} />
              <path className="issuance-line" d={path} />
              {hover && <line className="strip-cross" x1={x(hover.to + 1)} x2={x(hover.to + 1)} y1={0} y2={DRAW_H} />}
              <line className="issuance-tip" x1={tipX} x2={tipX} y1={4} y2={DRAW_H} />
              <text className="issuance-tip-label" x={tipX + 6} y={DRAW_H - 10}>
                block {formatNumber(tip)}, the tip
              </text>
              <text className="issuance-cap-label" x={width - 4} y={y(most) + 16} textAnchor="end">
                the most that can ever be issued
              </text>
              <line className="strip-axis" x1={0} x2={width} y1={DRAW_H + 0.5} y2={DRAW_H + 0.5} />
              {ticks.map((e) => {
                const tx = Math.round(x(e.from)) + 0.5;
                return (
                  <g key={e.index} className="strip-tick">
                    <line x1={tx} x2={tx} y1={DRAW_H} y2={DRAW_H + 5} />
                    {tx < width - 44 && (
                      <text x={tx} y={DRAW_H + 19} textAnchor="middle">
                        {formatNumber(e.from)}
                      </text>
                    )}
                  </g>
                );
              })}
            </svg>
        )}
      </div>
      <p className="strip-readout" aria-hidden="true">
        {hover
          ? `Era ${hover.index + 1}: blocks ${formatNumber(hover.from)}–${formatNumber(hover.to)} pay ${formatCoins(hover.subsidy)} LTR each. ${percent(hover.issuedAtEnd, most)}${NBSP}% issued by its end.`
          : " "}
      </p>
      </div>
      <p className="issuance-summary">
        By block {formatNumber(tip)} the schedule has issued <Amount units={s.schedule.issued} />, {percent(s.schedule.issued, most)}{NBSP}% of
        the most it ever can. The subsidy halves every {formatNumber(s.schedule.halving_interval)} blocks, so half of it is issued
        by block {halfway ? formatNumber(halfway.to) : "—"} and the last of it in block {formatNumber(end)}, the end of era{" "}
        {formatNumber(eras.length)}.
      </p>
      <ChartData>
        <Table
          caption="The subsidy schedule, era by era"
          reflow={false}
          rows={eras}
          rowKey={(e) => String(e.index)}
          columns={[
            { header: "Era", rowHeader: true, cell: (e) => <Digits value={e.index + 1} /> },
            { header: "Blocks", cell: (e) => `${formatNumber(e.from)}–${formatNumber(e.to)}` },
            { header: "Subsidy (LTR)", align: "end", cell: (e) => <Amount units={e.subsidy} mode="ledger" ticker={false} /> },
            { header: "Issued by its end (LTR)", align: "end", hideNarrow: true, cell: (e) => <Amount units={e.issuedAtEnd} mode="ledger" ticker={false} /> },
          ]}
        />
      </ChartData>
    </div>
  );
}

export function SupplyPage() {
  usePageTitle("Supply check");
  const supply = useQuery({ queryKey: ["supply"], queryFn: api.supply });

  return (
    <>
      <div className="page-head">
        <h1>Supply check</h1>
        <p className="lede">Does what exists add up to what the schedule allows?</p>
      </div>
      <InsightsNav />
      <QueryView query={supply} what="supply check">
        {(s) => {
          const h = s.height ?? 0;
          const ok = s.check.ok;
          const eras = issuanceEras(s.schedule);
          const free = s.schedule.launch_free_blocks > 0;
          return (
            <div className="stack">
              {/* The ceiling is the view's key figure, on its name plate (1–8); the check's answer on a sheet
                  beside it (9–12). */}
              <div className="grid-12 supply-top">
                <div className="col-figure">
                  <NamePlate
                    label="Most that can ever be issued"
                    units={s.schedule.most_ever}
                    source={
                      <>
                        Every era added up, less{" "}
                        {free
                          ? "the genesis block and the launch period, which issue nothing"
                          : "the genesis block, which issues nothing"}
                        .
                      </>
                    }
                  />
                </div>
                <Figures id="supply-check" title="The check" className="col-context">
                  <Ledger
                    rows={[
                      { label: "At block", value: s.height === null ? "—" : <BlockLink height={h} /> },
                      { label: "Issued by the schedule", value: <Amount units={s.schedule.issued} mode="ledger" /> },
                      { label: "In unspent outputs", value: <Amount units={s.index.utxo_value} mode="ledger" /> },
                      {
                        label: "Unexplained difference",
                        value: <Amount units={s.check.difference} signed mode="ledger" />,
                        sub: ok ? <Status kind="done">none</Status> : <Status kind="failed">check failed</Status>,
                      },
                    ]}
                  />
                </Figures>
              </div>
              {eras && s.height !== null && (
                <Section title="Issuance, era by era">
                  <IssuanceDrawing eras={eras} s={s} tip={h} />
                </Section>
              )}
              <Section title="How it adds up">
                <Split
                  note={
                    <p className="card-text">
                      {ok
                        ? "The unspent outputs hold exactly what the schedule allows, less what coinbases left unclaimed."
                        : "The unspent outputs do not match the schedule. This should never happen. Please tell whoever runs this explorer."}{" "}
                      Coinbases claimed <Amount units={s.index.claimed} /> in all, and transactions paid{" "}
                      <Amount units={s.index.fees} /> in fees.
                    </p>
                  }
                >
                  {/* A reconciliation, set as a ledger on its sheet: what the schedule allows, less what was never
                      issued, is what the unspent outputs must hold; the index's own count is set under it. */}
                  <Sheet className="figures-sheet reconcile">
                  <Ledger
                    label="From the subsidy the schedule allows to the value of the unspent outputs"
                    rows={[
                      {
                        label: (
                          <Why what={`Subsidy the schedule allows for blocks 1 to ${formatNumber(h)}`} why="The genesis block pays nothing. Its one output is a message." />
                        ),
                        value: <Amount units={s.schedule.issued} mode="ledger" />,
                        key: "allows",
                      },
                      {
                        label: (
                          <Why
                            what={`Left unclaimed by ${formatNumber(s.index.unclaimed_blocks)} coinbase${s.index.unclaimed_blocks === 1 ? "" : "s"}`}
                            why="A coinbase may claim the subsidy plus the block’s fees. What it leaves is never issued, and unclaimed fees are destroyed."
                          />
                        ),
                        value: <Amount units={-s.index.unclaimed} signed={s.index.unclaimed > 0} mode="ledger" />,
                        key: "unclaimed",
                      },
                      {
                        label: <Why what="Held by data carriers" why="They cannot be spent, and their value is always 0." />,
                        value: <Amount units={-s.index.data_carrier_value} signed={s.index.data_carrier_value > 0} mode="ledger" />,
                        key: "data",
                      },
                    ]}
                    total={{
                      label: <Why what="Expected in unspent outputs" why="Fees only move coins that exist, so they cancel out." />,
                      value: <Amount units={s.check.expected_utxo_value} mode="ledger" />,
                      key: "expected",
                    }}
                  />
                  <Ledger
                    rows={[
                      {
                        label: (
                          <Why
                            what={`Unspent outputs in this explorer’s index (${formatNumber(s.index.utxo_count)})`}
                            why="Added up output by output as blocks are indexed."
                          />
                        ),
                        value: <Amount units={s.index.utxo_value} mode="ledger" />,
                        key: "index",
                      },
                    ]}
                  />
                  </Sheet>
                </Split>
              </Section>
              <Section title="Against the node">
                <NodeCheck s={s} />
              </Section>
              {s.halving && <Countdown c={s.halving} />}
              <Section title="Coinbases that claimed less">
                <Split>
                  <Table
                    caption={`The latest ${s.unclaimed.length} blocks whose coinbase claimed less than it could`}
                    captionHidden
                    reflow={false}
                    rows={s.unclaimed}
                    rowKey={(r) => String(r.height)}
                    empty="Every coinbase claimed all it could."
                    columns={[
                      { header: "Block", rowHeader: true, cell: (r) => <BlockLink height={r.height} /> },
                      { header: "Left unclaimed (LTR)", align: "end", cell: (r) => <Amount units={r.unclaimed} mode="ledger" ticker={false} /> },
                    ]}
                  />
                </Split>
              </Section>
              <Section title="The schedule">
                <Split>
                  <Sheet className="figures-sheet">
                  <Ledger
                    rows={[
                      { label: "First subsidy", value: <Amount units={s.schedule.initial_subsidy} mode="ledger" /> },
                      { label: "Halves every", value: <>{formatNumber(s.schedule.halving_interval)} blocks</> },
                      {
                        label: "Launch period",
                        value: free ? <>blocks 1 to {formatNumber(s.schedule.launch_free_blocks)}</> : "none on this network",
                        sub: free ? "pay no subsidy" : undefined,
                      },
                      {
                        label: "Next block’s subsidy",
                        value: s.schedule.next_subsidy === null ? "—" : <Amount units={s.schedule.next_subsidy} mode="ledger" />,
                      },
                    ]}
                  />
                  </Sheet>
                </Split>
              </Section>
            </div>
          );
        }}
      </QueryView>
    </>
  );
}

/** A section's ledger in columns 1–8 with its explanation in the margin (9–12), as the block page sets its
 * two ledgers: no row runs the page's full width. Below 1024 px the note follows the ledger. */
function Split({ children, note }: { children: ReactNode; note?: ReactNode }) {
  return (
    <div className="grid-12 split">
      <div className="col-figure">{children}</div>
      {note && <div className="col-context split-note">{note}</div>}
    </div>
  );
}

/** A reconciliation line's label: what it is, and why, smaller, under it. */
function Why({ what, why }: { what: string; why: string }) {
  return (
    <span className="why">
      <span>{what}</span>
      <span className="why-note">{why}</span>
    </span>
  );
}
