// The search of History (docs/WALLET.md, "Searching the history"): a form's text fields, kept in the page
// address so a search can be paged, shared with another tab and used with the back button, and turned
// into the parameters of `listtransactions`.

import { parseCoins } from "./amount";
import type { HistoryFilter } from "./api";
import { t } from "./i18n/t";

/** The fields of the search form, as typed. Empty means "any". */
export interface FilterForm {
  q: string;
  dir: "" | "in" | "out";
  /** A date, `YYYY-MM-DD`, in this browser's time zone. */
  from: string;
  to: string;
  /** Amounts in LTR. */
  min: string;
  max: string;
}

export const EMPTY_FORM: FilterForm = { q: "", dir: "", from: "", to: "", min: "", max: "" };

const FIELDS = ["q", "dir", "from", "to", "min", "max"] as const;

/** The form a page address holds (anything else in it is left alone). */
export function formFromParams(params: URLSearchParams): FilterForm {
  const dir = params.get("dir");
  return {
    q: params.get("q") ?? "",
    dir: dir === "in" || dir === "out" ? dir : "",
    from: params.get("from") ?? "",
    to: params.get("to") ?? "",
    min: params.get("min") ?? "",
    max: params.get("max") ?? "",
  };
}

/** The form as query parameters: only the fields that are filled in. */
export function paramsFromForm(form: FilterForm): URLSearchParams {
  const out = new URLSearchParams();
  for (const k of FIELDS) {
    const v = form[k].trim();
    if (v !== "") out.set(k, v);
  }
  return out;
}

/** True when any field is filled in. */
export function isFiltering(form: FilterForm): boolean {
  return FIELDS.some((k) => form[k].trim() !== "");
}

/** `YYYY-MM-DD` as a local date, or null when it is not a real day. */
function day(text: string): { y: number; m: number; d: number } | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text.trim());
  if (!m) return null;
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
  const date = new Date(y, mo - 1, d);
  return date.getFullYear() === y && date.getMonth() === mo - 1 && date.getDate() === d ? { y, m: mo, d } : null;
}

/** Unix seconds of the first second of `text`'s day in this browser's time zone. */
export function startOfDay(text: string): number | null {
  const x = day(text);
  return x ? Math.floor(new Date(x.y, x.m - 1, x.d, 0, 0, 0).getTime() / 1000) : null;
}

/** Unix seconds of the last second of `text`'s day in this browser's time zone. */
export function endOfDay(text: string): number | null {
  const x = day(text);
  return x ? Math.floor(new Date(x.y, x.m - 1, x.d, 23, 59, 59).getTime() / 1000) : null;
}

export type FilterErrors = Partial<Record<"from" | "to" | "min" | "max", string>>;

/** The parameters of the search, or what is wrong with the form. */
export function toFilter(form: FilterForm): { ok: true; filter: HistoryFilter } | { ok: false; errors: FilterErrors } {
  const errors: FilterErrors = {};
  const filter: HistoryFilter = {};
  const q = form.q.trim();
  if (q !== "") filter.query = q;
  if (form.dir !== "") filter.direction = form.dir;
  if (form.from.trim() !== "") {
    const s = startOfDay(form.from);
    if (s === null) errors.from = t("history.use_a_date_like_2026_12_31");
    else filter.since = s;
  }
  if (form.to.trim() !== "") {
    const e = endOfDay(form.to);
    if (e === null) errors.to = t("history.use_a_date_like_2026_12_31");
    else filter.until = e;
  }
  if (filter.since !== undefined && filter.until !== undefined && filter.since > filter.until) {
    errors.to = t("history.the_end_is_before_the_start");
  }
  for (const k of ["min", "max"] as const) {
    if (form[k].trim() === "") continue;
    const p = parseCoins(form[k]);
    if (!p.ok) errors[k] = p.error;
    else if (k === "min") filter.min_amount = p.text;
    else filter.max_amount = p.text;
  }
  if (errors.min === undefined && errors.max === undefined && filter.min_amount !== undefined && filter.max_amount !== undefined) {
    const lo = parseCoins(filter.min_amount);
    const hi = parseCoins(filter.max_amount);
    if (lo.ok && hi.ok && lo.units > hi.units) errors.max = t("history.the_most_is_below_the_least");
  }
  return Object.keys(errors).length > 0 ? { ok: false, errors } : { ok: true, filter };
}
