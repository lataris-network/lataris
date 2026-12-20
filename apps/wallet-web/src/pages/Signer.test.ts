// The offline signer's screens (src/pages/Signer.tsx), rendered to markup: the review a phone shows before it signs
// (docs/SIGNER.md, section 6) and when its Sign button is offered, the warned mode change (with the wallet's
// password to go online), Settings' mode and connection sections, the export's comparison ledger, and a watch-only
// wallet's way to the phone on Send. Outside the Android app (no window script) the mode screens show nothing.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it } from "vitest";
import type { Decoded } from "../api";
import { t } from "../i18n/t";
import { MODE_QUERY, type ModeState, signerReview } from "../signer";
import { ShowToPhone } from "./Send";
import { ModeChange, SignControls, SignerConnection, SignerModeSettings, SignerReview, WatchSummaryLedger } from "./Signer";

const holder = globalThis as { __LATARIS_SIGNER__?: unknown };

afterEach(() => {
  delete holder.__LATARIS_SIGNER__;
});

const state = (mode: ModeState["mode"]): ModeState => ({
  mode,
  signer_keys: 1000,
  max_export: 150,
  frame_sizes: [500, 1000],
  error: null,
});

/** `node` rendered, inside the Android app when `mode` is given (its answer already in the query cache). */
function render(node: ReactElement, mode?: ModeState["mode"]): string {
  const client = new QueryClient();
  if (mode) {
    const s = state(mode);
    holder.__LATARIS_SIGNER__ = { status: () => Promise.resolve(s), choose: () => Promise.reject(new Error("no")), export: () => Promise.reject(new Error("no")) };
    client.setQueryData(MODE_QUERY, s);
  }
  return renderToStaticMarkup(createElement(QueryClientProvider, { client }, createElement(MemoryRouter, null, node)));
}

const text = (html: string) =>
  html
    .replace(/<[^>]*>/g, "")
    .replace(/&#x27;/g, "'")
    .replace(/&quot;/g, '"')
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ");

const PAID = "rlt1qpaid0000000000000000000000000000000000000000000000000000";
const CHANGE = "rlt1qchange00000000000000000000000000000000000000000000000000";

function decoded(over: Partial<Decoded> = {}): Decoded {
  return {
    network_matches: true,
    txid: "11".repeat(32),
    complete: false,
    version: 2,
    lock_time: 0,
    inputs: [{ address: CHANGE, signed: false, mine: true, sequence: 0xffff_fffd, amount: "2.00000000", amount_units: 200_000_000 }],
    outputs: [
      { address: PAID, role: "payment", kind: "p2pqh", amount: "1.50000000", amount_units: 150_000_000, mine: null },
      { address: CHANGE, role: "change", kind: "p2pqh", amount: "0.49990000", amount_units: 49_990_000, mine: "change" },
      { address: null, role: "payment", kind: "data", data: "6e6f7465", amount: "0.00000000", amount_units: 0, mine: null },
    ],
    fee: "0.00010000",
    fee_units: 10_000,
    fee_rate: 2,
    warnings: [],
    refusal: null,
    ...over,
  };
}

describe("the review before the phone signs", () => {
  it("shows every destination in full with its exact amount, the change as the wallet's own, data, the fee and the network", () => {
    const out = text(render(createElement(SignerReview, { decoded: decoded(), network: "Regtest" })));
    expect(out).toContain(t("signer.network_of_this_payment", { network: "Regtest" }));
    // Whole addresses, grouped by 4 on screen: the characters are all there in order.
    const plain = out.replace(/\s/g, "");
    expect(plain).toContain(PAID);
    expect(plain).toContain(CHANGE);
    expect(out).toContain(t("signer.leaves_the_wallet"));
    expect(out).toContain(t("signer.back_to_this_wallet"));
    expect(out).toContain(t("transfer.change_to_this_wallet"));
    expect(out).toContain(t("signer.amount_ltr", { amount: "1.50000000" }));
    expect(out).toContain(t("signer.amount_ltr", { amount: "0.49990000" }));
    expect(out).toContain(t("signer.amount_ltr", { amount: "0.00010000" }));
    expect(out).toContain("6e6f7465");
    expect(out).not.toContain(t("signer.refused"));
    expect(out).not.toContain(t("signer.delays"));
  });

  it("shows a refusal by its reason, and says when only a confirmed fee lets the phone sign", () => {
    const forged = decoded({ refusal: { reason: "false_change", overridable: false, output: 1 } });
    const refused = text(render(createElement(SignerReview, { decoded: forged, network: null })));
    expect(refused).toContain(t("signer.refused"));
    expect(refused).toContain(t("signer.refusal_false_change", { n: 2 }));
    const costly = decoded({ refusal: { reason: "fee_rate_above_limit", overridable: true, fee_rate: 5000 } });
    expect(text(render(createElement(SignerReview, { decoded: costly, network: null })))).toContain(t("signer.refused_unless_overridden"));
  });

  it("shows the index of own outputs, and warns when a restore with the default window may not find one", () => {
    const near = decoded();
    near.outputs[1] = { ...near.outputs[1]!, key_index: 5, path: "m/204'/1'/0'/1'/5'" };
    const out = text(render(createElement(SignerReview, { decoded: near, network: null })));
    expect(out).toContain(t("signer.index_n", { n: "5" }));
    expect(out).not.toContain(text(t("signer.far_index", { n: 2, index: "5", window: "100" })));
    const far = decoded();
    far.outputs[1] = { ...far.outputs[1]!, key_index: 149, path: "m/204'/1'/0'/1'/149'" };
    const warned = text(render(createElement(SignerReview, { decoded: far, network: null })));
    expect(warned).toContain(t("signer.index_n", { n: "149" }));
    expect(warned).toContain(text(t("signer.far_index", { n: 2, index: "149", window: "100" })));
  });

  it("warns of another network and lists delays", () => {
    const d = decoded({ network_matches: false, lock_time: 1_800_000_000 });
    d.inputs[0] = { ...d.inputs[0]!, sequence: 6 };
    const out = text(render(createElement(SignerReview, { decoded: d, network: null })));
    expect(out).toContain(t("transfer.this_payment_is_for_another_network"));
    expect(out).toContain(t("signer.delays"));
    expect(out).toContain(t("signer.relative_lock_blocks", { n: 1, blocks: "6" }));
  });
});

describe("when the Sign button is offered", () => {
  const controls = (d: Decoded, over: { locked?: boolean; override?: boolean } = {}) =>
    render(
      createElement(SignControls, {
        review: signerReview(d),
        locked: over.locked ?? false,
        override: over.override ?? false,
        onOverride: () => undefined,
        busy: false,
        error: null,
        onUnlocked: () => undefined,
        onSign: () => undefined,
      }),
    );
  const button = (html: string, label: string) => html.match(new RegExp(`<button[^>]*>${label}</button>`))?.[0];

  it("no refusal: the ordinary button, enabled, with no fee tick", () => {
    const html = controls(decoded());
    const b = button(html, t("signer.sign"));
    expect(b).toBeDefined();
    expect(b).not.toContain("disabled");
    expect(html).not.toContain(t("signer.override_fee"));
    expect(html).not.toContain(t("signer.sign_with_this_fee"));
  });

  it("a refusal no override lifts: no button and no tick at all, locked or not", () => {
    const forged = decoded({ refusal: { reason: "false_change", overridable: false, output: 1 } });
    for (const locked of [false, true]) {
      const html = controls(forged, { locked });
      expect(html).not.toContain("<button");
      expect(html).not.toContain(t("signer.override_fee"));
    }
  });

  it("a fee over the limits: the tick, and a separate secondary button disabled until it is ticked", () => {
    const costly = decoded({ refusal: { reason: "fee_rate_above_limit", overridable: true, fee_rate: 5000 } });
    const unticked = controls(costly);
    expect(unticked).toContain(t("signer.override_fee"));
    expect(button(unticked, t("signer.sign"))).toBeUndefined();
    const off = button(unticked, t("signer.sign_with_this_fee"));
    expect(off).toContain('disabled=""');
    expect(off).toContain("button-secondary");
    const ticked = controls(costly, { override: true });
    expect(button(ticked, t("signer.sign_with_this_fee"))).not.toContain("disabled");
    // Locked, the unlock's button carries the same words and is disabled until the tick.
    expect(button(controls(costly, { locked: true }), t("signer.sign_with_this_fee"))).toContain('disabled=""');
    expect(button(controls(costly, { locked: true, override: true }), t("signer.sign_with_this_fee"))).not.toContain("disabled");
  });
});

describe("the mode change", () => {
  it("shows nothing outside the Android app", () => {
    expect(render(createElement(ModeChange, { to: "signer" }))).toBe("");
    expect(render(createElement(SignerModeSettings))).toBe("");
  });

  it("to an offline signer says what the mode does and does not do, and waits for the confirmation", () => {
    const html = render(createElement(ModeChange, { to: "signer" }), "online");
    const out = text(html);
    for (const k of [
      "signer.to_signer_no_network",
      "signer.to_signer_computer",
      "signer.to_signer_internet_permission",
      "signer.to_signer_flight_mode",
      "signer.confirm_to_signer",
    ] as const) {
      expect(out).toContain(text(t(k)));
    }
    expect(html).toMatch(/<input type="checkbox"[^>]*\/>/);
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*>[^<]*<\/button>/);
  });

  it("back online is warned: the keys end up on a phone that connects", () => {
    const out = text(render(createElement(ModeChange, { to: "online" }), "signer"));
    expect(out).toContain(text(t("signer.to_online_warning")));
    expect(out).toContain(text(t("signer.confirm_to_online")));
  });

  it("back online with a wallet asks for its password, and the button waits for it", () => {
    const html = render(createElement(ModeChange, { to: "online", needsPassword: true }), "signer");
    expect(html).toMatch(/<input[^>]*type="password"/);
    expect(text(html)).toContain(text(t("signer.mode_password_hint")));
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*>[^<]*<\/button>/);
    // Without a wallet (the signer's first screen), none is asked.
    expect(render(createElement(ModeChange, { to: "online" }), "signer")).not.toContain('type="password"');
  });

  it("to an offline signer with a wallet asks for its password too, says why, and the button waits for it", () => {
    const html = render(createElement(ModeChange, { to: "signer", needsPassword: true }), "online");
    expect(html).toMatch(/<input[^>]*type="password"/);
    expect(text(html)).toContain(text(t("signer.mode_password_hint_to_signer")));
    expect(text(html)).not.toContain(text(t("signer.mode_password_hint")));
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*>[^<]*<\/button>/);
    // Without a wallet (the setup before one is made), none is asked.
    expect(render(createElement(ModeChange, { to: "signer" }), "online")).not.toContain('type="password"');
  });

  it("Settings shows the mode now and offers the other one", () => {
    const signer = text(render(createElement(SignerModeSettings), "signer"));
    expect(signer).toContain(t("signer.mode_signer"));
    expect(signer).toContain(t("signer.make_this_phone_online"));
    const online = text(render(createElement(SignerModeSettings), "online"));
    expect(online).toContain(t("signer.mode_online"));
    expect(online).toContain(t("signer.make_this_phone_an_offline_signer"));
  });
});

describe("Settings' connection in the offline signer", () => {
  it("says there is none and that the app makes no connection", () => {
    const out = text(render(createElement(SignerConnection)));
    expect(out).toContain(t("network.connection"));
    expect(out).toContain(t("network.not_running"));
    expect(out).toContain(text(t("signer.to_signer_no_network")));
  });
});

describe("a watch-only wallet's way to the phone (Send)", () => {
  it("is a link to Transfer only when the review lets the payment go, a disabled button otherwise", () => {
    const go = render(createElement(ShowToPhone, { mayGo: true, pslt: "cHNsdA==" }));
    expect(go).toMatch(/<a [^>]*href="\/transfer"/);
    const wait = render(createElement(ShowToPhone, { mayGo: false, pslt: "cHNsdA==" }));
    expect(wait).not.toContain("<a ");
    expect(wait).toMatch(/<button[^>]*disabled=""[^>]*aria-disabled="true"/);
    expect(text(wait)).toContain(t("send.show_it_to_your_phone"));
  });
});

describe("the export's comparison", () => {
  it("lists the network, the keys, both ranges and the first receive address on both screens alike", () => {
    const out = text(
      render(
        createElement(WatchSummaryLedger, {
          summary: { network: "regtest", keys: 300, receive: { count: 150, from: 0, to: 149, contiguous: true }, change: { count: 150, from: 0, to: 149, contiguous: true }, first_address: PAID },
        }),
      ),
    );
    expect(out).toContain(t("signer.index_range", { from: "0", to: "149" }));
    expect(out.replace(/\s/g, "")).toContain(PAID);
    expect(out).toContain("300");
  });
});
