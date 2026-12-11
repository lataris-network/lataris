// The operator's incident notes on the status page: incidents.json, served beside status.json on the status
// host (docs/STATUS.md, "Incident notes", schema 1). A person writes them; the probe never does. A missing
// file, a file of another schema and a file a day old with no open note all mean "no notes", never an error.
// The text is data: it is drawn as text, never as markup.

import { DEFAULT_STATUS_URL, FETCH_TIMEOUT_MS, STATUS_URL, type StatusWords } from "./status";
import { textsFor } from "./i18n/texts";

/** The only schema read. */
export const INCIDENTS_SCHEMA = 1;

/** Beside the status file, on the same host: its address with the file name replaced. */
export function incidentsUrl(statusUrl: string = STATUS_URL): string {
  return new URL("incidents.json", statusUrl).href;
}

export const INCIDENTS_URL: string = incidentsUrl();
export const DEFAULT_INCIDENTS_URL: string = incidentsUrl(DEFAULT_STATUS_URL);

const DAY = 24 * 60 * 60;
/** How long a resolved note stays on the page. */
export const RESOLVED_SHOWN_SECS = 7 * DAY;
/** A file older than this with no open note is no notes. */
export const FILE_STALE_SECS = DAY;
/** The file holds at most 50 notes of at most 2,000 characters: anything this large is not one. */
export const MAX_INCIDENTS_BYTES = 256 * 1024;
const MAX_NOTES = 50;
const MAX_TITLE = 120;
const MAX_BODY = 2000;
const MAX_UNIX = 8_640_000_000_000;

export type NoteState = "investigating" | "identified" | "monitoring" | "resolved";
const NOTE_STATES: readonly NoteState[] = ["investigating", "identified", "monitoring", "resolved"];

export interface Note {
  id: string;
  title: string;
  body: string;
  state: NoteState;
  started: number;
  updated: number;
  /** When it was resolved; null while it is open. */
  resolved: number | null;
  /** Service names as the status file spells them; may be empty. */
  affects: string[];
}

export interface IncidentsFile {
  updatedAt: number;
  notes: Note[];
}

/** What the fetch found: a file, no notes (404, another schema, a bad file), or a failure to ask at all (the
 * network, a server error), after which the page keeps what it had. */
export type IncidentsOutcome = { kind: "file"; file: IncidentsFile } | { kind: "none" } | { kind: "failed" };

/** The word for a note's state; never colour alone. `w` is the page's language (English without it). The
 * operator's own title and text are data and stay as written. */
export function noteStateWord(state: NoteState, w: Pick<StatusWords, "t"> = textsFor("en")): string {
  return w.t(`status.note.state.${state}`);
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function unix(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) && v > 0 && v <= MAX_UNIX ? v : null;
}

function parseNote(raw: unknown): Note | null {
  if (!isRecord(raw)) return null;
  const { id, title, body, state } = raw;
  if (typeof id !== "string" || !/^[a-z0-9-]+$/.test(id)) return null;
  if (typeof title !== "string" || title.trim() === "" || title.length > MAX_TITLE) return null;
  if (typeof body !== "string" || body.length > MAX_BODY) return null;
  if (typeof state !== "string" || !(NOTE_STATES as readonly string[]).includes(state)) return null;
  const started = unix(raw.started);
  const updated = unix(raw.updated);
  if (started === null || updated === null) return null;
  const resolvedAt = unix(raw.resolved);
  // A resolved note without its time is read as resolved when it was last updated.
  const resolved = state === "resolved" ? (resolvedAt ?? updated) : null;
  const affects = Array.isArray(raw.affects)
    ? raw.affects.filter((a): a is string => typeof a === "string" && a.trim() !== "").map((a) => a.trim())
    : [];
  return { id, title: title.trim(), body: body.trim(), state: state as NoteState, started, updated, resolved, affects };
}

/** A parsed incidents.json; null for anything that is not a schema 1 file. A note that is not valid is left
 * out; the rest are kept, newest started first. */
export function parseIncidents(raw: unknown): IncidentsFile | null {
  if (!isRecord(raw) || raw.schema !== INCIDENTS_SCHEMA) return null;
  const updatedAt = unix(raw.updated_at);
  if (updatedAt === null || !Array.isArray(raw.notes)) return null;
  const seen = new Set<string>();
  const notes: Note[] = [];
  for (const n of raw.notes.slice(0, MAX_NOTES)) {
    const note = parseNote(n);
    if (!note || seen.has(note.id)) continue;
    seen.add(note.id);
    notes.push(note);
  }
  notes.sort((a, b) => b.started - a.started);
  return { updatedAt, notes };
}

export interface ShownNotes {
  /** Not resolved, newest first. */
  open: Note[];
  /** Resolved in the last seven days, newest first. */
  resolved: Note[];
}

export const NO_NOTES: ShownNotes = { open: [], resolved: [] };

/** The notes to draw at `now` (Unix seconds): the open ones, and those resolved in the last seven days. A
 * file more than a day old with no open note is no notes. */
export function visibleNotes(file: IncidentsFile | null, now: number): ShownNotes {
  if (!file) return NO_NOTES;
  const open = file.notes.filter((n) => n.state !== "resolved");
  if (open.length === 0 && now - file.updatedAt > FILE_STALE_SECS) return NO_NOTES;
  const resolved = file.notes.filter((n) => n.state === "resolved" && n.resolved !== null && now - n.resolved <= RESOLVED_SHOWN_SECS);
  resolved.sort((a, b) => (b.resolved ?? 0) - (a.resolved ?? 0));
  return { open, resolved };
}

/** The page's next notes after a fetch: a file replaces them, no notes clears them, a failure keeps them. */
export function nextNotes(old: IncidentsFile | null, outcome: IncidentsOutcome): IncidentsFile | null {
  switch (outcome.kind) {
    case "file":
      return outcome.file;
    case "none":
      return null;
    case "failed":
      return old;
  }
}

/** Fetches and checks incidents.json, as status.json is fetched: a plain cross-origin GET, never from the
 * cache, without credentials, given up after the timeout. */
export async function fetchIncidents(
  url: string,
  opts: { fetch?: typeof fetch; timeoutMs?: number; signal?: AbortSignal } = {},
): Promise<IncidentsOutcome> {
  if (opts.signal?.aborted) return { kind: "failed" };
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
    if (res.status === 404) return { kind: "none" };
    if (res.status !== 200) return { kind: "failed" };
    const body = await res.text();
    if (body.length > MAX_INCIDENTS_BYTES) return { kind: "none" };
    let json: unknown;
    try {
      json = JSON.parse(body);
    } catch {
      return { kind: "none" };
    }
    const file = parseIncidents(json);
    return file ? { kind: "file", file } : { kind: "none" };
  } catch {
    return { kind: "failed" };
  } finally {
    clearTimeout(timer);
    opts.signal?.removeEventListener("abort", abort);
  }
}
