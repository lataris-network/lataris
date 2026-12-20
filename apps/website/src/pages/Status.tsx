import {
  type Column,
  formatTime,
  Loading,
  NodeGlyph,
  Status as KitStatus,
  type StatusKind as LampKind,
  Table,
  type Tone,
  VisuallyHidden,
} from "@ltr/ui-kit";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { Page, Section } from "../components";
import { type I18n, useI18n } from "../i18n/use";
import {
  fetchIncidents,
  type IncidentsFile,
  INCIDENTS_URL,
  nextNotes,
  type Note,
  noteStateWord,
  visibleNotes,
} from "../incidents";
import {
  announceKey,
  detailFacts,
  EXPECTED_SERVICES,
  fetchStatus,
  formatAgo,
  latencyText,
  messageText,
  nextResult,
  overallText,
  REFRESH_MS,
  type Service,
  type ServiceState,
  stateWord,
  STATUS_URL,
  type StatusResult,
  type StatusShown,
  shown,
  summary,
} from "../status";

/** Each state's lamp and hue: filled for working, a ring for degraded, crossed for down. */
const LOOK: Record<ServiceState, { kind: LampKind; tone: Tone }> = {
  up: { kind: "done", tone: "ok" },
  degraded: { kind: "pending", tone: "warn" },
  down: { kind: "failed", tone: "danger" },
};

/** A lamp in a state's hue, before words that say the state. Decorative. */
function Lamp({ kind, tone }: { kind: LampKind; tone: Tone }) {
  return (
    <span className={`status status-${tone}`}>
      <NodeGlyph kind={kind} />
    </span>
  );
}

/** A time as the page prints it: the date and minute in UTC, exact to the second for assistive technology
 * and on hover. */
function When({ unix }: { unix: number }) {
  const x = useI18n();
  return (
    <time dateTime={new Date(unix * 1000).toISOString()} title={formatTime(unix)}>
      {x.date(unix)}
    </time>
  );
}

/** A catalogue text with a time in it: `{date}` becomes the <When> of `unix`, the other placeholders come
 * from `vars`. */
function withWhen(x: I18n, key: Parameters<I18n["t"]>[0], unix: number, vars: Record<string, string> = {}): ReactNode {
  const [before = "", ...after] = x.t(key, vars).split("{date}");
  return (
    <>
      {before}
      <When unix={unix} />
      {after.join("{date}")}
    </>
  );
}

/** One of the operator's notes: its title, where it stands, when it began and last changed, the services it
 * touches, and what the operator wrote, as plain text. */
function NoteCard({ note }: { note: Note }) {
  const x = useI18n();
  const done = note.state === "resolved";
  const id = `note-${note.id}`;
  return (
    <article className="notice incident" aria-labelledby={id}>
      <h3 id={id}>{note.title}</h3>
      <p className="incident-meta">
        <KitStatus kind={done ? "done" : "pending"} tone={done ? "ok" : "warn"}>
          {noteStateWord(note.state, x)}
        </KitStatus>
        <span>{withWhen(x, "status.note.started", note.started)}</span>
        {done && note.resolved !== null ? (
          <span>{withWhen(x, "status.note.resolved", note.resolved)}</span>
        ) : (
          <span>{withWhen(x, "status.note.updated", note.updated)}</span>
        )}
        {note.affects.length > 0 && <span>{x.t("status.note.affects", { services: note.affects.join(", ") })}</span>}
      </p>
      {note.body !== "" && <p className="incident-body">{note.body}</p>}
    </article>
  );
}

/** An empty cell: a dash on screen, a word for screen readers. */
function Nothing({ said }: { said: string }) {
  return (
    <>
      <span aria-hidden="true">—</span>
      <VisuallyHidden>{said}</VisuallyHidden>
    </>
  );
}

/** The overall state, on the masthead's plate: what the latest file says, or why there is nothing to say. */
function Overall({ view }: { view: StatusShown }) {
  const x = useI18n();
  switch (view.kind) {
    case "loading":
      return <Loading what="" text={x.t("status.loading")} />;
    case "nodata":
      return (
        <>
          <p className="side-label">
            <Lamp kind="pending" tone="muted" /> {x.t("status.nodata")}
          </p>
          <p>{x.t("status.nodata.text")}</p>
        </>
      );
    case "stale":
      return (
        <>
          <p className="side-label">
            <Lamp kind="pending" tone="muted" /> {x.t("status.stale")}
          </p>
          <p>{withWhen(x, "status.stale.text", view.file.generatedAt, { ago: formatAgo(view.age, x) })}</p>
        </>
      );
    case "current": {
      const look = LOOK[view.file.overall];
      return (
        <>
          <p className="side-label">
            <Lamp kind={look.kind} tone={look.tone} /> {overallText(view.file, x)}
          </p>
          <p>{withWhen(x, "status.current.text", view.file.generatedAt, { ago: formatAgo(view.age, x) })}</p>
        </>
      );
    }
  }
}

/** The message (when it is not "ok") over the facts from the details. */
function Details({ s }: { s: Service }) {
  const x = useI18n();
  const message = messageText(s);
  const facts = detailFacts(s, x).join(", ");
  if (!message && !facts) return <Nothing said={x.t("status.none")} />;
  return (
    <>
      {message}
      {message && facts ? <br /> : null}
      {facts}
    </>
  );
}

function columns(stale: boolean, x: I18n): Column<Service>[] {
  return [
    { header: x.t("status.col.service"), cell: (s) => s.name, rowHeader: true },
    {
      header: stale ? x.t("status.col.state.stale") : x.t("status.col.state"),
      // A last known state keeps its lamp and its word but not its hue: it is not live.
      cell: (s) => (
        <KitStatus kind={LOOK[s.status].kind} tone={stale ? "muted" : LOOK[s.status].tone}>
          {stateWord(s.status, x)}
        </KitStatus>
      ),
    },
    { header: x.t("status.col.details"), cell: (s) => <Details s={s} /> },
    {
      header: x.t("status.col.latency"),
      cell: (s) => (s.latencyMs === null ? <Nothing said={x.t("status.not_measured")} /> : latencyText(s.latencyMs, x)),
      align: "end",
    },
  ];
}

/** A bar where a value will stand while the first check is on its way: one line tall, so a row that waits is
 * as high as a row with its words. Decorative. */
function Pending({ size }: { size: "short" | "long" }) {
  return <span className={`pending-bar pending-${size}`} aria-hidden="true" />;
}

/** The table's rows before the first check has answered: the columns and rows of the loaded table, with a
 * bar in each cell, so the page holds the room the services take and what arrives pushes nothing down. */
const WAITING_ROWS: { key: string }[] = Array.from({ length: EXPECTED_SERVICES }, (_, i) => ({ key: `waiting-${i}` }));

function waitingColumns(x: I18n): Column<{ key: string }>[] {
  return [
    { header: x.t("status.col.service"), cell: () => <Pending size="long" />, rowHeader: true },
    { header: x.t("status.col.state"), cell: () => <Pending size="short" /> },
    { header: x.t("status.col.details"), cell: () => <Pending size="long" /> },
    { header: x.t("status.col.latency"), cell: () => <Pending size="short" />, align: "end" },
  ];
}

/** What stands for the date in the waiting table's caption: an ellipsis, then blanks that do not break and are
 * as wide as a date ("Dec 20, 2026, 16:20 UTC"), so the caption wraps as the loaded one does. */
const WAITING_DATE = `…${"\u2007".repeat(20)}`;

/**
 * The status page as it is drawn from a result at `now` (Unix seconds): the overall state beside the title,
 * the services in the file's order, and what is checked. `announcement` fills the polite live region.
 * Presentational: StatusPage fetches, and tests render this directly.
 */
export function StatusView({
  result,
  now,
  announcement = "",
  notes = null,
}: {
  result: StatusResult;
  now: number;
  announcement?: string;
  /** The operator's incident notes, when the status host serves any. */
  notes?: IncidentsFile | null;
}) {
  const x = useI18n();
  const view = shown(result, now);
  const { open, resolved } = visibleNotes(notes, now);
  const written = notes ? <p>{withWhen(x, "status.incidents.written", notes.updatedAt)}</p> : null;
  return (
    <Page
      path="/status"
      lede={x.t("status.lede")}
      aside={<Overall view={view} />}
      contents={false}
      className="status-page"
    >
      <div className="visually-hidden" role="status" aria-live="polite" aria-atomic="true">
        {announcement}
      </div>

      {open.length > 0 && (
        <Section id="incidents" title={x.t("status.incidents.title")}>
          {written}
          <div className="stacked incident-list">
            {open.map((n) => (
              <NoteCard key={n.id} note={n} />
            ))}
          </div>
        </Section>
      )}

      {view.kind !== "nodata" && (
        <Section id="services" title={x.t("status.services.title")} pending={view.kind === "loading"}>
          <div className="stacked">
            {/* Each table has its own key, so the one that arrives is a new table and not the bars with words
                written over them. A line of text that grows in place moves its left edge in a right-to-left
                language, and layout-shift scoring counts that as a move of that many pixels. */}
            {view.kind === "loading" ? (
              <Table
                key="waiting"
                caption={x.t("status.services.caption", { date: WAITING_DATE })}
                columns={waitingColumns(x)}
                rows={WAITING_ROWS}
                rowKey={(r) => r.key}
              />
            ) : (
              <Table
                key="checked"
                caption={
                  view.kind === "stale"
                    ? x.t("status.services.caption.stale", { date: x.date(view.file.generatedAt) })
                    : x.t("status.services.caption", { date: x.date(view.file.generatedAt) })
                }
                columns={columns(view.kind === "stale", x)}
                rows={view.file.services}
                rowKey={(s) => s.key}
              />
            )}
          </div>
        </Section>
      )}

      {resolved.length > 0 && (
        <Section id="resolved" title={x.t("status.resolved.title")}>
          {open.length === 0 && written}
          <div className="stacked incident-list">
            {resolved.map((n) => (
              <NoteCard key={n.id} note={n} />
            ))}
          </div>
        </Section>
      )}

      <Section id="checks" title={x.t("status.checks.title")}>
        <p>{x.t("status.checks.p1")}</p>
        <p>{x.t("status.checks.p2")}</p>
      </Section>
    </Page>
  );
}

/** The status page: fetches status.json at once and every minute while the page is visible (and again on
 * coming back to it), and announces a change of the overall state, not every refresh. */
export function StatusPage() {
  const x = useI18n();
  const [result, setResult] = useState<StatusResult>({ kind: "loading" });
  const [now, setNow] = useState(() => Date.now() / 1000);
  const [notes, setNotes] = useState<IncidentsFile | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const said = useRef<string | null>(null);

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    let inflight: AbortController | null = null;
    const load = async () => {
      inflight?.abort();
      const ctrl = new AbortController();
      inflight = ctrl;
      const [file, outcome] = await Promise.all([
        fetchStatus(STATUS_URL, { signal: ctrl.signal }),
        fetchIncidents(INCIDENTS_URL, { signal: ctrl.signal }),
      ]);
      if (!alive || ctrl.signal.aborted) return;
      setResult((old) => nextResult(old, file));
      setNotes((old) => nextNotes(old, outcome));
      setNow(Date.now() / 1000);
    };
    const start = () => {
      if (timer !== undefined) return;
      void load();
      timer = window.setInterval(() => void load(), REFRESH_MS);
    };
    const stop = () => {
      window.clearInterval(timer);
      timer = undefined;
    };
    const onVisibility = () => (document.visibilityState === "hidden" ? stop() : start());
    onVisibility();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      alive = false;
      stop();
      inflight?.abort();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, []);

  // The clock moves on between fetches, so "minutes ago" and staleness stay true.
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now() / 1000), 15_000);
    return () => window.clearInterval(t);
  }, []);

  const view = shown(result, now);
  const key = announceKey(view);
  const line = summary(view, x);
  useEffect(() => {
    if (key === null || key === said.current) return;
    said.current = key;
    setAnnouncement(line);
  }, [key, line]);

  return <StatusView result={result} now={now} announcement={announcement} notes={notes} />;
}
