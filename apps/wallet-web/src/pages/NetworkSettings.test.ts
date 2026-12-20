// Settings' read-only connection section and the history's status of a received payment, in the Android app
// (docs/LIGHT.md, "Who it trusts"). Rendered to markup with the app's answer already in the query cache; outside the
// app (no window script) neither says anything new.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it } from "vitest";
import type { HistoryTx } from "../api";
import { t } from "../i18n/t";
import type { Connection } from "../network";
import { CONNECTION_QUERY, NetworkConnection } from "./NetworkSettings";
import { StatusBadge } from "./Overview";

const holder = globalThis as { __LATARIS_NETWORK__?: unknown; __LATARIS_SCREEN__?: unknown };

afterEach(() => {
  delete holder.__LATARIS_NETWORK__;
  delete holder.__LATARIS_SCREEN__;
});

/** `node` rendered with `answer` as the app's connection (none: outside the app). */
function render(node: ReactElement, answer?: Connection): string {
  const client = new QueryClient();
  if (answer) {
    holder.__LATARIS_NETWORK__ = { connection: () => Promise.resolve(answer) };
    client.setQueryData(CONNECTION_QUERY, answer);
  }
  return renderToStaticMarkup(
    createElement(QueryClientProvider, { client }, createElement(MemoryRouter, null, node)),
  );
}

const text = (html: string) => html.replace(/<[^>]*>/g, " ").replace(/&#x27;/g, "'").replace(/\s+/g, " ");

const seed = { address: "169.58.90.29:47333", authenticated: true, group: "169.58.0.0/16" };
const other = { address: "203.0.113.9:47333", authenticated: false, group: "203.0.0.0/16" };

function conn(over: Partial<Connection> = {}): Connection {
  return {
    peers: [seed, other],
    scan: "blocks",
    state: "verified",
    verified_height: 110,
    tip: 112,
    pinned_seeds: 1,
    wallet_on_chain: true,
    error: null,
    ...over,
  };
}

const tx = (height: number): HistoryTx =>
  ({
    txid: "00",
    status: "confirmed",
    height,
    confirmations: 3,
    time: 0,
    coinbase: false,
    received: "1",
    received_units: 100,
    sent: "0",
    sent_units: 0,
  }) as HistoryTx;

describe("the connection section", () => {
  it("is not shown outside the Android app", () => {
    expect(render(createElement(NetworkConnection))).toBe("");
  });

  it("lists the nodes, which proved their identity, the scan mode and the state", () => {
    const out = text(render(createElement(NetworkConnection), conn()));
    expect(out).toContain(t("network.connection"));
    expect(out).toContain(t("network.verified"));
    expect(out).toContain(t("network.scan_blocks"));
    expect(out).toContain(seed.address);
    expect(out).toContain(other.address);
    expect(out).toContain(t("network.node_authenticated"));
    expect(out).toContain(t("network.node_unauthenticated"));
    expect(out).toContain(t("network.node_group", { group: seed.group }));
  });

  it("says plainly when no seed node backs the chain, and that sending still works", () => {
    const out = text(render(createElement(NetworkConnection), conn({ state: "unverified", verified_height: null, peers: [other] })));
    expect(out).toContain(t("network.unverified"));
    expect(out).toContain(t("network.unverified_detail"));
    const none = text(render(createElement(NetworkConnection), conn({ state: "unverified", peers: [] })));
    expect(none).toContain(t("network.no_nodes"));
  });
});

describe("a light client that is not running", () => {
  it("is said to be not running, never a build without seeds", () => {
    const out = text(render(createElement(NetworkConnection), conn({ state: "not_running", peers: [], verified_height: null, error: "no room" })));
    expect(out).toContain(t("network.not_running"));
    expect(out).toContain(t("network.not_running_detail"));
    expect(out).not.toContain(t("network.unverified_no_seed_detail"));
    expect(out).not.toContain(t("network.verified"));
  });
});

describe("in the Android app, an answer that is missing or failed", () => {
  const confirmed = t("common.n_confirmations", { count: 3 });
  const unverified = t("network.not_yet_verified_confirmations", { confirmations: confirmed });

  it("reads as not yet verified when the app has no connection call", () => {
    holder.__LATARIS_NETWORK__ = { status: () => Promise.resolve(null) };
    expect(text(render(createElement(StatusBadge, { tx: tx(100) })))).toContain(unverified);
    delete holder.__LATARIS_NETWORK__;
    // Any of the app's window calls says it is the app.
    holder.__LATARIS_SCREEN__ = { secure: () => Promise.resolve() };
    expect(text(render(createElement(StatusBadge, { tx: tx(100) })))).toContain(unverified);
  });

  it("reads as not yet verified when the last answer failed, whatever an earlier one said", () => {
    const client = new QueryClient();
    holder.__LATARIS_NETWORK__ = { connection: () => Promise.reject(new Error("gone")) };
    const query = client.getQueryCache().build(client, { queryKey: CONNECTION_QUERY });
    query.setState({
      data: conn(),
      dataUpdatedAt: 1,
      status: "error",
      error: new Error("gone"),
      errorUpdatedAt: 2,
      fetchStatus: "idle",
    });
    const out = renderToStaticMarkup(
      createElement(QueryClientProvider, { client }, createElement(MemoryRouter, null, createElement(StatusBadge, { tx: tx(100) }))),
    );
    expect(text(out)).toContain(unverified);
  });

  /** StatusBadge for a payment at 100 with the connection query in `state`. */
  function withState(state: Record<string, unknown>): string {
    // No fetch on mount, so the state set here is the one rendered.
    const client = new QueryClient({ defaultOptions: { queries: { staleTime: Infinity } } });
    holder.__LATARIS_NETWORK__ = { connection: () => Promise.resolve(conn()) };
    client.getQueryCache().build(client, { queryKey: CONNECTION_QUERY }).setState({
      data: conn(),
      dataUpdatedAt: Date.now(),
      status: "success",
      fetchStatus: "idle",
      ...state,
    });
    return text(
      renderToStaticMarkup(
        createElement(QueryClientProvider, { client }, createElement(MemoryRouter, null, createElement(StatusBadge, { tx: tx(100) }))),
      ),
    );
  }

  it("reads as not yet verified when the answer is older than 20 s", () => {
    expect(withState({})).not.toContain(unverified);
    expect(withState({ dataUpdatedAt: Date.now() - 15_000 })).not.toContain(unverified);
    expect(withState({ dataUpdatedAt: Date.now() - 25_000 })).toContain(unverified);
  });

  it("reads as not yet verified while a failed ask is being retried", () => {
    expect(withState({ fetchStatus: "fetching", fetchFailureCount: 1 })).toContain(unverified);
  });

  it("changes nothing outside the app (desktop, browser wallet)", () => {
    expect(text(render(createElement(StatusBadge, { tx: tx(100) })))).not.toContain(unverified);
  });
});

describe("a received payment's status", () => {
  const confirmed = t("common.n_confirmations", { count: 3 });
  const unverified = t("network.not_yet_verified_confirmations", { confirmations: confirmed });

  it("reads as confirmed outside the app, and in the app up to the block a seed has shown", () => {
    expect(text(render(createElement(StatusBadge, { tx: tx(111) })))).toContain(confirmed);
    expect(text(render(createElement(StatusBadge, { tx: tx(111) })))).not.toContain(unverified);
    expect(text(render(createElement(StatusBadge, { tx: tx(110) }), conn()))).not.toContain(unverified);
  });

  it("reads as not yet verified above it, and whenever the app is unverified", () => {
    expect(text(render(createElement(StatusBadge, { tx: tx(111) }), conn()))).toContain(unverified);
    expect(text(render(createElement(StatusBadge, { tx: tx(100) }), conn({ state: "unverified" })))).toContain(unverified);
    // On a branch the light client's chain has left, its height proves nothing.
    expect(text(render(createElement(StatusBadge, { tx: tx(100) }), conn({ wallet_on_chain: false })))).toContain(unverified);
  });
});
