// The confirmation of the amount of a swap found through the recovery words: when the question is shown, what is
// sent to `confirmswap`, a changed amount, an older service, and the texts in every language. Rendered to markup
// (no browser).
import { NBSP } from "@ltr/ui-kit";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, Code } from "../api";
import { en } from "../i18n/en";
import { catalogues, LANGUAGE_CODES, loadLanguage, setLanguage } from "../i18n/t";
import { attentionText, exactAmount, nextText, stateLamp, type SwapStatus, swaps } from "./SwapApi";
import { ConfirmAmount, ConfirmButton, ConfirmFailure, ConfirmPanel, confirmView, type ConfirmView } from "./SwapConfirm";

afterEach(() => {
  vi.unstubAllGlobals();
  setLanguage("en");
});

/** The part of a swap the confirmation reads. */
function swap(over: Partial<SwapStatus> = {}): SwapStatus {
  return {
    id: "abc",
    direction: "sell_btc_for_ltr",
    state: "locked",
    step: 2,
    next: "confirm_amount",
    attention: [],
    can_confirm: true,
    keys_in_memory: true,
    pay: "0.00100000",
    pay_asset: "BTC",
    get: "410.00000000",
    get_asset: "LTR",
    refund_at: 2_000_000_000,
    ...over,
  } as SwapStatus;
}

const text = (html: string) =>
  html
    .replace(/<[^>]*>/g, " ")
    .replace(/&#x27;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ");
const flat = (html: string) => html.replace(/<[^>]*>/g, "").replace(/\s|&nbsp;|\u00a0/g, "");

const render = (node: ReactElement) =>
  renderToStaticMarkup(createElement(QueryClientProvider, { client: new QueryClient() }, createElement(MemoryRouter, null, node)));
const screen = (s: SwapStatus) => render(createElement(ConfirmAmount, { s }));
const panel = (s: SwapStatus, view: Exclude<ConfirmView, "hidden">, error: unknown = null) =>
  render(createElement(ConfirmPanel, { s, view, pending: false, error, from: "/swaps/abc", onConfirm: () => {}, onSeeNew: () => {} }));

describe("the confirmation of a restored swap's amount", () => {
  it("is shown only while the service asks", () => {
    const html = screen(swap());
    expect(flat(html)).toContain("410LTR");
    expect(text(html)).toContain(en["swap.found_in_the_makers_lock"]);
    expect(text(html)).toContain("Is 410");
    expect(text(html)).toContain("nothing is revealed");
    expect(text(html)).toContain("0.001");
    expect(html).toContain("<button");
    expect(html).not.toContain("autofocus");
    expect(screen(swap({ can_confirm: false }))).toBe("");
  });

  it("shows nothing new for an older service without the field", () => {
    const old = swap({ can_confirm: undefined, next: "claim" });
    expect(screen(old)).toBe("");
    expect(stateLamp(old).text).toBe("In progress · step 2 of 3");
  });

  it("marks a swap that waits for it as one that needs the person", () => {
    expect(stateLamp(swap())).toMatchObject({ tone: "warn", text: en["swap.needs_attention"] });
  });

  it("passes the amount on exactly as the service wrote it", () => {
    for (const get of ["410.00000000", "0.123456789012345678"]) {
      const onConfirm = vi.fn();
      const button = ConfirmButton({ s: swap({ get, get_asset: "ETH" }), pending: false, onConfirm });
      (button.props as { onClick: () => void }).onClick();
      expect(onConfirm).toHaveBeenCalledWith(get);
    }
    // Every digit is shown too: an ETH amount is not rounded to eight decimals.
    expect(exactAmount("0.123456789012345678", "ETH")).toBe(`0.123456789012345678${NBSP}ETH`);
    expect(flat(panel(swap({ get: "0.123456789012345678", get_asset: "ETH" }), "ask"))).toContain("0.123456789012345678ETH");
  });

  it("calls confirmswap with that string", async () => {
    const fetch = vi.fn(async (_path: string, _init?: RequestInit) => new Response(JSON.stringify({ result: { confirmed: "410.00000000" } }), { headers: { "content-type": "application/json" } }));
    vi.stubGlobal("fetch", fetch);
    await swaps.confirm("abc", "410.00000000");
    const body = JSON.parse(String(fetch.mock.calls[0]?.[1]?.body)) as { method: string; params: unknown };
    expect(body.method).toBe("confirmswap");
    expect(body.params).toEqual({ id: "abc", amount: "410.00000000" });
  });

  it("shows a changed amount again instead of confirming it", () => {
    expect(confirmView(swap(), null, null)).toBe("ask");
    expect(confirmView(swap(), "410.00000000", null)).toBe("ask");
    expect(confirmView(swap({ get: "4.00000000" }), "410.00000000", null)).toBe("changed");
    // Confirmed, then another amount is found: the service asks again.
    expect(confirmView(swap({ get: "4.00000000" }), "410.00000000", "410.00000000")).toBe("changed");
    const html = panel(swap({ get: "4.00000000" }), "changed");
    expect(flat(html)).toContain("4LTR");
    expect(text(html)).toContain(en["swap.confirm_amount_changed"]);
    expect(text(html)).toContain(en["swap.confirm_show_new"]);
    expect(text(html)).not.toContain("Yes, claim");
  });

  it("shows the result once confirmed, also before the status is read again", () => {
    expect(confirmView(swap(), "410.00000000", "410.00000000")).toBe("done");
    expect(confirmView(swap({ can_confirm: false }), "410.00000000", "410.00000000")).toBe("done");
    expect(text(panel(swap(), "done"))).toContain(en["swap.confirm_done"]);
    expect(panel(swap(), "done")).not.toContain("<button");
  });

  it("asks for the unlock first, and says when it is under way", () => {
    const locked = panel(swap({ keys_in_memory: false }), "ask");
    expect(text(locked)).toContain(en["swap.unlock_the_wallet_first"]);
    expect(locked).toContain('href="/unlock"');
    expect(locked).not.toContain("<button");
    const busy = renderToStaticMarkup(ConfirmButton({ s: swap(), pending: true, onConfirm: () => {} }));
    expect(busy).toContain(en["swap.confirming"]);
    expect(busy).toContain("disabled");
  });

  it("words its failures", () => {
    const failure = (e: unknown) => text(render(createElement(ConfirmFailure, { error: e, from: "/swaps/abc" })));
    expect(failure(new ApiError(200, "unlock", Code.UNLOCK_NEEDED))).toContain(en["swap.unlock_the_wallet_first"]);
    const changed = new ApiError(200, "this is not the amount found in the maker's lock: look at the swap again", -4, { reason: "swap_refused" });
    expect(failure(changed)).toContain(en["swap.confirm_amount_changed"]);
  });

  it("has its next and attention texts in every language", async () => {
    await Promise.all(LANGUAGE_CODES.map(loadLanguage));
    for (const code of LANGUAGE_CODES) {
      setLanguage(code);
      const c = catalogues[code] as Record<string, string>;
      const next = nextText(swap({ maker: { name: "Halden", url: "", source: "list" } }));
      expect(next, code).toBe(c["swap.next_confirm_the_amount"]);
      expect(attentionText("confirm_amount", "Halden"), code).toBe(c["swap.attention_confirm_amount"]);
      if (code !== "en") expect(next, code).not.toBe(en["swap.next_confirm_the_amount"]);
      // The amount stays whole, with its coin, inside the sentence of each language.
      expect(panel(swap(), "ask"), code).toContain("410");
    }
  }, 30_000);
});
