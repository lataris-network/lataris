// The service status page's logic, apart from React: fetch the status probe's status.json (schema 1, as
// docs/STATUS.md describes it), refuse anything it cannot vouch for, and put what is left into words.
// Nothing here ever turns missing or doubtful data into "working": no file, a bad file or an old file each
// have their own state.

import { textsFor, type Texts } from "./i18n/texts";

/** The words the status logic puts its states in: a language's translator, number and date formats
 * (`useI18n()` gives them). Each function takes them last and is English without them. */
export type StatusWords = Pick<Texts, "t" | "n" | "date">;

const english = (): StatusWords => textsFor("en");

/** The only schema read. A file of another schema is no data, never a guess. */
export const STATUS_SCHEMA = 1;

/** Where status.json lives unless the build says otherwise. */
export const DEFAULT_STATUS_URL = "https://status.lataris.com/status.json";

const env = import.meta.env as Record<string, unknown> | undefined;
const configured = env?.VITE_LTR_STATUS_URL;

/** Where status.json is fetched from: VITE_LTR_STATUS_URL at build time, or the public status host. */
export const STATUS_URL: string =
  typeof configured === "string" && configured.trim() !== "" ? configured.trim() : DEFAULT_STATUS_URL;

const MINUTE = 60;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** A file older than this (by the browser's clock) is not shown as the current state. */
export const STALE_AFTER_SECS = 5 * MINUTE;
/** How often the page asks again while it is visible. */
export const REFRESH_MS = 60_000;
/** How many services the public status file lists (the website, the explorer, the web wallet, a seed node). Until
 * the first file arrives the page holds the room of this many rows, so the table that replaces them moves
 * nothing below it; a file with more or fewer rows moves what follows by the difference. */
export const EXPECTED_SERVICES = 4;
/** How long one fetch may take, answer included. */
export const FETCH_TIMEOUT_MS = 10_000;
/** A status file is a few hundred bytes; anything this large is not one. */
export const MAX_FILE_BYTES = 256 * 1024;

const MAX_TEXT = 200;
const MAX_SERVICES = 200;
/** The last second a Date can hold (8.64e15 ms); a time past it cannot be shown. */
const MAX_UNIX = 8_640_000_000_000;

export type ServiceState = "up" | "degraded" | "down";
const STATES: readonly ServiceState[] = ["up", "degraded", "down"];

/** One service of the file, as the page uses it. */
export interface Service {
  /** Its place in the file, for React; names are meant to be unique but are not trusted to be. */
  key: string;
  name: string;
  /** `latarisd`, `explorer`, `faucet`, `pool`, `http`, `tcp`, or a kind added later (shown without details). */
  kind: string;
  status: ServiceState;
  checkedAt: number | null;
  latencyMs: number | null;
  /** The probe's own short sentence; `ok` when there is nothing to say. */
  message: string;
  details: Readonly<Record<string, unknown>> | null;
}

export interface StatusFile {
  generatedAt: number;
  overall: ServiceState;
  services: Service[];
}

/** What the page holds: nothing yet, nothing usable, or the last good file. */
export type StatusResult = { kind: "loading" } | { kind: "nodata" } | { kind: "file"; file: StatusFile };

/** What the page shows at a moment: a file is current or stale by its age at `now`. */
export type StatusShown =
  | { kind: "loading" }
  | { kind: "nodata" }
  | { kind: "current" | "stale"; file: StatusFile; age: number };

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function isState(v: unknown): v is ServiceState {
  return typeof v === "string" && (STATES as readonly string[]).includes(v);
}

function unixTime(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) && v > 0 && v <= MAX_UNIX ? v : null;
}

function count(v: unknown): number | null {
  return typeof v === "number" && Number.isSafeInteger(v) && v >= 0 ? v : null;
}

function clip(s: string): string {
  const t = s.trim();
  return t.length > MAX_TEXT ? `${t.slice(0, MAX_TEXT - 1)}…` : t;
}

/** The worst of some states: down over degraded over up. */
export function worst(states: readonly ServiceState[]): ServiceState {
  return states.reduce<ServiceState>((w, s) => (STATES.indexOf(s) > STATES.indexOf(w) ? s : w), "up");
}

/**
 * A parsed status.json, checked; null for anything that is not a schema 1 file the page can vouch for: another
 * schema, a missing or mistyped required field (`generated_at`, `overall`, `services`, and each service's
 * `name`, `kind`, `status`), no services at all, or an `overall` that is not the worst service state. Fields
 * the page does not know are ignored; an optional field of the wrong type is read as absent.
 */
export function parseStatus(raw: unknown): StatusFile | null {
  if (!isRecord(raw) || raw.schema !== STATUS_SCHEMA) return null;
  const generatedAt = unixTime(raw.generated_at);
  const overall = raw.overall;
  const list = raw.services;
  if (generatedAt === null || !isState(overall) || !Array.isArray(list)) return null;
  if (list.length === 0 || list.length > MAX_SERVICES) return null;
  const services: Service[] = [];
  for (let i = 0; i < list.length; i++) {
    const s: unknown = list[i];
    if (!isRecord(s) || typeof s.name !== "string" || s.name.trim() === "" || typeof s.kind !== "string" || !isState(s.status)) {
      return null;
    }
    const latency = s.latency_ms;
    services.push({
      key: String(i),
      name: clip(s.name),
      kind: s.kind,
      status: s.status,
      checkedAt: unixTime(s.checked_at),
      latencyMs: typeof latency === "number" && Number.isFinite(latency) && latency >= 0 ? Math.round(latency) : null,
      message: typeof s.message === "string" ? clip(s.message) : "",
      details: isRecord(s.details) ? s.details : null,
    });
  }
  if (worst(services.map((s) => s.status)) !== overall) return null;
  return { generatedAt, overall, services };
}

/** True when a file generated at `generatedAt` is not to be shown as current at `now` (both Unix seconds):
 * older than five minutes, or more than five minutes ahead of the browser's clock. Exactly five minutes is
 * still current. */
export function isStale(generatedAt: number, now: number): boolean {
  const age = now - generatedAt;
  return age > STALE_AFTER_SECS || age < -STALE_AFTER_SECS;
}

/** What to show at `now`. */
export function shown(result: StatusResult, now: number): StatusShown {
  if (result.kind !== "file") return result;
  const { file } = result;
  return { kind: isStale(file.generatedAt, now) ? "stale" : "current", file, age: now - file.generatedAt };
}

/**
 * The page's next result after a fetch: a good file replaces whatever was there. A failed fetch leaves an
 * earlier good file in place (its age decides whether it is still current; after five minutes it is shown as
 * the last known state), and is no data when there was none.
 */
export function nextResult(old: StatusResult, file: StatusFile | null): StatusResult {
  if (file) return { kind: "file", file };
  return old.kind === "file" ? old : { kind: "nodata" };
}

/** A service's state in words; never colour alone. */
export function stateWord(state: ServiceState, w: StatusWords = english()): string {
  return w.t(`status.state.${state}`);
}

/** The overall state of a file in words. */
export function overallText(file: StatusFile, w: StatusWords = english()): string {
  const count = file.services.filter((s) => s.status === file.overall).length;
  switch (file.overall) {
    case "up":
      return w.t("status.overall.up");
    case "degraded":
      return w.t("status.overall.degraded", { count });
    case "down":
      return w.t("status.overall.down", { count });
  }
}

/** The one line that sums up what is shown, as the live region says it; empty while loading. */
export function summary(s: StatusShown, w: StatusWords = english()): string {
  switch (s.kind) {
    case "loading":
      return "";
    case "nodata":
      return w.t("status.nodata");
    case "stale":
      return w.t("status.summary.stale", { date: w.date(s.file.generatedAt) });
    case "current":
      return w.t("status.summary.current", { state: overallText(s.file, w) });
  }
}

/** What the live region tracks: it speaks when this changes, not on every refresh. Null while loading. */
export function announceKey(s: StatusShown): string | null {
  switch (s.kind) {
    case "loading":
      return null;
    case "current":
      return `current:${s.file.overall}`;
    default:
      return s.kind;
  }
}

/** How long ago, in words: "less than a minute ago", "1 minute ago", "3 minutes ago", "2 hours ago", "4 days
 * ago"; "ahead of your clock" for a time more than a minute in the future. */
export function formatAgo(ageSecs: number, w: StatusWords = english()): string {
  if (ageSecs < -MINUTE) return w.t("status.ago.future");
  const s = Math.max(0, Math.floor(ageSecs));
  if (s < MINUTE) return w.t("status.ago.now");
  const ago = (count: number, unit: "minutes" | "hours" | "days") => w.t(`status.ago.${unit}`, { count, n: w.n(count) });
  if (s < HOUR) return ago(Math.floor(s / MINUTE), "minutes");
  if (s < DAY) return ago(Math.floor(s / HOUR), "hours");
  return ago(Math.floor(s / DAY), "days");
}

/** The probe's message as the page shows it: nothing for "ok", otherwise its sentence with a capital. The
 * message is the probe's own (data, in English), never translated. */
export function messageText(s: Service): string {
  const m = s.message.trim();
  if (m === "" || m.toLowerCase() === "ok") return "";
  return m.charAt(0).toUpperCase() + m.slice(1);
}

/** A few facts from a service's details, by kind: a node's height and peers, an explorer's height, a pool's
 * height and workers. A value that is absent or not a count is left out; other kinds show none. */
export function detailFacts(s: Service, w: StatusWords = english()): string[] {
  const d = s.details;
  if (!d) return [];
  const out: string[] = [];
  const height = (key: string) => {
    const h = count(d[key]);
    if (h !== null) out.push(w.t("status.detail.height", { n: w.n(h) }));
  };
  const several = (key: string, what: "peers" | "workers") => {
    const n = count(d[key]);
    if (n !== null) out.push(w.t(`status.detail.${what}`, { count: n, n: w.n(n) }));
  };
  switch (s.kind) {
    case "latarisd":
      height("blocks");
      several("peers", "peers");
      break;
    case "explorer":
      height("height");
      break;
    case "pool":
      height("height");
      several("workers", "workers");
      break;
  }
  return out;
}

/** A response time: "42 ms". */
export function latencyText(ms: number, w: StatusWords = english()): string {
  return w.t("status.latency", { n: w.n(ms) });
}

export interface FetchStatusOptions {
  /** The fetch to use (a stub in tests). */
  fetch?: typeof fetch;
  timeoutMs?: number;
  /** Aborts the request (the page going away). */
  signal?: AbortSignal;
}

/**
 * Fetches and checks status.json: a plain cross-origin GET, never from the cache, without credentials, given
 * up after `timeoutMs`. Null for every failure (network, timeout, a status other than 200, a body too large,
 * invalid JSON, or a file parseStatus refuses).
 */
export async function fetchStatus(url: string, opts: FetchStatusOptions = {}): Promise<StatusFile | null> {
  if (opts.signal?.aborted) return null;
  const doFetch = opts.fetch ?? globalThis.fetch.bind(globalThis);
  const ctrl = new AbortController();
  const abort = () => ctrl.abort();
  opts.signal?.addEventListener("abort", abort, { once: true });
  const timer = setTimeout(abort, opts.timeoutMs ?? FETCH_TIMEOUT_MS);
  try {
    const res = await doFetch(url, {
      method: "GET",
      mode: "cors",
      cache: "no-store",
      credentials: "omit",
      referrerPolicy: "no-referrer",
      signal: ctrl.signal,
    });
    if (res.status !== 200) return null;
    const body = await res.text();
    if (body.length > MAX_FILE_BYTES) return null;
    return parseStatus(JSON.parse(body));
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
    opts.signal?.removeEventListener("abort", abort);
  }
}
