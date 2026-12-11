import {
  type Column,
  formatDate,
  formatTime,
  Loading,
  NodeGlyph,
  Status as KitStatus,
  type StatusKind as LampKind,
  Table,
  type Tone,
  VisuallyHidden,
} from "@ltr/ui-kit";
import { useEffect, useRef, useState } from "react";
import { Page, Section } from "../components";
import {
  fetchIncidents,
  type IncidentsFile,
  INCIDENTS_URL,
  nextNotes,
  type Note,
  NOTE_STATE_WORD,
  visibleNotes,
} from "../incidents";
import {
  announceKey,
  detailFacts,
  fetchStatus,
  formatAgo,
  latencyText,
  messageText,
  nextResult,
  overallText,
  REFRESH_MS,
  type Service,
  type ServiceState,
  STATE_WORD,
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
  return (
    <time dateTime={new Date(unix * 1000).toISOString()} title={formatTime(unix)}>
      {formatDate(unix)}
    </time>
  );
}

/** One of the operator's notes: its title, where it stands, when it began and last changed, the services it
 * touches, and what the operator wrote, as plain text. */
function NoteCard({ note }: { note: Note }) {
  const done = note.state === "resolved";
  const id = `note-${note.id}`;
  return (
    <article className="notice incident" aria-labelledby={id}>
      <h3 id={id}>{note.title}</h3>
      <p className="incident-meta">
        <KitStatus kind={done ? "done" : "pending"} tone={done ? "ok" : "warn"}>
          {NOTE_STATE_WORD[note.state]}
        </KitStatus>
        <span>
          Started <When unix={note.started} />
        </span>
        {done && note.resolved !== null ? (
          <span>
            Resolved <When unix={note.resolved} />
          </span>
        ) : (
          <span>
            Updated <When unix={note.updated} />
          </span>
        )}
        {note.affects.length > 0 && <span>Affects {note.affects.join(", ")}</span>}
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
  switch (view.kind) {
    case "loading":
      return <Loading what="the latest check" />;
    case "nodata":
      return (
        <>
          <p className="side-label">
            <Lamp kind="pending" tone="muted" /> No status data is available right now.
          </p>
          <p>
            The status service may be unreachable, or it has not published a check yet. That says nothing about the
            services themselves. Another attempt follows every minute.
          </p>
        </>
      );
    case "stale":
      return (
        <>
          <p className="side-label">
            <Lamp kind="pending" tone="muted" /> Status unknown
          </p>
          <p>
            The last check is from <When unix={view.file.generatedAt} />, {formatAgo(view.age)}. The services below are
            shown as they were then.
          </p>
        </>
      );
    case "current": {
      const look = LOOK[view.file.overall];
      return (
        <>
          <p className="side-label">
            <Lamp kind={look.kind} tone={look.tone} /> {overallText(view.file)}
          </p>
          <p>
            Last checked <When unix={view.file.generatedAt} />, {formatAgo(view.age)}.
          </p>
        </>
      );
    }
  }
}

/** The message (when it is not "ok") over the facts from the details. */
function Details({ s }: { s: Service }) {
  const message = messageText(s);
  const facts = detailFacts(s).join(", ");
  if (!message && !facts) return <Nothing said="None" />;
  return (
    <>
      {message}
      {message && facts ? <br /> : null}
      {facts}
    </>
  );
}

function columns(stale: boolean): Column<Service>[] {
  return [
    { header: "Service", cell: (s) => s.name, rowHeader: true },
    {
      header: stale ? "Last known state" : "State",
      // A last known state keeps its lamp and its word but not its hue: it is not live.
      cell: (s) => (
        <KitStatus kind={LOOK[s.status].kind} tone={stale ? "muted" : LOOK[s.status].tone}>
          {STATE_WORD[s.status]}
        </KitStatus>
      ),
    },
    { header: "Details", cell: (s) => <Details s={s} /> },
    {
      header: "Response time",
      cell: (s) => (s.latencyMs === null ? <Nothing said="Not measured" /> : latencyText(s.latencyMs)),
      align: "end",
    },
  ];
}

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
  const view = shown(result, now);
  const { open, resolved } = visibleNotes(notes, now);
  const written = notes ? (
    <p>
      Written by the people who run the services. Last updated <When unix={notes.updatedAt} />.
    </p>
  ) : null;
  return (
    <Page
      path="/status"
      lede="The state of each public service, from a probe that checks them once a minute."
      aside={<Overall view={view} />}
      contents={false}
    >
      <div className="visually-hidden" role="status" aria-live="polite" aria-atomic="true">
        {announcement}
      </div>

      {open.length > 0 && (
        <Section id="incidents" title="Current incidents">
          {written}
          <div className="stacked incident-list">
            {open.map((n) => (
              <NoteCard key={n.id} note={n} />
            ))}
          </div>
        </Section>
      )}

      {(view.kind === "current" || view.kind === "stale") && (
        <Section id="services" title="Services">
          <div className="stacked">
            <Table
              caption={
                view.kind === "stale"
                  ? `The last known state, from ${formatDate(view.file.generatedAt)}`
                  : `Services at the last check, ${formatDate(view.file.generatedAt)}`
              }
              columns={columns(view.kind === "stale")}
              rows={view.file.services}
              rowKey={(s) => s.key}
            />
          </div>
        </Section>
      )}

      {resolved.length > 0 && (
        <Section id="resolved" title="Recently resolved">
          {open.length === 0 && written}
          <div className="stacked incident-list">
            {resolved.map((n) => (
              <NoteCard key={n.id} note={n} />
            ))}
          </div>
        </Section>
      )}

      <Section id="checks" title="What is checked">
        <p>
          A probe asks each public service once a minute and publishes the answers, with the time each took to respond.
          The seed nodes are checked by opening a connection to their peer-to-peer port.
        </p>
        <p>
          Degraded means a service answers but reports a problem, such as a node without peers or an explorer still
          catching up. A service that does not answer within a few seconds is shown as down. Results older than five
          minutes are never shown as current.
        </p>
      </Section>
    </Page>
  );
}

/** The status page: fetches status.json at once and every minute while the page is visible (and again on
 * coming back to it), and announces a change of the overall state, not every refresh. */
export function StatusPage() {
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
  const line = summary(view);
  useEffect(() => {
    if (key === null || key === said.current) return;
    said.current = key;
    setAnnouncement(line);
  }, [key, line]);

  return <StatusView result={result} now={now} announcement={announcement} notes={notes} />;
}
