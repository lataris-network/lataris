// The status page's logic (status.ts) and the page drawn in each of its states (pages/Status.tsx).
import { formatDate } from "@ltr/ui-kit";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { describe, expect, it } from "vitest";
import { StatusView } from "./pages/Status";
import { htmlText } from "./render.test-helpers";
import {
  announceKey,
  DEFAULT_STATUS_URL,
  detailFacts,
  EXPECTED_SERVICES,
  fetchStatus,
  formatAgo,
  isStale,
  latencyText,
  messageText,
  nextResult,
  overallText,
  parseStatus,
  type Service,
  STALE_AFTER_SECS,
  STATUS_URL,
  type StatusFile,
  type StatusResult,
  shown,
  summary,
} from "./status";

const T = 1_765_100_000;

/** A schema 1 file as the probe writes it (docs/STATUS.md), every service up. */
function sample(): Record<string, unknown> {
  return {
    schema: 1,
    generated_at: T,
    overall: "up",
    services: [
      { name: "Node", kind: "latarisd", status: "up", checked_at: T, latency_ms: 4, message: "ok", details: { blocks: 1234, tip_age_secs: 30, peers: 3 } },
      { name: "Explorer", kind: "explorer", status: "up", checked_at: T, latency_ms: 12, message: "ok", details: { height: 1234, node_height: 1234 } },
      { name: "Faucet", kind: "faucet", status: "up", checked_at: T, latency_ms: 9, message: "ok", details: { network: "devnet", unpaid: 0 } },
      { name: "Pool", kind: "pool", status: "up", checked_at: T, latency_ms: 2, message: "ok", details: { height: 1235, workers: 1 } },
      { name: "Website", kind: "http", status: "up", checked_at: T, latency_ms: 30, message: "ok", details: { http_status: 200 } },
      { name: "Seed 1", kind: "tcp", status: "up", checked_at: T, latency_ms: 18, message: "ok", details: null },
    ],
  };
}

function file(raw: Record<string, unknown> = sample()): StatusFile {
  const f = parseStatus(raw);
  if (!f) throw new Error("the sample does not parse");
  return f;
}

/** The sample with service `i` changed and `overall` set. */
function withService(i: number, change: Record<string, unknown>, overall: string): Record<string, unknown> {
  const raw = sample();
  const list = raw.services as Record<string, unknown>[];
  list[i] = { ...list[i], ...change };
  return { ...raw, overall };
}

function service(over: Partial<Service>): Service {
  return { key: "0", name: "X", kind: "latarisd", status: "up", checkedAt: T, latencyMs: 1, message: "ok", details: null, ...over };
}

describe("parseStatus", () => {
  it("reads a valid file, the services in the file's order", () => {
    const f = file();
    expect(f.generatedAt).toBe(T);
    expect(f.overall).toBe("up");
    expect(f.services.map((s) => s.name)).toEqual(["Node", "Explorer", "Faucet", "Pool", "Website", "Seed 1"]);
    expect(f.services[0]).toMatchObject({ kind: "latarisd", status: "up", latencyMs: 4, message: "ok", checkedAt: T });
    expect(f.services.map((s) => s.key)).toEqual(["0", "1", "2", "3", "4", "5"]);
  });

  it("reads each state", () => {
    expect(parseStatus(withService(3, { status: "degraded", message: "no block template from its node yet" }, "degraded"))?.overall).toBe("degraded");
    expect(parseStatus(withService(1, { status: "down", latency_ms: null, details: null, message: "HTTP 503" }, "down"))?.overall).toBe("down");
  });

  it("is no data for another schema, or for anything that is not a status file", () => {
    for (const schema of [2, 0, "1", null, undefined]) expect(parseStatus({ ...sample(), schema }), String(schema)).toBeNull();
    for (const raw of [null, undefined, 1, "x", [], [sample()], {}]) expect(parseStatus(raw)).toBeNull();
  });

  it("is no data when a required field is missing or mistyped", () => {
    const drop = (k: string) => {
      const raw = sample();
      delete raw[k];
      return raw;
    };
    for (const k of ["generated_at", "overall", "services"]) expect(parseStatus(drop(k)), k).toBeNull();
    expect(parseStatus({ ...sample(), generated_at: "1765100000" })).toBeNull();
    expect(parseStatus({ ...sample(), generated_at: -1 })).toBeNull();
    expect(parseStatus({ ...sample(), generated_at: 1e20 })).toBeNull();
    expect(parseStatus({ ...sample(), overall: "fine" })).toBeNull();
    expect(parseStatus({ ...sample(), services: {} })).toBeNull();
    for (const k of ["name", "kind", "status"]) {
      const raw = sample();
      const first = (raw.services as Record<string, unknown>[])[0] as Record<string, unknown>;
      delete first[k];
      expect(parseStatus(raw), k).toBeNull();
    }
    expect(parseStatus(withService(0, { name: "  " }, "up"))).toBeNull();
    expect(parseStatus(withService(0, { status: "maintenance" }, "up"))).toBeNull();
    expect(parseStatus({ ...sample(), services: [null] })).toBeNull();
  });

  it("is no data for an empty list, which would otherwise read as all working", () => {
    expect(parseStatus({ ...sample(), services: [] })).toBeNull();
  });

  it("is no data when overall is not the worst service state", () => {
    expect(parseStatus({ ...sample(), overall: "down" })).toBeNull();
    expect(parseStatus(withService(0, { status: "down" }, "up"))).toBeNull();
    expect(parseStatus(withService(0, { status: "down" }, "degraded"))).toBeNull();
  });

  it("tolerates unknown kinds and fields, and reads optional fields of the wrong type as absent", () => {
    const raw = withService(5, { kind: "satellite", extra: { a: 1 }, latency_ms: "fast", checked_at: "now", message: 5, details: [1] }, "up");
    const f = parseStatus({ ...raw, region: "eu" });
    expect(f?.services[5]).toMatchObject({ name: "Seed 1", kind: "satellite", status: "up", latencyMs: null, checkedAt: null, message: "", details: null });
  });

  it("clips a long name or message", () => {
    const f = parseStatus(withService(0, { message: "x".repeat(1000) }, "up"));
    expect(f?.services[0]?.message.length).toBe(200);
  });
});

describe("staleness, at the five-minute edge", () => {
  it("is current up to exactly five minutes, stale one second after", () => {
    expect(STALE_AFTER_SECS).toBe(300);
    expect(isStale(T, T)).toBe(false);
    expect(isStale(T, T + 300)).toBe(false);
    expect(isStale(T, T + 301)).toBe(true);
    expect(isStale(T, T + 86_400)).toBe(true);
  });

  it("is stale when the file is more than five minutes ahead of the browser's clock", () => {
    expect(isStale(T, T - 300)).toBe(false);
    expect(isStale(T, T - 301)).toBe(true);
  });

  it("shows a file as current or stale by its age", () => {
    const result: StatusResult = { kind: "file", file: file() };
    expect(shown(result, T + 300)).toMatchObject({ kind: "current", age: 300 });
    expect(shown(result, T + 301)).toMatchObject({ kind: "stale", age: 301 });
    expect(shown({ kind: "loading" }, T)).toEqual({ kind: "loading" });
    expect(shown({ kind: "nodata" }, T)).toEqual({ kind: "nodata" });
  });

  it("keeps an earlier good file after a failed fetch, and is no data without one", () => {
    const good: StatusResult = { kind: "file", file: file() };
    expect(nextResult({ kind: "loading" }, null)).toEqual({ kind: "nodata" });
    expect(nextResult({ kind: "nodata" }, null)).toEqual({ kind: "nodata" });
    expect(nextResult(good, null)).toBe(good);
    expect(nextResult({ kind: "nodata" }, file())).toEqual(good);
  });
});

describe("the words", () => {
  it("says the overall state, counting the services in it", () => {
    expect(overallText(file())).toBe("All services are working");
    expect(overallText(file(withService(3, { status: "degraded" }, "degraded")))).toBe("A service is degraded");
    const two = withService(3, { status: "degraded" }, "degraded");
    (two.services as Record<string, unknown>[])[2] = { ...(two.services as Record<string, unknown>[])[2], status: "degraded" };
    expect(overallText(file(two))).toBe("Some services are degraded");
    expect(overallText(file(withService(1, { status: "down" }, "down")))).toBe("A service is down");
  });

  it("sums up each state in one line, and announces only a change of state", () => {
    const f = file();
    expect(summary(shown({ kind: "file", file: f }, T + 60))).toBe("All services are working.");
    expect(summary(shown({ kind: "file", file: f }, T + 3600))).toBe(`Status unknown: the last check is from ${formatDate(T)}.`);
    expect(summary({ kind: "nodata" })).toBe("No status data is available right now.");
    expect(summary({ kind: "loading" })).toBe("");
    expect(announceKey({ kind: "loading" })).toBeNull();
    // Two refreshes of a working network: the same key, so nothing is said again.
    expect(announceKey(shown({ kind: "file", file: f }, T + 10))).toBe(announceKey(shown({ kind: "file", file: f }, T + 70)));
    expect(announceKey(shown({ kind: "file", file: file(withService(1, { status: "down" }, "down")) }, T))).toBe("current:down");
    expect(announceKey(shown({ kind: "file", file: f }, T + 3600))).toBe("stale");
  });

  it("says how long ago in minutes, hours and days", () => {
    const s = (x: string) => x.replace(/ /g, " ");
    expect(formatAgo(0)).toBe("less than a minute ago");
    expect(formatAgo(-30)).toBe("less than a minute ago");
    expect(formatAgo(59)).toBe("less than a minute ago");
    expect(s(formatAgo(60))).toBe("1 minute ago");
    expect(s(formatAgo(299))).toBe("4 minutes ago");
    expect(s(formatAgo(7200))).toBe("2 hours ago");
    expect(s(formatAgo(86_400))).toBe("1 day ago");
    expect(formatAgo(-120)).toBe("ahead of your clock");
  });

  it("shows the probe's message, and nothing for ok", () => {
    expect(messageText(service({ message: "ok" }))).toBe("");
    expect(messageText(service({ message: "" }))).toBe("");
    expect(messageText(service({ message: "no answer within 5 s" }))).toBe("No answer within 5 s");
    expect(messageText(service({ message: "HTTP 503" }))).toBe("HTTP 503");
  });

  it("formats a few details by kind, and none for other kinds", () => {
    const s = (x: string[]) => x.map((v) => v.replace(/ /g, " "));
    const f = file();
    expect(s(detailFacts(f.services[0] as Service))).toEqual(["Height 1 234", "3 peers"]);
    expect(s(detailFacts(f.services[1] as Service))).toEqual(["Height 1 234"]);
    expect(detailFacts(f.services[2] as Service)).toEqual([]);
    expect(s(detailFacts(f.services[3] as Service))).toEqual(["Height 1 235", "1 worker"]);
    expect(detailFacts(f.services[4] as Service)).toEqual([]);
    expect(detailFacts(f.services[5] as Service)).toEqual([]);
    expect(detailFacts(service({ kind: "satellite", details: { blocks: 5 } }))).toEqual([]);
    // A value the service did not give is null in the file, and left out here.
    expect(s(detailFacts(service({ kind: "pool", details: { height: null, workers: 0 } })))).toEqual(["0 workers"]);
    expect(detailFacts(service({ kind: "latarisd", details: { blocks: -1, peers: 1.5 } }))).toEqual([]);
    expect(detailFacts(service({ details: null }))).toEqual([]);
    expect(latencyText(4).replace(/ /g, " ")).toBe("4 ms");
  });
});

describe("fetchStatus", () => {
  const answer = (status: number, body: string): typeof fetch =>
    (async () => new Response(body, { status })) as typeof fetch;

  it("reads the default address unless the build sets another", () => {
    expect(DEFAULT_STATUS_URL).toBe("https://status.lataris.com/status.json");
    expect(STATUS_URL).toMatch(/^https?:\/\//);
  });

  it("asks once, without the cache and without credentials", async () => {
    let seen: RequestInit | undefined;
    let url = "";
    const f = (async (u: string, init?: RequestInit) => {
      url = u;
      seen = init;
      return new Response(JSON.stringify(sample()), { status: 200 });
    }) as typeof fetch;
    expect((await fetchStatus("https://status.example/status.json", { fetch: f }))?.services.length).toBe(6);
    expect(url).toBe("https://status.example/status.json");
    expect(seen).toMatchObject({ method: "GET", mode: "cors", cache: "no-store", credentials: "omit" });
    expect(seen?.signal).toBeInstanceOf(AbortSignal);
  });

  it("is no data for a status other than 200, invalid JSON, another schema or a body too large", async () => {
    const u = "https://status.example/status.json";
    expect(await fetchStatus(u, { fetch: answer(404, JSON.stringify(sample())) })).toBeNull();
    expect(await fetchStatus(u, { fetch: answer(503, "") })).toBeNull();
    expect(await fetchStatus(u, { fetch: answer(200, "{not json") })).toBeNull();
    expect(await fetchStatus(u, { fetch: answer(200, JSON.stringify({ ...sample(), schema: 2 })) })).toBeNull();
    expect(await fetchStatus(u, { fetch: answer(200, " ".repeat(300 * 1024)) })).toBeNull();
  });

  it("is no data when the network fails", async () => {
    const f = (async () => {
      throw new TypeError("Failed to fetch");
    }) as typeof fetch;
    expect(await fetchStatus("https://status.example/status.json", { fetch: f })).toBeNull();
  });

  it("gives up after the timeout", async () => {
    let aborted = false;
    const f = ((_u: string, init?: RequestInit) =>
      new Promise<Response>((_resolve, reject) => {
        init?.signal?.addEventListener("abort", () => {
          aborted = true;
          reject(new DOMException("aborted", "AbortError"));
        });
      })) as typeof fetch;
    expect(await fetchStatus("https://status.example/status.json", { fetch: f, timeoutMs: 20 })).toBeNull();
    expect(aborted).toBe(true);
  });

  it("asks nothing once the page has gone", async () => {
    const ctrl = new AbortController();
    ctrl.abort();
    let called = false;
    const f = (async () => {
      called = true;
      return new Response("{}");
    }) as typeof fetch;
    expect(await fetchStatus("https://status.example/status.json", { fetch: f, signal: ctrl.signal })).toBeNull();
    expect(called).toBe(false);
  });
});

describe("the page, drawn in each state", () => {
  const draw = (result: StatusResult, now: number, announcement = "") =>
    renderToStaticMarkup(
      createElement(MemoryRouter, { initialEntries: ["/status"] }, createElement(StatusView, { result, now, announcement })),
    );
  const text = (result: StatusResult, now: number) => htmlText(draw(result, now));
  /** The words on the masthead's plate: the overall state. */
  const plate = (html: string) => htmlText(/<div class="masthead-side">([\s\S]*?)<\/div>/.exec(html)?.[1] ?? "");
  const degraded = file(withService(3, { status: "degraded", message: "no block template from its node yet", details: { height: null, workers: 0 } }, "degraded"));
  const down = file(withService(1, { status: "down", latency_ms: null, details: null, message: "no answer within 5 s" }, "down"));

  it("loaded: the overall line, when, and every service in a captioned table", () => {
    const html = draw({ kind: "file", file: file() }, T + 120);
    const t = htmlText(html);
    expect(t).toContain("Service status");
    expect(plate(html)).toBe(`All services are working Last checked ${htmlText(formatDate(T))}, 2 minutes ago.`);
    expect(t).toContain(`Last checked ${htmlText(formatDate(T))}, 2 minutes ago.`);
    expect(html.toLowerCase()).toContain(`<time datetime="${new Date(T * 1000).toISOString().toLowerCase()}"`);
    expect(html).toMatch(/<caption[^>]*>Services at the last check, /);
    expect(t).toContain("Service State Details Response time");
    expect(t).toContain("Node Working Height 1 234, 3 peers 4 ms");
    // The dash is hidden from screen readers, which hear "None" instead.
    expect(t).toContain("Seed 1 Working —None 18 ms");
    expect(t).not.toContain("Status unknown");
    expect(t).toContain("What is checked");
  });

  it("loaded, degraded and down: each state in words, with the probe's message", () => {
    const d = text({ kind: "file", file: degraded }, T);
    expect(d).toContain("A service is degraded");
    expect(d).toContain("Pool Degraded No block template from its node yet 0 workers 2 ms");
    const x = text({ kind: "file", file: down }, T);
    expect(x).toContain("A service is down");
    expect(x).toContain("Explorer Down No answer within 5 s —Not measured");
  });

  it("stale: status unknown, the last results labelled as the last known state", () => {
    const html = draw({ kind: "file", file: down }, T + 301);
    const t = htmlText(html);
    expect(t).toContain("Status unknown");
    expect(t).toContain(`The last check is from ${htmlText(formatDate(T))}, 5 minutes ago.`);
    expect(html).toMatch(/<caption[^>]*>The last known state, from /);
    expect(t).toContain("Last known state");
    expect(plate(html)).toMatch(/^Status unknown The last check is from /);
    expect(t).not.toMatch(/All services are working|A service is down|Some services are/);
    // Words, never colour alone; and the hue goes, since it is not live.
    expect(t).toContain("Explorer Down");
    expect(html).not.toContain("status-danger");
  });

  it("no data: says so plainly, shows no services and does not say they are down", () => {
    const html = draw({ kind: "nodata" }, T);
    const t = htmlText(html);
    expect(plate(html)).toMatch(/^No status data is available right now\. The status service may be unreachable/);
    expect(html).not.toContain("<table");
    expect(plate(html)).not.toMatch(/working|degraded|down/i);
    expect(t).not.toMatch(/Working|is down|are down|All services/);
  });

  it("loading: a quiet loading line, never a fake all good", () => {
    const html = draw({ kind: "loading" }, T);
    const t = htmlText(html);
    expect(plate(html)).toBe("Loading the latest check…");
    // Neither the plate nor the table says a state (the section of what is checked names them in words).
    expect(t).not.toMatch(/All services are|Working|Some services|A service is/);
    expect(htmlText(/<table[\s\S]*<\/table>/.exec(html)?.[0] ?? "")).not.toMatch(/Working|Degraded|Down/);
    expect(html).not.toContain("<time");
  });

  it("loading: holds the room of the loaded table, as bars, so what arrives moves nothing below it", () => {
    const html = draw({ kind: "loading" }, T);
    const loaded = draw({ kind: "file", file: file() }, T);
    const part = (h: string, tag: string) => new RegExp(`<${tag}[ >][\\s\\S]*?</${tag}>`).exec(h)?.[0] ?? "";
    // The same section, the same columns in the same words, a row of bars for each service the public file lists.
    expect(html).toMatch(/<section class="section section-pending" aria-labelledby="services-h" aria-hidden="true" id="services">/);
    expect(htmlText(html)).toContain("Services");
    expect(part(html, "thead")).toBe(part(loaded, "thead"));
    expect(part(html, "tbody").match(/<tr[ >]/g)).toHaveLength(EXPECTED_SERVICES);
    expect(html.match(/class="pending-bar /g)).toHaveLength(EXPECTED_SERVICES * 4);
    // A bar says nothing: no word, no number, no date, and nothing a screen reader would read out.
    expect(htmlText(part(html, "tbody"))).toBe("");
    expect(html.match(/class="pending-bar [^"]*" aria-hidden="true"/g)).toHaveLength(EXPECTED_SERVICES * 4);
    expect(html).toMatch(/<caption[^>]*>Services at the last check, …\u2007+<\/caption>/);
    // The page keeps its place for the plate on the masthead and for the incident-free layout below the table.
    expect(html).toContain('class="article status-page"');
    expect(html.indexOf('id="services"')).toBeLessThan(html.indexOf('id="checks"'));
  });

  it("is a section of bars only while loading: the loaded and stale tables are for everyone", () => {
    for (const r of [{ kind: "file", file: file() }, { kind: "file", file: down }] as StatusResult[]) {
      for (const now of [T, T + 3600]) {
        const html = draw(r, now);
        expect(html).not.toContain("pending-bar");
        expect(html).not.toContain("section-pending");
        expect(html).toMatch(/<section class="section" aria-labelledby="services-h" id="services">/);
      }
    }
    expect(draw({ kind: "nodata" }, T)).not.toContain('id="services"');
  });

  it("has one polite live region, which carries only what it is given", () => {
    const html = draw({ kind: "file", file: file() }, T, "All services are working.");
    expect(html).toContain('role="status" aria-live="polite" aria-atomic="true">All services are working.</div>');
    expect(draw({ kind: "file", file: file() }, T)).toContain('aria-live="polite" aria-atomic="true"></div>');
  });

  it("keeps to the site's prose rules in every state", () => {
    for (const r of [{ kind: "loading" }, { kind: "nodata" }, { kind: "file", file: file() }, { kind: "file", file: down }] as StatusResult[]) {
      for (const now of [T, T + 3600]) {
        const t = text(r, now);
        expect(t).not.toMatch(/\b(this site|this page)\b/i);
        expect(t).not.toMatch(/demo|placeholder|pre-launch|testnet|devnet/i);
        expect(t).not.toMatch(/\b(docs|scripts|contrib)\/|\.md\b|status\.json/);
      }
    }
  });
});
