// The overview's strip of recent blocks: squares placed by time and sized by weight,
// engraved into a recessed sheet, with the same blocks as a table for keyboard and screen-reader users
// (`StripDrawing`), and its sentences and legend (`StripNote`), which the overview sets beside it as a
// marginal note at 1024 px and up and after it below that. Pointer users can read one block by hovering and
// open it by clicking; nothing here is needed to reach a block (the table links every one).

import { Digits, formatNumber, formatTime, NBSP, Table } from "@ltr/ui-kit";
import { type MouseEvent, useEffect, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { BlockLink } from "./pages/common";
import { formatSpan, layoutStrip, type Mark, MAX_SIDE, type StripBlock, summarise } from "./strip";

/** Height of the drawing above its time axis (px): room for about eight stacked squares. */
const PLOT = 128;
const AXIS = 26;
/** Axis labels closer than this to an end are set against that end, so none hangs off the page. */
const EDGE = 32;

function useWidth() {
  const ref = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => setWidth(Math.floor(el.clientWidth));
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, width] as const;
}

function describe(m: Mark): string {
  const b = m.block;
  const parts = [`Block ${formatNumber(b.height)}`, formatTime(b.time)];
  if (m.interval !== null) parts.push(`${formatSpan(m.interval)} after the previous block`);
  parts.push(`${formatNumber(b.tx_count)} ${b.tx_count === 1 ? "transaction" : "transactions"}`, `${formatNumber(b.weight)}${NBSP}WU`);
  return parts.join(" · ");
}

/** Seconds since the block before, by height (null for the oldest of the window). */
function intervalsOf(blocks: StripBlock[]): Map<number, number | null> {
  const list = [...blocks].sort((a, b) => a.height - b.height);
  return new Map(list.map((b, i) => [b.height, i > 0 ? b.time - (list[i - 1] as StripBlock).time : null]));
}

export function StripDrawing({
  blocks,
  freshAbove,
  labelId,
  summaryId,
}: {
  blocks: StripBlock[];
  /** Blocks above this height arrived while the page was open: they are drawn in. */
  freshAbove: number | null;
  labelId: string;
  /** The note's sentences, which describe the drawing. */
  summaryId: string;
}) {
  const [ref, width] = useWidth();
  const [hover, setHover] = useState<Mark | null>(null);
  const navigate = useNavigate();
  const layout = useMemo(() => layoutStrip(blocks, width, PLOT), [blocks, width]);
  const newestFirst = useMemo(() => [...blocks].sort((a, b) => b.height - a.height), [blocks]);
  const intervals = useMemo(() => intervalsOf(blocks), [blocks]);

  const nearest = (e: MouseEvent<SVGSVGElement>): Mark | null => {
    const box = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - box.left;
    const y = e.clientY - box.top;
    let best: Mark | null = null;
    let bestD = Infinity;
    for (const m of layout.marks) {
      const d = Math.abs(m.x - x) * 3 + Math.abs(m.y - y);
      if (d < bestD) {
        bestD = d;
        best = m;
      }
    }
    return best && Math.abs(best.x - x) <= MAX_SIDE ? best : null;
  };

  return (
    <section className="strip" aria-labelledby={labelId} aria-describedby={summaryId}>
      <h2 className="context-label strip-label" id={labelId}>
        The last {blocks.length} blocks, placed by time
      </h2>
      {/* The plot is a recessed slot; the blocks are engraved into it (app.css: ink with the engraving's
          highlight), with seams at a quarter, half and three quarters of its height to read a stack against. */}
      <div className="sheet strip-sheet">
        <div className="strip-plot" ref={ref} style={{ height: PLOT + AXIS }}>
          {width > 0 && (
            <svg
              className="strip-svg"
              width={width}
              height={PLOT + AXIS}
              viewBox={`0 0 ${width} ${PLOT + AXIS}`}
              aria-hidden="true"
              focusable="false"
              onPointerMove={(e) => setHover(nearest(e))}
              onPointerLeave={() => setHover(null)}
              onClick={(e) => {
                const m = nearest(e);
                if (m) void navigate(`/block/${m.block.hash}`);
              }}
              data-pointer={hover ? "on" : undefined}
            >
              {[0.25, 0.5, 0.75].map((f) => (
                <line key={f} className="strip-seam" x1={0} x2={width} y1={Math.round(PLOT * f) + 0.5} y2={Math.round(PLOT * f) + 0.5} />
              ))}
              {layout.gap && (
                <g className="strip-gap">
                  <path d={`M${layout.gap.x1 + 3},${PLOT - 22}V${PLOT - 28}H${layout.gap.x2 - 3}V${PLOT - 22}`} />
                  <text x={(layout.gap.x1 + layout.gap.x2) / 2} y={PLOT - 34} textAnchor="middle">
                    {formatSpan(layout.gap.seconds)} without a block
                  </text>
                </g>
              )}
              {hover && <line className="strip-cross" x1={hover.x} x2={hover.x} y1={0} y2={PLOT} />}
              <line className="strip-axis" x1={0} x2={width} y1={PLOT + 0.5} y2={PLOT + 0.5} />
              {layout.ticks.map((t, i) => (
                <g key={i} className="strip-tick">
                  <line x1={Math.round(t.x) + 0.5} x2={Math.round(t.x) + 0.5} y1={PLOT} y2={PLOT + 5} />
                  <text
                    x={t.x < EDGE ? Math.max(0, t.x - 4) : t.x > width - EDGE ? Math.min(width, t.x + 4) : t.x}
                    y={PLOT + 19}
                    textAnchor={t.x < EDGE ? "start" : t.x > width - EDGE ? "end" : "middle"}
                  >
                    {t.label}
                  </text>
                </g>
              ))}
              <g className="strip-marks">
                {layout.marks.map((m) => {
                  const h = m.size;
                  const fresh = freshAbove !== null && m.block.height > freshAbove;
                  const cls = ["mark", m.empty ? "mark-empty" : "", fresh ? "mark-new" : ""].filter(Boolean).join(" ");
                  // Open squares are drawn half a pixel in, so their 1 px outline stays inside the square.
                  const inset = m.empty ? 0.5 : 0;
                  return (
                    <rect
                      key={m.block.hash}
                      className={cls}
                      x={m.x - h / 2 + inset}
                      y={m.y - h / 2 + inset}
                      width={h - 2 * inset}
                      height={h - 2 * inset}
                    />
                  );
                })}
              </g>
            </svg>
          )}
        </div>
        <p className="strip-readout" aria-hidden="true">
          {hover ? describe(hover) : " "}
        </p>
      </div>
      <details className="strip-data">
        <summary>The {blocks.length} blocks as a table</summary>
        <Table
          caption={`The last ${blocks.length} blocks, newest first`}
          captionHidden
          reflow={false}
          rows={newestFirst}
          rowKey={(b) => b.hash}
          columns={[
            { header: "Height", rowHeader: true, cell: (b) => <BlockLink height={b.height} hash={b.hash} /> },
            { header: "Mined", cell: (b) => formatTime(b.time), hideNarrow: true },
            {
              header: "Interval",
              align: "end",
              cell: (b) => {
                const v = intervals.get(b.height);
                return v === null || v === undefined ? "—" : formatSpan(v);
              },
            },
            { header: "Transactions", align: "end", cell: (b) => <Digits value={b.tx_count} />, hideNarrow: true },
            { header: "Weight (WU)", align: "end", cell: (b) => <Digits value={b.weight} /> },
          ]}
        />
      </details>
    </section>
  );
}

/** The strip's sentences and its legend. */
export function StripNote({
  blocks,
  targetSpacing,
  summaryId,
}: {
  blocks: StripBlock[];
  targetSpacing?: number | null;
  summaryId: string;
}) {
  const summary = useMemo(() => summarise(blocks, targetSpacing), [blocks, targetSpacing]);
  return (
    <div className="strip-note">
      <p className="strip-summary" id={summaryId}>
        {summary}
      </p>
      <p className="strip-legend">
        <span className="strip-key">
          <svg viewBox="0 0 12 12" width="12" height="12" aria-hidden="true" focusable="false">
            <rect className="mark" x="0" y="0" width="12" height="12" />
          </svg>
          A block. Its area shows its weight.
        </span>{" "}
        <span className="strip-key">
          <svg viewBox="0 0 12 12" width="12" height="12" aria-hidden="true" focusable="false">
            <rect className="mark mark-empty" x="0.5" y="0.5" width="11" height="11" />
          </svg>
          A block with only its coinbase.
        </span>{" "}
        <span>Blocks found close together stack.</span>
      </p>
    </div>
  );
}
