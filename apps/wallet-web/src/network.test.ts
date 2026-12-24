import { formatNumber } from "@ltr/ui-kit";
import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it } from "vitest";
import {
  answerText,
  choiceDetail,
  choiceName,
  type Connection,
  minedCoinsWait,
  type NetworkState,
  networkBridge,
  offersSwitch,
  paymentVerified,
  scanText,
  stateDetail,
  type SwitchAnswer,
} from "./network";
import { receivedUnverified } from "./pages/Overview";
import type { HistoryTx } from "./api";
import { t } from "./i18n/t";

const holder = globalThis as { __LATARIS_NETWORK__?: unknown };

afterEach(() => {
  delete holder.__LATARIS_NETWORK__;
});

function state(over: Partial<NetworkState> = {}): NetworkState {
  return { network: "main", choices: ["main", "devnet"], error: null, ...over };
}

function answer(over: Partial<SwitchAnswer> = {}): SwitchAnswer {
  return { outcome: "done", state: state(), error: null, ...over };
}

describe("how long a mined coin waits", () => {
  it("is each network's own number, the one its rules have", () => {
    expect([minedCoinsWait("main"), minedCoinsWait("devnet"), minedCoinsWait("regtest")]).toEqual([formatNumber(1_000), "100", "100"]);
    const rules = readFileSync(new URL("../../../crates/ltr-consensus/src/params.rs", import.meta.url), "utf8");
    expect([...rules.matchAll(/coinbase_maturity: ([\d_]+),/g)].map((m) => Number(m[1]!.replaceAll("_", "")))).toEqual([1_000, 100, 100]);
  });

  it("is said in the sentence under the balances", () => {
    expect(t("overview.available_coins_can_be_sent_now", { blocks: minedCoinsWait("main") })).toContain(`${formatNumber(1_000)} blocks`);
  });
});

describe("where the network is chosen", () => {
  it("is nowhere but the Android app, whose window script defines it", () => {
    expect(networkBridge()).toBeNull();
    const app = { status: () => Promise.resolve(state()) };
    holder.__LATARIS_NETWORK__ = app;
    expect(networkBridge()).toBe(app);
  });

  it("shows Settings' section only when the app offers a choice", () => {
    expect(offersSwitch(state())).toBe(true);
    expect(offersSwitch(state({ choices: [] }))).toBe(false);
    expect(offersSwitch(state({ choices: ["main"] }))).toBe(false);
    expect(offersSwitch(null)).toBe(false);
    expect(offersSwitch(undefined)).toBe(false);
  });

  it("names the networks as the desktop app does: Main, and Testnet for devnet", () => {
    expect(choiceName("main")).toBe("Main");
    expect(choiceName("devnet")).toBe("Testnet");
    expect(choiceDetail("main")).toBe(t("network.main_detail"));
    expect(choiceDetail("devnet")).toBe(t("network.testnet_detail"));
    expect(t("network.main_detail")).toContain("coins have value");
    expect(t("network.testnet_detail")).toContain("have no value");
  });
});

describe("what a switch says", () => {
  it("says nothing when it went as asked or nothing changed", () => {
    expect(answerText(answer())).toBeNull();
    expect(answerText(answer({ outcome: "unchanged" }))).toBeNull();
  });

  it("says why it was refused or failed", () => {
    expect(answerText(answer({ outcome: "swaps_open" }))).toBe(t("network.swaps_open"));
    expect(answerText(answer({ outcome: "unavailable" }))).toBe(t("network.unavailable"));
    expect(answerText(answer({ outcome: "failed", error: "no room" }))).toBe(t("network.failed", { detail: "no room" }));
  });
});

function connection(over: Partial<Connection> = {}): Connection {
  return {
    peers: [],
    scan: "blocks",
    state: "unverified",
    verified_height: null,
    tip: 120,
    pinned_seeds: 1,
    wallet_on_chain: true,
    error: null,
    ...over,
  };
}

function received(over: Partial<HistoryTx> = {}): HistoryTx {
  return {
    txid: "00",
    status: "confirmed",
    height: 100,
    confirmations: 21,
    time: 0,
    coinbase: false,
    received: "1",
    received_units: 100,
    sent: "0",
    sent_units: 0,
    ...over,
  } as HistoryTx;
}

describe("whether a received payment is verified (docs/LIGHT.md, \"Who it trusts\")", () => {
  it("is never qualified outside the Android app", () => {
    expect(paymentVerified(null, 100)).toBe(true);
    expect(paymentVerified(null, undefined)).toBe(true);
  });

  it("is verified only up to the block an authenticated seed has shown", () => {
    const c = connection({ state: "verified", verified_height: 110 });
    expect(paymentVerified(c, 100)).toBe(true);
    expect(paymentVerified(c, 110)).toBe(true);
    expect(paymentVerified(c, 111)).toBe(false);
    expect(paymentVerified(c, undefined)).toBe(false);
  });

  it("is not verified by its height alone while the wallet is on a branch the chain has left", () => {
    const c = connection({ state: "verified", verified_height: 110, wallet_on_chain: false });
    expect(paymentVerified(c, 100)).toBe(false);
  });

  it("is not verified while the light client is not running", () => {
    expect(paymentVerified(connection({ state: "not_running" }), 100)).toBe(false);
  });

  it("is not verified while no seed is, nor before the app's first answer", () => {
    expect(paymentVerified(connection(), 100)).toBe(false);
    expect(paymentVerified(connection({ verified_height: 110 }), 100)).toBe(false);
    expect(paymentVerified(undefined, 100)).toBe(false);
  });

  it("qualifies payments received and block rewards, never what the wallet sent", () => {
    const no = () => false;
    expect(receivedUnverified(received(), no)).toBe(true);
    expect(receivedUnverified(received({ coinbase: true }), no)).toBe(true);
    // Sent (with change back): the net is negative; sending is the user's own act.
    expect(receivedUnverified(received({ received_units: 30, sent_units: 100 }), no)).toBe(false);
    // Not yet in a block: "Pending" already says so.
    expect(receivedUnverified(received({ status: "pending" }), no)).toBe(false);
    expect(receivedUnverified(received(), () => true)).toBe(false);
  });

  it("says what the state means, and how blocks are checked", () => {
    expect(stateDetail(connection({ state: "verified", verified_height: 1234 }))).toBe(
      t("network.verified_detail", { height: formatNumber(1234) }),
    );
    expect(stateDetail(connection())).toBe(t("network.unverified_detail"));
    expect(stateDetail(connection({ pinned_seeds: 0 }))).toBe(t("network.unverified_no_seed_detail"));
    // Not running says so, never that this version names no seed.
    expect(stateDetail(connection({ state: "not_running", pinned_seeds: 0 }))).toBe(t("network.not_running_detail"));
    expect(stateDetail(connection({ state: "not_running", pinned_seeds: 1 }))).toBe(t("network.not_running_detail"));
    expect(t("network.unverified_detail")).toContain("you can still send");
    expect(scanText("filters")).toBe(t("network.scan_filters"));
    expect(scanText("blocks")).toBe(t("network.scan_blocks"));
    expect(scanText("waiting_for_filter_peers")).toBe(t("network.scan_waiting_for_filter_nodes"));
    expect(scanText("waiting_for_checkpoint")).toBe(t("network.scan_waiting_for_checkpoint"));
  });
});
