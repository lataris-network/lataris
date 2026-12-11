// The overview's block strip: the last blocks drawn as squares placed by their
// timestamps, so a long gap or a burst is visible, with each square's area proportional to the block's
// weight. Blocks that land in the same column (a burst) stack upwards. Pure layout and wording; the
// drawing is pages/Strip.tsx.

import { NBSP } from "@ltr/ui-kit";
import { EN, type Texts } from "./i18n/text";

const MINUS = "−";

export interface StripBlock {
  height: number;
  hash: string;
  time: number;
  weight: number;
  tx_count: number;
}

export interface Mark {
  block: StripBlock;
  /** Seconds since the block before it (null for the oldest drawn). */
  interval: number | null;
  /** Centre of the square, and its side, in px. */
  x: number;
  y: number;
  size: number;
  /** Only the coinbase: drawn open. */
  empty: boolean;
}

export interface Tick {
  x: number;
  label: string;
}

export interface Gap {
  x1: number;
  x2: number;
  seconds: number;
  /** The block that ended the wait. */
  height: number;
}

export interface StripLayout {
  marks: Mark[];
  ticks: Tick[];
  gap: Gap | null;
  /** Where the squares sit: y of the time axis. */
  baseline: number;
}

/** Largest and smallest square side (px): the heaviest block drawn is the largest. */
export const MAX_SIDE = 14;
export const MIN_SIDE = 5;
const GAP_PX = 2;

/** Oldest first, by height. */
function ordered(blocks: StripBlock[]): StripBlock[] {
  return [...blocks].sort((a, b) => a.height - b.height);
}

/** Side of a block's square: area ∝ weight, the heaviest of the window at MAX_SIDE. */
export function side(weight: number, heaviest: number): number {
  if (heaviest <= 0) return MIN_SIDE;
  return Math.max(MIN_SIDE, Math.round(MAX_SIDE * Math.sqrt(Math.max(0, weight) / heaviest)));
}

/** A signed span for an axis label: `"−30 s"`, `"−5 min"`, `"−2 h"`. */
function tickLabel(seconds: number, x: Texts): string {
  if (seconds === 0) return x.t("strip.tip");
  const s = Math.abs(seconds);
  const text = s < 120 ? x.unit("s", String(s)) : s < 7200 ? x.unit("min", String(Math.round(s / 60))) : x.unit("h", String(Math.round(s / 3600)));
  return `${MINUS}${text}`;
}

const TICK_STEPS = [5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400];

/**
 * Places the squares in a `width` × `height` box (px). The time axis runs along the bottom at `baseline`,
 * oldest at the left and the tip at the right; columns are one largest square wide, and squares in the same
 * column stack up from the axis (moving to the nearest column with room when one is full).
 */
export function layoutStrip(blocks: StripBlock[], width: number, height: number, x: Texts = EN): StripLayout {
  const list = ordered(blocks);
  const baseline = height;
  if (list.length === 0 || width <= 0) return { marks: [], ticks: [], gap: null, baseline };
  const pad = 2;
  const col = MAX_SIDE + GAP_PX;
  const columns = Math.max(1, Math.floor((width - 2 * pad) / col));
  const first = list[0] as StripBlock;
  const last = list[list.length - 1] as StripBlock;
  const t0 = first.time;
  const span = Math.max(0, last.time - t0);
  // Columns 0 … columns − 1; the tip's column is the last.
  const colOf = (t: number) => (span === 0 ? columns - 1 : Math.round(((t - t0) / span) * (columns - 1)));
  const xOfCol = (c: number) => pad + c * col + col / 2;
  const xOfTime = (t: number) => (span === 0 ? xOfCol(columns - 1) : xOfCol(0) + ((t - t0) / span) * (columns - 1) * col);
  const heaviest = Math.max(...list.map((b) => b.weight));
  const used = new Array<number>(columns).fill(0);
  const room = height - GAP_PX;
  const marks: Mark[] = [];
  list.forEach((b, i) => {
    const size = side(b.weight, heaviest);
    const want = Math.min(columns - 1, Math.max(0, colOf(b.time)));
    let c = want;
    // The nearest column with room, looking back in time first (the later blocks keep their place).
    for (let d = 0; d < columns; d++) {
      const left = want - d;
      const right = want + d;
      if (left >= 0 && (used[left] ?? 0) + size <= room) {
        c = left;
        break;
      }
      if (d > 0 && right < columns && (used[right] ?? 0) + size <= room) {
        c = right;
        break;
      }
    }
    const below = used[c] ?? 0;
    used[c] = below + size + GAP_PX;
    const prev = i > 0 ? list[i - 1] : undefined;
    marks.push({
      block: b,
      interval: prev ? b.time - prev.time : null,
      x: xOfCol(c),
      y: baseline - GAP_PX - below - size / 2,
      size,
      empty: b.tx_count <= 1,
    });
  });

  const ticks: Tick[] = [];
  if (span > 0) {
    const step = TICK_STEPS.find((s) => span / s <= 5) ?? 86400 * Math.ceil(span / (86400 * 5));
    for (let k = 0; k * step <= span; k++) ticks.push({ x: xOfTime(last.time - k * step), label: tickLabel(-k * step, x) });
  } else {
    ticks.push({ x: xOfCol(columns - 1), label: x.t("strip.tip") });
  }

  // The longest wait, marked on the axis when it stands out (over three times the median) and has room.
  let gap: Gap | null = null;
  const withInterval = marks.filter((m) => m.interval !== null);
  if (withInterval.length >= 3) {
    const longest = withInterval.reduce((a, m) => ((m.interval ?? 0) > (a.interval ?? 0) ? m : a));
    const med = median(withInterval.map((m) => m.interval ?? 0));
    const seconds = longest.interval ?? 0;
    const x2 = xOfTime(longest.block.time);
    const x1 = xOfTime(longest.block.time - seconds);
    if (seconds > 3 * Math.max(med, 1) && x2 - x1 >= 96) gap = { x1, x2, seconds, height: longest.block.height };
  }
  return { marks, ticks, gap, baseline };
}

export function median(values: number[]): number {
  if (values.length === 0) return 0;
  const s = [...values].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return s.length % 2 ? (s[mid] as number) : ((s[mid - 1] as number) + (s[mid] as number)) / 2;
}

/** A span of time in words: `"45 s"`, `"3 min 50 s"`, `"2 h 5 min"`. */
export function formatSpan(seconds: number, x: Texts = EN): string {
  const s = Math.max(0, Math.round(seconds));
  const join = (a: string, b: string) => x.t("span.join", { a, b });
  if (s < 90) return x.unit("s", String(s));
  if (s < 3600) {
    const m = Math.floor(s / 60);
    const r = s % 60;
    return r ? join(x.unit("min", String(m)), x.unit("s", String(r))) : x.unit("min", String(m));
  }
  const h = Math.floor(s / 3600);
  const m = Math.round((s % 3600) / 60);
  return m ? join(x.unit("h", x.count(h)), x.unit("min", String(m))) : x.unit("h", x.count(h));
}

/** Seconds with one decimal: `"21.4 s"`. */
function oneDecimal(seconds: number, x: Texts): string {
  return x.unit("s", x.dec(seconds.toFixed(1)));
}

/** What the strip shows, in sentences: for everyone under the drawing, and for screen readers instead. */
export function summarise(blocks: StripBlock[], targetSpacing?: number | null, x: Texts = EN): string {
  const { t } = x;
  const list = ordered(blocks);
  if (list.length === 0) return t("strip.none");
  const first = list[0] as StripBlock;
  const last = list[list.length - 1] as StripBlock;
  if (list.length === 1) return t("strip.single", { height: x.count(last.height) });
  const intervals = list.slice(1).map((b, i) => b.time - (list[i] as StripBlock).time);
  const span = last.time - first.time;
  const mean = span / intervals.length;
  const out: string[] = [];
  const base = {
    count: list.length,
    n: x.count(list.length),
    first: x.count(first.height),
    last: x.count(last.height),
    span: formatSpan(span, x),
    mean: oneDecimal(mean, x),
    median: oneDecimal(median(intervals), x),
  };
  out.push(targetSpacing ? t("strip.summary_target", { ...base, target: formatSpan(targetSpacing, x) }) : t("strip.summary", base));
  const longestAt = intervals.reduce((best, v, i) => (v > (intervals[best] ?? 0) ? i : best), 0);
  const longest = intervals[longestAt] ?? 0;
  const after = list[longestAt + 1] as StripBlock;
  if (longest > 0) out.push(t("strip.longest", { wait: formatSpan(longest, x), height: x.count(after.height) }));
  const fast = intervals.filter((v) => v <= 1).length;
  if (fast > 0) out.push(x.n("strip.fast", fast));
  const heaviest = list.reduce((a, b) => (b.weight > a.weight ? b : a));
  out.push(t("strip.heaviest", { height: x.count(heaviest.height), weight: x.count(heaviest.weight) }));
  return out.join(x.locale === "zh-CN" || x.locale === "ja" ? "" : " ");
}
