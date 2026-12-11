// The operator's incident notes (incidents.ts, docs/STATUS.md "Incident notes") and the status page drawing them.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { describe, expect, it } from "vitest";
import {
  DEFAULT_INCIDENTS_URL,
  fetchIncidents,
  FILE_STALE_SECS,
  type IncidentsFile,
  incidentsUrl,
  INCIDENTS_URL,
  nextNotes,
  parseIncidents,
  RESOLVED_SHOWN_SECS,
  visibleNotes,
} from "./incidents";
import { StatusView } from "./pages/Status";
import { htmlText } from "./render.test-helpers";
import { parseStatus, type StatusFile, type StatusResult } from "./status";

const T = 1_765_100_000;
const DAY = 86_400;

/** A schema 1 file as the contract shows it (docs/STATUS.md). */
function sample(): Record<string, unknown> {
  return {
    schema: 1,
    updated_at: T,
    notes: [
      { id: "2026-12-12-explorer-is-slow", title: "Explorer is slow", body: "Blocks are indexed late. We are looking at it.", state: "identified", started: T - 10_000, updated: T - 1000, resolved: null, affects: ["Explorer"] },
      { id: "2026-12-09-faucet-paused", title: "Faucet paused", body: "Paid out again.", state: "resolved", started: T - 3 * DAY, updated: T - 2 * DAY, resolved: T - 2 * DAY, affects: ["Faucet"] },
      { id: "2026-11-20-old", title: "Seed restarted", body: "", state: "resolved", started: T - 20 * DAY, updated: T - 20 * DAY, resolved: T - 20 * DAY, affects: [] },
    ],
  };
}

function file(raw: Record<string, unknown> = sample()): IncidentsFile {
  const f = parseIncidents(raw);
  if (!f) throw new Error("the sample does not parse");
  return f;
}

describe("the address", () => {
  it("is incidents.json beside status.json, on the same host", () => {
    expect(DEFAULT_INCIDENTS_URL).toBe("https://status.lataris.com/incidents.json");
    expect(incidentsUrl("https://status.example/some/status.json")).toBe("https://status.example/some/incidents.json");
    expect(INCIDENTS_URL).toMatch(/\/incidents\.json$/);
  });
});

describe("parseIncidents", () => {
  it("reads a valid file, newest first", () => {
    const f = file();
    expect(f.updatedAt).toBe(T);
    expect(f.notes.map((n) => n.id)).toEqual(["2026-12-12-explorer-is-slow", "2026-12-09-faucet-paused", "2026-11-20-old"]);
    expect(f.notes[0]).toMatchObject({ title: "Explorer is slow", state: "identified", resolved: null, affects: ["Explorer"] });
    const reversed = { ...sample(), notes: [...(sample().notes as unknown[])].reverse() };
    expect(file(reversed).notes[0]?.id).toBe("2026-12-12-explorer-is-slow");
  });

  it("is no notes for another schema or anything that is not a notes file", () => {
    for (const bad of [null, [], "x", {}, { ...sample(), schema: 2 }, { ...sample(), updated_at: "now" }, { ...sample(), notes: "none" }]) {
      expect(parseIncidents(bad)).toBeNull();
    }
  });

  it("leaves out a note that is not valid and keeps the rest", () => {
    const raw = sample();
    const notes = raw.notes as Record<string, unknown>[];
    raw.notes = [
      { ...notes[0], id: "Has Capitals" },
      { ...notes[0], id: "no-title", title: "" },
      { ...notes[0], id: "bad-state", state: "fixed-ish" },
      { ...notes[0], id: "long-title", title: "x".repeat(121) },
      { ...notes[0], id: "no-time", started: "yesterday" },
      notes[0],
      notes[0],
      42,
    ];
    expect(file(raw).notes.map((n) => n.id)).toEqual(["2026-12-12-explorer-is-slow"]);
  });

  it("reads a resolved note without its time as resolved when last updated, and takes names as text", () => {
    const raw = sample();
    const n = (raw.notes as Record<string, unknown>[])[1] as Record<string, unknown>;
    n.resolved = null;
    n.affects = ["Faucet", 7, " Pool ", ""];
    const f = file(raw);
    expect(f.notes.find((x) => x.id === "2026-12-09-faucet-paused")).toMatchObject({ resolved: T - 2 * DAY, affects: ["Faucet", "Pool"] });
  });
});

describe("visibleNotes", () => {
  it("shows the open notes, and those resolved in the last seven days", () => {
    const v = visibleNotes(file(), T);
    expect(v.open.map((n) => n.title)).toEqual(["Explorer is slow"]);
    expect(v.resolved.map((n) => n.title)).toEqual(["Faucet paused"]);
  });

  it("drops a note resolved more than seven days ago: exactly seven days is still shown", () => {
    // The faucet note was resolved two days before T.
    expect(visibleNotes(file(), T - 2 * DAY + RESOLVED_SHOWN_SECS).resolved).toHaveLength(1);
    expect(visibleNotes(file(), T - 2 * DAY + RESOLVED_SHOWN_SECS + 1).resolved).toEqual([]);
  });

  it("is no notes for a file a day old with no open note, and keeps open notes whatever its age", () => {
    const raw = sample();
    (raw.notes as Record<string, unknown>[]).shift();
    expect(visibleNotes(file(raw), T + FILE_STALE_SECS).resolved).toHaveLength(1);
    expect(visibleNotes(file(raw), T + FILE_STALE_SECS + 1)).toEqual({ open: [], resolved: [] });
    expect(visibleNotes(file(), T + 30 * DAY).open).toHaveLength(1);
  });

  it("is no notes without a file", () => {
    expect(visibleNotes(null, T)).toEqual({ open: [], resolved: [] });
  });
});

describe("nextNotes", () => {
  it("a file replaces them, no notes clears them, a failure keeps them", () => {
    const f = file();
    expect(nextNotes(null, { kind: "file", file: f })).toBe(f);
    expect(nextNotes(f, { kind: "none" })).toBeNull();
    expect(nextNotes(f, { kind: "failed" })).toBe(f);
    expect(nextNotes(null, { kind: "failed" })).toBeNull();
  });
});

describe("fetchIncidents", () => {
  const answer = (status: number, body: string): typeof fetch => (async () => new Response(body, { status })) as typeof fetch;
  const u = "https://status.example/incidents.json";

  it("asks once, without the cache and without credentials, and reads the file", async () => {
    let seen: RequestInit | undefined;
    const f = (async (_u: string, init?: RequestInit) => {
      seen = init;
      return new Response(JSON.stringify(sample()), { status: 200 });
    }) as typeof fetch;
    const out = await fetchIncidents(u, { fetch: f });
    expect(out.kind).toBe("file");
    expect(seen).toMatchObject({ method: "GET", mode: "cors", cache: "no-store", credentials: "omit" });
  });

  it("a 404 is no notes, not an error", async () => {
    expect(await fetchIncidents(u, { fetch: answer(404, "Not found") })).toEqual({ kind: "none" });
  });

  it("another schema, invalid JSON or a body too large is no notes", async () => {
    expect(await fetchIncidents(u, { fetch: answer(200, JSON.stringify({ ...sample(), schema: 2 })) })).toEqual({ kind: "none" });
    expect(await fetchIncidents(u, { fetch: answer(200, "{not json") })).toEqual({ kind: "none" });
    expect(await fetchIncidents(u, { fetch: answer(200, " ".repeat(300 * 1024)) })).toEqual({ kind: "none" });
  });

  it("a server error or a failed network is a failure, so the page keeps what it had", async () => {
    expect(await fetchIncidents(u, { fetch: answer(503, "") })).toEqual({ kind: "failed" });
    const down = (async () => {
      throw new TypeError("Failed to fetch");
    }) as typeof fetch;
    expect(await fetchIncidents(u, { fetch: down })).toEqual({ kind: "failed" });
  });

  it("asks nothing once the page has gone", async () => {
    const ctrl = new AbortController();
    ctrl.abort();
    let called = false;
    const f = (async () => {
      called = true;
      return new Response("{}");
    }) as typeof fetch;
    expect(await fetchIncidents(u, { fetch: f, signal: ctrl.signal })).toEqual({ kind: "failed" });
    expect(called).toBe(false);
  });
});

describe("the status page with notes", () => {
  const status: StatusFile = (() => {
    const f = parseStatus({
      schema: 1,
      generated_at: T,
      overall: "up",
      services: [{ name: "Explorer", kind: "explorer", status: "up", checked_at: T, latency_ms: 12, message: "ok", details: { height: 5 } }],
    });
    if (!f) throw new Error("status sample");
    return f;
  })();
  const result: StatusResult = { kind: "file", file: status };
  const draw = (notes: IncidentsFile | null, now = T) =>
    renderToStaticMarkup(createElement(MemoryRouter, { initialEntries: ["/status"] }, createElement(StatusView, { result, now, notes })));

  it("draws the open notes above the services and the resolved ones below, newest first, with date and service", () => {
    const html = draw(file());
    const at = (s: string) => html.indexOf(s);
    expect(at("Current incidents")).toBeGreaterThan(-1);
    expect(at("Current incidents")).toBeLessThan(at('id="services"'));
    expect(at('id="services"')).toBeLessThan(at("Recently resolved"));
    expect(at("Recently resolved")).toBeLessThan(at('id="checks"'));
    const text = htmlText(html);
    expect(text).toContain("Explorer is slow");
    expect(text).toContain("Identified");
    expect(text).toContain("Blocks are indexed late. We are looking at it.");
    expect(text).toContain("Affects Explorer");
    expect(text).toContain("Faucet paused");
    expect(text).toContain("Resolved");
    expect(text).toContain("Affects Faucet");
    expect(text).not.toContain("Seed restarted");
    expect(html).toMatch(/<time dateTime="[^"]+" title="[^"]+">/);
  });

  it("draws the text of a note as text, never as markup", () => {
    const raw = sample();
    (raw.notes as Record<string, unknown>[])[0] = {
      ...(raw.notes as Record<string, unknown>[])[0],
      title: "<img src=x onerror=alert(1)>",
      body: "<b>bold</b> [link](https://example.org)",
    };
    const html = draw(file(raw));
    expect(html).not.toContain("<img src=x");
    expect(html).not.toContain("<b>bold</b>");
    expect(html).toContain("&lt;b&gt;bold&lt;/b&gt;");
  });

  it("draws no incident section without notes, and the page is otherwise the same", () => {
    for (const notes of [null, file({ ...sample(), notes: [] })]) {
      const html = draw(notes);
      expect(html).not.toContain('id="incidents"');
      expect(html).not.toContain('id="resolved"');
      expect(html).toContain('id="services"');
    }
  });

  it("keeps to the site's prose rules", () => {
    const t = htmlText(draw(file()));
    expect(t).not.toMatch(/\b(this site|this page)\b/i);
    expect(t).not.toMatch(/demo|placeholder|pre-launch|devnet/i);
  });
});
