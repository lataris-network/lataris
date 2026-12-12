import { Amount, Digits, formatTime, Ledger, NamePlate, NBSP, Sheet, Status } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { type ReactNode, useState } from "react";
import { api, type HalvingCountdown, type Supply } from "../api";
import { ChartData, useWidth } from "../chart";
import { rich } from "../i18n/parts";
import { type Texts } from "../i18n/text";
import { useTexts } from "../i18n/use";
import { formatDay, formatSeconds, ordinal } from "../insight";
import { type Era, issuanceEras } from "../issuance";
import { usePageTitle } from "../layout";
import { BlockLink, DataTable, Figures, QueryView, Section } from "./common";
import { InsightsNav } from "./Insights";

/** A small mono tag after a value that is worked out rather than read from the chain. */
function Estimate() {
  const { t } = useTexts();
  return <span className="label tag">{t("supply.estimate")}</span>;
}

function NodeCheck({ s }: { s: Supply }) {
  const x = useTexts();
  const { t } = x;
  const n = s.node;
  if (!n.compared) {
    return (
      <>
        <p className="card-text">{t("supply.not_compared", { reason: n.reason })}</p>
        {n.utxo_value !== undefined && n.height !== undefined && (
          <Sheet className="figures-sheet">
          <Ledger
            rows={[
              { label: t("supply.node_count"), value: <Digits value={n.height} /> },
              { label: t("supply.value_there"), value: <Amount units={n.utxo_value} mode="ledger" /> },
              { label: t("supply.outputs_there"), value: <Digits value={n.utxo_count ?? 0} /> },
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
          {same ? <Status kind="done">{t("supply.matches")}</Status> : <Status kind="failed">{t("supply.differs")}</Status>}{" "}
          {t("supply.node_text", { height: x.count(n.height), time: x.iso(formatTime(n.fetched_at)) })}
        </p>
      }
    >
      <Sheet className="figures-sheet">
        <Ledger
          rows={[
            { label: t("supply.value_node"), value: <Amount units={n.utxo_value} mode="ledger" /> },
            { label: t("supply.outputs_node"), value: <Digits value={n.utxo_count} /> },
            { label: t("supply.diff_value"), value: <Amount units={n.difference} signed mode="ledger" /> },
            { label: t("supply.diff_outputs"), value: <Digits value={n.count_difference} /> },
          ]}
        />
      </Sheet>
    </Split>
  );
}

/** The next halving and the launch's free period, counted from the tip. */
function Countdown({ c }: { c: HalvingCountdown }) {
  const x = useTexts();
  const { t } = x;
  const next = c.next_halving;
  const launch = c.launch_period;
  const note = (
    <>
      {launch && (
        <p className="card-text">
          {launch.ended ? (
            <>
              {t("supply.launch_over", { last: x.count(launch.last_free_height), first: x.count(launch.first_paid_height) })}
            </>
          ) : (
            <>
              {rich(
                x,
                launch.estimated_time === null ? "supply.launch_running" : "supply.launch_running_date",
                { subsidy: <Amount units={launch.first_subsidy} /> },
                {
                  last: x.count(launch.last_free_height),
                  first: x.count(launch.first_paid_height),
                  blocks: x.n("blocks", launch.blocks_left),
                  date: launch.estimated_time === null ? "" : formatDay(launch.estimated_time),
                },
              )}
            </>
          )}
        </p>
      )}
      <p className="card-text estimate-note">
        <Estimate /> {t("supply.dates_note", { interval: formatSeconds(c.target_spacing, x) })}
      </p>
    </>
  );
  return (
    <Section title={t("supply.next_halving")}>
      <Split note={note}>
        {next ? (
          <Sheet className="figures-sheet">
          <Ledger
            rows={[
              { label: t("supply.at_block"), value: <Digits value={next.height} /> },
              {
                label: t("supply.to_go"),
                value: <Digits value={next.blocks_left} />,
                sub: rich(x, "supply.after_block", { block: <Digits value={c.tip_height} /> }),
              },
              {
                label: t("supply.subsidy"),
                // One line: "50 → 25 LTR", the ticker once.
                value: (
                  <span className="nowrap">
                    <Amount units={next.subsidy_before} ticker={false} /> → <Amount units={next.subsidy_after} />
                  </span>
                ),
                sub: t("supply.subsidy_sub", { ordinal: ordinal(next.number, x) }),
              },
              {
                label: t("supply.est_date"),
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
          <p className="card-text">{t("supply.no_halvings")}</p>
        )}
      </Split>
    </Section>
  );
}

const DRAW_H = 160;
const AXIS = 26;

/** Three significant figures of a share, in per cent: `0.000762`, `12.5`, `100`. */
function percent(part: number, whole: number, x: Texts): string {
  if (whole <= 0) return "—";
  const p = (part / whole) * 100;
  if (p === 0) return "0";
  return x.dec(String(Number(p.toPrecision(3))));
}

/** The schedule drawn: what it has issued by each height, era by era, with the tip marked. An engraved ink line
 * on a recessed sheet, as the overview's strip; its sentence and its table say the same in words and numbers. */
function IssuanceDrawing({ eras, s, tip }: { eras: Era[]; s: Supply; tip: number }) {
  const x = useTexts();
  const { t } = x;
  const [ref, width] = useWidth();
  const [hover, setHover] = useState<Era | null>(null);
  const end = (eras.at(-1) as Era).to;
  const most = s.schedule.most_ever;
  const px = (height: number) => (height / end) * width;
  const y = (units: number) => DRAW_H - (units / most) * (DRAW_H - 8);
  let path = `M0,${DRAW_H}`;
  let before = 0;
  for (const e of eras) {
    path += `L${px(e.from).toFixed(1)},${y(before).toFixed(1)}L${px(e.to + 1).toFixed(1)},${y(e.issuedAtEnd).toFixed(1)}`;
    before = e.issuedAtEnd;
  }
  const halfway = eras.find((e) => e.issuedAtEnd * 2 >= most);
  // A tick every 4 eras, or every 8 or 16 when the labels would run into each other (about 84 px each).
  const eraWidth = width / Math.max(1, eras.length);
  const step = [4, 8, 16].find((n) => n * eraWidth >= 84) ?? 32;
  const ticks = eras.filter((e) => e.index % step === 0 && e.index > 0);
  const tipX = Math.max(0.5, Math.round(px(tip)) + 0.5);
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
              {hover && <line className="strip-cross" x1={px(hover.to + 1)} x2={px(hover.to + 1)} y1={0} y2={DRAW_H} />}
              <line className="issuance-tip" x1={tipX} x2={tipX} y1={4} y2={DRAW_H} />
              <text className="issuance-tip-label" x={tipX + 6} y={DRAW_H - 10}>
                {t("supply.tip_label", { height: x.count(tip) })}
              </text>
              <text className="issuance-cap-label" x={width - 4} y={y(most) + 16} textAnchor="end">
                {t("supply.cap_label")}
              </text>
              <line className="strip-axis" x1={0} x2={width} y1={DRAW_H + 0.5} y2={DRAW_H + 0.5} />
              {ticks.map((e) => {
                const tx = Math.round(px(e.from)) + 0.5;
                return (
                  <g key={e.index} className="strip-tick">
                    <line x1={tx} x2={tx} y1={DRAW_H} y2={DRAW_H + 5} />
                    {tx < width - 44 && (
                      <text x={tx} y={DRAW_H + 19} textAnchor="middle">
                        {x.count(e.from)}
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
          ? t("supply.era_readout", { era: x.count(hover.index + 1), from: x.count(hover.from), to: x.count(hover.to), subsidy: x.ltr(hover.subsidy), percent: percent(hover.issuedAtEnd, most, x) })
          : " "}
      </p>
      </div>
      <p className="issuance-summary">
        {rich(
          x,
          "supply.summary",
          { issued: <Amount units={s.schedule.issued} /> },
          {
            tip: x.count(tip),
            percent: percent(s.schedule.issued, most, x),
            interval: x.count(s.schedule.halving_interval),
            count: s.schedule.halving_interval,
            half: halfway ? x.count(halfway.to) : "—",
            end: x.count(end),
            eras: x.count(eras.length),
          },
        )}
      </p>
      <ChartData>
        <DataTable
          caption={t("supply.eras_caption")}
          reflow={false}
          rows={eras}
          rowKey={(e) => String(e.index)}
          columns={[
            { header: t("supply.era"), rowHeader: true, cell: (e) => <Digits value={e.index + 1} /> },
            { header: t("nav.blocks"), cell: (e) => `${x.count(e.from)}–${x.count(e.to)}` },
            { header: t("supply.subsidy_ltr"), align: "end", cell: (e) => <Amount units={e.subsidy} mode="ledger" ticker={false} /> },
            { header: t("supply.issued_end"), align: "end", hideNarrow: true, cell: (e) => <Amount units={e.issuedAtEnd} mode="ledger" ticker={false} /> },
          ]}
        />
      </ChartData>
    </div>
  );
}

export function SupplyPage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("insights.supply.name"));
  const supply = useQuery({ queryKey: ["supply"], queryFn: api.supply });

  return (
    <>
      <div className="page-head">
        <h1>{t("insights.supply.name")}</h1>
        <p className="lede">{t("supply.lede")}</p>
      </div>
      <InsightsNav />
      <QueryView query={supply} what="supply">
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
                    label={t("supply.most")}
                    units={s.schedule.most_ever}
                    source={
                      t(free ? "supply.most_source_free" : "supply.most_source")
                    }
                  />
                </div>
                <Figures id="supply-check" title={t("supply.check")} className="col-context">
                  <Ledger
                    rows={[
                      { label: t("supply.at_block"), value: s.height === null ? "—" : <BlockLink height={h} /> },
                      { label: t("supply.issued"), value: <Amount units={s.schedule.issued} mode="ledger" /> },
                      { label: t("supply.in_utxo"), value: <Amount units={s.index.utxo_value} mode="ledger" /> },
                      {
                        label: t("supply.unexplained"),
                        value: <Amount units={s.check.difference} signed mode="ledger" />,
                        sub: ok ? <Status kind="done">{t("supply.none")}</Status> : <Status kind="failed">{t("supply.failed")}</Status>,
                      },
                    ]}
                  />
                </Figures>
              </div>
              {eras && s.height !== null && (
                <Section title={t("supply.issuance")}>
                  <IssuanceDrawing eras={eras} s={s} tip={h} />
                </Section>
              )}
              <Section title={t("supply.adds_up")}>
                <Split
                  note={
                    <p className="card-text">
                      {t(ok ? "supply.ok_text" : "supply.bad_text")}{" "}
                      {rich(x, "supply.claimed_text", { claimed: <Amount units={s.index.claimed} />, fees: <Amount units={s.index.fees} /> })}
                    </p>
                  }
                >
                  {/* A reconciliation, set as a ledger on its sheet: what the schedule allows, less what was never
                      issued, is what the unspent outputs must hold; the index's own count is set under it. */}
                  <Sheet className="figures-sheet reconcile">
                  <Ledger
                    label={t("supply.recon")}
                    rows={[
                      {
                        label: (
                          <Why what={t("supply.allows", { height: x.count(h) })} why={t("supply.allows_why")} />
                        ),
                        value: <Amount units={s.schedule.issued} mode="ledger" />,
                        key: "allows",
                      },
                      {
                        label: (
                          <Why
                            what={x.n("supply.left_by", s.index.unclaimed_blocks)}
                            why={t("supply.left_why")}
                          />
                        ),
                        value: <Amount units={-s.index.unclaimed} signed={s.index.unclaimed > 0} mode="ledger" />,
                        key: "unclaimed",
                      },
                      {
                        label: <Why what={t("supply.carriers")} why={t("supply.carriers_why")} />,
                        value: <Amount units={-s.index.data_carrier_value} signed={s.index.data_carrier_value > 0} mode="ledger" />,
                        key: "data",
                      },
                    ]}
                    total={{
                      label: <Why what={t("supply.expected")} why={t("supply.expected_why")} />,
                      value: <Amount units={s.check.expected_utxo_value} mode="ledger" />,
                      key: "expected",
                    }}
                  />
                  <Ledger
                    rows={[
                      {
                        label: (
                          <Why
                            what={t("supply.index_utxo", { n: x.count(s.index.utxo_count) })}
                            why={t("supply.index_why")}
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
              <Section title={t("supply.against")}>
                <NodeCheck s={s} />
              </Section>
              {s.halving && <Countdown c={s.halving} />}
              <Section title={t("supply.claimed_less")}>
                <Split>
                  <DataTable
                    caption={x.n("supply.latest_caption", s.unclaimed.length)}
                    captionHidden
                    reflow={false}
                    rows={s.unclaimed}
                    rowKey={(r) => String(r.height)}
                    empty={t("supply.all_claimed")}
                    columns={[
                      { header: t("col.block"), rowHeader: true, cell: (r) => <BlockLink height={r.height} /> },
                      { header: t("supply.unclaimed_ltr"), align: "end", cell: (r) => <Amount units={r.unclaimed} mode="ledger" ticker={false} /> },
                    ]}
                  />
                </Split>
              </Section>
              <Section title={t("supply.schedule")}>
                <Split>
                  <Sheet className="figures-sheet">
                  <Ledger
                    rows={[
                      { label: t("supply.first"), value: <Amount units={s.schedule.initial_subsidy} mode="ledger" /> },
                      { label: t("supply.halves"), value: x.n("blocks", s.schedule.halving_interval) },
                      {
                        label: t("supply.launch"),
                        value: free ? t("supply.launch_value", { last: x.count(s.schedule.launch_free_blocks) }) : t("supply.launch_none"),
                        sub: free ? t("supply.launch_sub") : undefined,
                      },
                      {
                        label: t("supply.next_subsidy"),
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
