// Small SVG charts for the insight pages, drawn like the overview's block strip: engraved
// ink lines and seams on a recessed sheet, no colour and no gradient of their own (the view's key figure is
// on its name plate). One series each (the section's title names it), so no legend; every chart comes with a
// sentence and its numbers as a table (see `ChartData`), which is also how a keyboard or screen-reader user
// reads it.

import {
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { useTexts } from "./i18n/use";

const HEIGHT = 220;
const PAD = { top: 16, right: 12, bottom: 30, left: 72 };

/** The width of the element `ref` points at, kept current. */
export function useWidth(): [RefObject<HTMLDivElement | null>, number] {
  const ref = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(640);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => setWidth(Math.max(200, Math.floor(el.clientWidth)));
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, width];
}

/** A round upper bound for an axis: 1, 2 or 5 × 10^k at or above `v`. */
export function niceCeil(v: number): number {
  if (!(v > 0)) return 1;
  const p = 10 ** Math.floor(Math.log10(v));
  for (const m of [1, 2, 5, 10]) if (m * p >= v) return m * p;
  return 10 * p;
}

interface Frame {
  title: string;
  /** One sentence for screen readers: what the chart shows and its range. */
  summary: string;
  yLabel: (v: number) => string;
}

function Shell({
  title,
  summary,
  width,
  children,
  readout,
}: Frame & { width: number; children: ReactNode; readout: ReactNode }) {
  const id = useId();
  return (
    <>
      <svg
        className="chart-svg"
        width={width}
        height={HEIGHT}
        viewBox={`0 0 ${width} ${HEIGHT}`}
        role="img"
        aria-labelledby={`${id}-t ${id}-d`}
      >
        <title id={`${id}-t`}>{title}</title>
        <desc id={`${id}-d`}>{summary}</desc>
        {children}
      </svg>
      <p className="chart-readout" aria-hidden="true">
        {readout ?? " "}
      </p>
    </>
  );
}

function YAxis({ width, ticks: all, y, label }: { width: number; ticks: number[]; y: (v: number) => number; label: (v: number) => string }) {
  // Ticks whose labels read the same (0.5 rounded to "1" beside 1) are dropped, so no two lines claim one value.
  const ticks = all.filter((t, i) => all.findIndex((u) => label(u) === label(t)) === i);
  return (
    <g className="chart-axis">
      {ticks.map((t, i) => (
        <g key={t}>
          {/* The lowest line is the baseline, a full ink rule like the strip's time axis; the others hairlines. */}
          <line x1={PAD.left} x2={width - PAD.right} y1={Math.round(y(t)) + 0.5} y2={Math.round(y(t)) + 0.5} className={i === 0 ? "chart-grid chart-base" : "chart-grid"} />
          <text x={PAD.left - 8} y={y(t)} dy="0.32em" textAnchor="end">
            {label(t)}
          </text>
        </g>
      ))}
    </g>
  );
}

function useHover(n: number, width: number) {
  const [hover, setHover] = useState<number | null>(null);
  const plotW = width - PAD.left - PAD.right;
  const onMove = (e: ReactPointerEvent<SVGRectElement>) => {
    const box = e.currentTarget.getBoundingClientRect();
    const frac = (e.clientX - box.left) / Math.max(1, box.width);
    setHover(Math.min(n - 1, Math.max(0, Math.floor(frac * n))));
  };
  const overlay = (
    <rect
      x={PAD.left}
      y={PAD.top}
      width={plotW}
      height={HEIGHT - PAD.top - PAD.bottom}
      fill="transparent"
      onPointerMove={onMove}
      onPointerLeave={() => setHover(null)}
    />
  );
  return { hover, overlay };
}

export interface LinePoint {
  x: number;
  y: number;
  /** What the hover readout says about this point. */
  text: string;
}

/** A line over `points` (oldest first), with first and last x labelled. */
export function LineChart({
  points,
  xLabel,
  ...frame
}: Frame & { points: LinePoint[]; xLabel: (x: number) => string }) {
  const [ref, width] = useWidth();
  const n = points.length;
  const { hover, overlay } = useHover(n, width);
  const { t } = useTexts();
  if (n === 0) return <p className="chart-empty">{t("chart.empty")}</p>;
  const ys = points.map((p) => p.y);
  let lo = Math.min(...ys);
  let hi = Math.max(...ys);
  if (lo === hi) {
    lo = lo > 0 ? 0 : lo - 1;
    hi = hi + (hi === 0 ? 1 : 0);
  }
  const plotW = width - PAD.left - PAD.right;
  const plotH = HEIGHT - PAD.top - PAD.bottom;
  const x = (i: number) => PAD.left + (n === 1 ? plotW / 2 : (i * plotW) / (n - 1));
  const y = (v: number) => PAD.top + plotH - ((v - lo) / (hi - lo)) * plotH;
  const d = points.map((p, i) => `${i === 0 ? "M" : "L"}${x(i).toFixed(1)},${y(p.y).toFixed(1)}`).join("");
  const h = hover === null ? null : points[hover];
  return (
    <div className="sheet chart-sheet">
    <div className="chart" ref={ref}>
      <Shell {...frame} width={width} readout={h?.text}>
        <YAxis width={width} ticks={[lo, (lo + hi) / 2, hi]} y={y} label={frame.yLabel} />
        <g className="chart-axis">
          <text x={PAD.left} y={HEIGHT - 8} textAnchor="start">
            {xLabel(points[0]?.x ?? 0)}
          </text>
          <text x={width - PAD.right} y={HEIGHT - 8} textAnchor="end">
            {xLabel(points[n - 1]?.x ?? 0)}
          </text>
        </g>
        <path d={d} className="chart-line" />
        {n === 1 && <circle cx={x(0)} cy={y(ys[0] ?? 0)} r={4} className="chart-dot" />}
        {h && hover !== null && (
          <g>
            <line x1={x(hover)} x2={x(hover)} y1={PAD.top} y2={HEIGHT - PAD.bottom} className="chart-cross" />
            <circle cx={x(hover)} cy={y(h.y)} r={4} className="chart-dot" />
          </g>
        )}
        {overlay}
      </Shell>
    </div>
    </div>
  );
}

export interface Bar {
  /** Axis label (may be skipped when bars are narrow). */
  label: string;
  value: number;
  /** What the hover readout says about this bar. */
  text: string;
}

/** Bars from a zero baseline. */
export function BarChart({ bars, ...frame }: Frame & { bars: Bar[] }) {
  const [ref, width] = useWidth();
  const hatch = `${useId()}-hatch`.replace(/:/g, "");
  const n = bars.length;
  const { hover, overlay } = useHover(n, width);
  const { t } = useTexts();
  if (n === 0) return <p className="chart-empty">{t("chart.empty")}</p>;
  const top = niceCeil(Math.max(...bars.map((b) => b.value)));
  const plotW = width - PAD.left - PAD.right;
  const plotH = HEIGHT - PAD.top - PAD.bottom;
  const slot = plotW / n;
  const gap = slot >= 6 ? 2 : 0;
  const y = (v: number) => PAD.top + plotH - (v / top) * plotH;
  // Label every k-th bar so labels never overlap: room for the longest label (about 7 px a character in the
  // axis's small monospace) and a gap.
  const widest = Math.max(...bars.map((b) => b.label.length)) * 7 + 12;
  const every = Math.max(1, Math.ceil(Math.max(64, widest) / slot));
  const h = hover === null ? null : bars[hover];
  // Bars are engraved, not filled: 45° hairline hatching inside a hairline outline; a narrow bar is solid ink.
  const solid = slot - gap < 6;
  return (
    <div className="sheet chart-sheet">
    <div className="chart" ref={ref}>
      <Shell {...frame} width={width} readout={h?.text}>
        <defs>
          <pattern id={hatch} width="4" height="4" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
            <line className="chart-hatch" x1="0" y1="0" x2="0" y2="4" />
          </pattern>
        </defs>
        <YAxis width={width} ticks={[0, top / 2, top]} y={y} label={frame.yLabel} />
        {bars.map((b, i) => {
          const bh = (b.value / top) * plotH;
          return bh > 0 ? (
            <rect
              key={i}
              x={PAD.left + i * slot + gap / 2}
              y={y(b.value)}
              width={Math.max(1, slot - gap)}
              height={bh}
              fill={solid || hover === i ? undefined : `url(#${hatch})`}
              className={["chart-bar", solid ? "solid" : "", hover === i ? "on" : ""].filter(Boolean).join(" ")}
            />
          ) : null;
        })}
        <g className="chart-axis">
          {bars.map((b, i) =>
            i % every === 0 ? (
              // A label that would run past the right edge ends at it instead.
              PAD.left + i * slot + slot / 2 + b.label.length * 3.5 > width ? (
                <text key={i} x={width} y={HEIGHT - 8} textAnchor="end">
                  {b.label}
                </text>
              ) : (
                <text key={i} x={PAD.left + i * slot + slot / 2} y={HEIGHT - 8} textAnchor="middle">
                  {b.label}
                </text>
              )
            ) : null,
          )}
        </g>
        {overlay}
      </Shell>
    </div>
    </div>
  );
}

/** The numbers behind a chart, as a table a keyboard or screen reader can read. */
export function ChartData({ children }: { children: ReactNode }) {
  const { t } = useTexts();
  return (
    <details className="chart-data">
      <summary>{t("chart.table")}</summary>
      {children}
    </details>
  );
}
