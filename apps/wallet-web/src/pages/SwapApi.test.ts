import { NBSP } from "@ltr/ui-kit";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, Code } from "../api";
import { en } from "../i18n/en";
import { SessionProvider } from "../session";
import { SwapCard } from "./SwapCard";
import { RestoreSwaps } from "./SwapList";
import {
  type AttentionCode,
  attentionText,
  bestFirst,
  bitcoinUri,
  bumpText,
  checkAmount,
  checkBtcAddress,
  chosenQuote,
  clock,
  confirmationsText,
  DOWNLOAD_URL,
  durationParts,
  durationText,
  flipped,
  getAssetOf,
  groupedCoins,
  headline,
  isBrowserBuild,
  needsUnlock,
  type LtrBump,
  type Next,
  nextText,
  outsideLimits,
  payAssetOf,
  type Quote,
  quoteErrorText,
  quoteExpired,
  rateParts,
  rateUnits,
  reasonText,
  secondsLeft,
  stateLamp,
  type SwapState,
  timeMore,
  track,
  type UnavailableReason,
  checkEthAddress,
  directionOf,
  isEvm,
  maxDecimals,
  pairOf,
  refundAfterHours,
} from "./SwapApi";

afterEach(() => {
  vi.unstubAllEnvs();
});

function quote(name: string, getUnits: number, over: Partial<Quote> = {}): Quote {
  return {
    maker: { name, url: `https://${name.toLowerCase()}.example`, source: "list" },
    quote: { bytes: "00", signature: "00" },
    pay_asset: "LTR",
    get_asset: "BTC",
    pay: "800",
    pay_units: 80_000_000_000,
    pay_fee: "0.0000542",
    pay_fee_units: 5_420,
    maker_locks: "0.00192933",
    maker_locks_units: 192_933,
    get_fee: "0.0000124",
    get_fee_units: 1_240,
    get: "0",
    get_units: getUnits,
    rate: "414650",
    rate_units: 41_465_000_000_000,
    effective_rate: "417334",
    effective_rate_units: 41_733_400_000_000,
    expires: 0,
    expires_in: 41,
    min: "10",
    min_units: 1_000_000_000,
    max: "5000",
    max_units: 500_000_000_000,
    ...over,
  };
}

describe("countdowns", () => {
  it("shows minutes and seconds as a clock, hours when there are some", () => {
    expect(clock(41)).toBe("0:41");
    expect(clock(178)).toBe("2:58");
    expect(clock(60)).toBe("1:00");
    expect(clock(3725)).toBe("1:02:05");
    expect(clock(0)).toBe("0:00");
    expect(clock(-3)).toBe("0:00");
  });

  it("counts down from the seconds the service gave, never below zero", () => {
    expect(secondsLeft(41, 1_000, 1_000)).toBe(41);
    expect(secondsLeft(41, 1_000, 1_500)).toBe(41);
    expect(secondsLeft(41, 1_000, 2_000)).toBe(40);
    expect(secondsLeft(41, 1_000, 42_000)).toBe(0);
    expect(secondsLeft(41, 0, 600_000)).toBe(0);
  });

  it("says a span in its two largest units", () => {
    expect(durationParts(23 * 3600 + 14 * 60 + 30)).toEqual([
      { value: 23, unit: "h" },
      { value: 14, unit: "min" },
    ]);
    expect(durationText(23 * 3600 + 14 * 60 + 30)).toBe("23 h 14 min");
    expect(durationText(9 * 60 + 5)).toBe("9 min 5 s");
    expect(durationText(40)).toBe("40 s");
    expect(durationText(-1)).toBe("0 s");
  });

  it("says how long the missing confirmations take on each chain", () => {
    expect(timeMore({ chain: "bitcoin", txid: "a", confirmations: 1, needed: 2 })).toBe("about 10 minutes more");
    expect(timeMore({ chain: "lataris", txid: "a", confirmations: 9, needed: 10 })).toBe("about a minute more");
    expect(timeMore({ chain: "lataris", txid: "a", confirmations: 4, needed: 10 })).toBe("about 6 minutes more");
    expect(timeMore({ chain: "bitcoin", txid: "a", confirmations: 2, needed: 2 })).toBeNull();
  });
});

describe("rates and amounts", () => {
  it("works out LTR per 1 BTC from the two amounts, exactly", () => {
    expect(rateUnits(82_930_000_000, 200_000)).toBe(41_465_000_000_000);
    expect(rateUnits(80_000_000_000, 192_933)).toBe(41_465_171_847_222);
    expect(rateUnits(1, 0)).toBe(0);
  });

  it("shows a rate in whole LTR from 100 LTR up, rounded to the nearest", () => {
    expect(rateParts(41_465_000_000_000)).toMatchObject({ whole: ["414", "650"], fraction: [] });
    expect(rateParts(41_465_049_999_999)).toMatchObject({ whole: ["414", "650"], fraction: [] });
    expect(rateParts(41_465_050_000_000)).toMatchObject({ whole: ["414", "651"], fraction: [] });
    expect(rateParts(12_345_678)).toMatchObject({ whole: ["0"], fraction: ["123", "456", "78"] });
  });

  it("writes a computed amount with its decimals in groups", () => {
    expect(groupedCoins(191_693)).toBe(`0.001${NBSP}916${NBSP}93`);
    expect(groupedCoins(102_688_200_000)).toBe(`1${NBSP}026.882${NBSP}000${NBSP}00`);
  });

  it("puts the most you get first, keeping the service's order among equals", () => {
    const list = bestFirst([quote("Kestrel", 190_652), quote("Halden", 191_693), quote("Testnet", 191_438), quote("Twin", 191_438)]);
    expect(list.map((q) => q.maker.name)).toEqual(["Halden", "Testnet", "Twin", "Kestrel"]);
  });

  it("keeps the chosen quote by its maker, else the best", () => {
    const list = bestFirst([quote("Halden", 191_693), quote("Kestrel", 190_652)]);
    expect(chosenQuote(list, "https://kestrel.example")?.maker.name).toBe("Kestrel");
    expect(chosenQuote(list, "https://gone.example")?.maker.name).toBe("Halden");
    expect(chosenQuote(list, null)?.maker.name).toBe("Halden");
    expect(chosenQuote([], null)).toBeUndefined();
  });

  it("checks the amount typed against the balance", () => {
    expect(checkAmount("800", 102_688_200_000)).toEqual({ ok: true, units: 80_000_000_000, text: "800" });
    expect(checkAmount("2000", 102_688_200_000)).toEqual({ ok: false, error: en["swap.that_is_more_than_you_have"] });
    expect(checkAmount("0.002", null)).toEqual({ ok: true, units: 200_000, text: "0.002" });
    expect(checkAmount("1,5", null).ok).toBe(false);
    expect(checkAmount("0.000000001", null).ok).toBe(false);
  });

  it("knows the maker's limits", () => {
    const q = quote("Halden", 191_693);
    expect(outsideLimits(q, 80_000_000_000)).toBe(false);
    expect(outsideLimits(q, 999_999_999)).toBe(true);
    expect(outsideLimits(q, 500_000_000_001)).toBe(true);
  });

  it("makes a bitcoin: link for the deposit", () => {
    expect(bitcoinUri("tb1qqd0tj9r0egjcpkekj8ky0ghatzesu6wy05cgyd", "0.002")).toBe(
      "bitcoin:tb1qqd0tj9r0egjcpkekj8ky0ghatzesu6wy05cgyd?amount=0.002",
    );
  });

  it("flips the direction and its assets", () => {
    expect(flipped("sell_ltr_for_btc")).toBe("sell_btc_for_ltr");
    expect(flipped("sell_btc_for_ltr")).toBe("sell_ltr_for_btc");
    expect([payAssetOf("sell_ltr_for_btc"), getAssetOf("sell_ltr_for_btc")]).toEqual(["LTR", "BTC"]);
    expect([payAssetOf("sell_btc_for_ltr"), getAssetOf("sell_btc_for_ltr")]).toEqual(["BTC", "LTR"]);
  });
});

describe("the Bitcoin address the claim pays", () => {
  it("takes a segwit address of the network (BIP 173 and BIP 350 vectors, and made ones)", () => {
    expect(checkBtcAddress("tb1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3q0sl5k7", "tb").ok).toBe(true);
    expect(checkBtcAddress("BC1QW508D6QEJXTDG4Y5R3ZARVARY0C5XW7KV8F3T4", "bc")).toEqual({
      ok: true,
      address: "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
    });
    expect(checkBtcAddress("bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0", "bc").ok).toBe(true);
    expect(checkBtcAddress("tb1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2mkd5j9", "tb").ok).toBe(true);
    expect(checkBtcAddress(" tb1pqu78rfkmzpzh4tlyr98g8w8dyftces0k9dsftjhlx35ea5cg84eqatu62d ", "tb").ok).toBe(true);
    expect(checkBtcAddress("bcrt1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2el5e9v", "bcrt").ok).toBe(true);
  });

  it("refuses another network's address, naming the prefix to use", () => {
    const wrong = { ok: false, error: "Use a Bitcoin address that starts with tb1." };
    expect(checkBtcAddress("bc1qpvc9275lcn5suv6c0k3v0mq3xedcpfw23sk8fk", "tb")).toEqual(wrong);
    expect(checkBtcAddress("bcrt1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2el5e9v", "tb")).toEqual(wrong);
    expect(checkBtcAddress("mipcBbFg9gMiCh81Kj8tqqdgoZub1ZJRfn", "tb")).toEqual(wrong);
    expect(checkBtcAddress("bcrt1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2el5e9v", "bc").ok).toBe(false);
  });

  it("refuses a typing mistake, mixed case, the wrong checksum kind and an empty field", () => {
    const invalid = { ok: false, error: en["swap.that_is_not_a_bitcoin_address"] };
    expect(checkBtcAddress("tb1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2mkd5j8", "tb")).toEqual(invalid);
    expect(checkBtcAddress("tb1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2mkd5jb", "tb")).toEqual(invalid);
    expect(checkBtcAddress("tb1qpvc9275lcn5suv6c0k3v0mQ3xedcpfw2mkd5j9", "tb")).toEqual(invalid);
    // Version 0 with a bech32m checksum, and BIP 350's "bech32m instead of bech32" vector.
    expect(checkBtcAddress("tb1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2w2ach8", "tb")).toEqual(invalid);
    expect(checkBtcAddress("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kemeawh", "bc")).toEqual(invalid);
    expect(checkBtcAddress("tb1q", "tb")).toEqual(invalid);
    expect(checkBtcAddress("   ", "tb")).toEqual({ ok: false, error: en["swap.enter_the_bitcoin_address"] });
  });
});

describe("errors", () => {
  it("tells an unlock and an expired quote apart from other failures", () => {
    expect(needsUnlock(new ApiError(200, "wallet is locked", Code.UNLOCK_NEEDED))).toBe(true);
    expect(needsUnlock(new ApiError(200, "the quote has expired", -8))).toBe(false);
    expect(quoteExpired(new ApiError(200, "the quote has expired", -8))).toBe(true);
    expect(quoteExpired(new Error("the quote has expired"))).toBe(false);
  });

  it("says a stale chain tip in plain words, and any other refusal as the maker gave it", () => {
    expect(quoteErrorText("refused: network tip is stale")).toBe(en["swap.refused_a_network_has_had_no_new_block"]);
    expect(quoteErrorText("amount below the minimum")).toBe("amount below the minimum");
  });
});

const STATES: SwapState[] = ["accepted", "locked", "claiming", "done", "refund_pending", "refunding", "refunded", "lost", "abandoned"];
const NEXTS: Next[] = ["send_deposit", "fund", "wait_maker_lock", "wait_confirmations", "claim", "wait_claim", "wait_refund_time", "wait_refund", "unlock", "send_on", "withdraw", "none"];
const CODES: AttentionCode[] = [
  "sources_disagree",
  "tip_stale",
  "waiting_for_deposit",
  "maker_late",
  "not_sent",
  "lock_spent",
  "unlock_needed",
  "clock_off",
  "refund_stuck",
  "unattached_funds",
  "fees_high",
  "lock_too_small",
  "owed",
  "fee_capped",
  "other",
];
const maker = { name: "Halden", url: "https://halden.example", source: "added" as const };

describe("the words for each state", () => {
  it("gives every state a lamp and a word", () => {
    const words = STATES.map((state) => stateLamp({ state, step: 2, attention: [] }));
    expect(words.map((w) => w.text)).toEqual([
      "In progress · step 2 of 3",
      "In progress · step 2 of 3",
      "In progress · step 2 of 3",
      "Done",
      "Refund pending",
      "Refunding",
      "Refunded",
      "Lost",
      "Stopped",
    ]);
    expect(words.map((w) => w.kind)).toEqual(["pending", "pending", "pending", "done", "pending", "pending", "done", "failed", "failed"]);
  });

  it("says a swap that needs attention so, unless it is over", () => {
    const attention = [{ code: "tip_stale" as const, detail: "" }];
    expect(stateLamp({ state: "locked", step: 2, attention }).text).toBe("Needs attention");
    expect(stateLamp({ state: "done", step: 3, attention }).text).toBe("Done");
    expect(stateLamp({ state: "refunded", step: 2, attention }).text).toBe("Refunded");
  });

  it("says the next action for every value of next, and nothing for none", () => {
    const texts = NEXTS.map((next) => nextText({ next, maker, direction: "sell_btc_for_ltr" }));
    expect(texts.at(-1)).toBe("");
    const said = texts.slice(0, -1);
    expect(said.every((s) => s.length > 0)).toBe(true);
    expect(new Set(said).size).toBe(said.length);
    expect(nextText({ next: "wait_maker_lock", maker, direction: "sell_btc_for_ltr" })).toBe("Halden locks the coins next.");
  });

  it("has words for every attention code", () => {
    const texts = CODES.map((c) => attentionText(c, "Halden"));
    expect(texts.every((s) => s.length > 0)).toBe(true);
    expect(new Set(texts).size).toBe(texts.length);
    expect(attentionText("maker_late", "Halden")).toContain("Halden");
  });

  it("has a reason for every way swaps can be unavailable", () => {
    const reasons: (UnavailableReason | null)[] = ["not_active", "no_bitcoin_sources", "no_wallet", "watch_only", null];
    const texts = reasons.map(reasonText);
    expect(new Set(texts).size).toBe(texts.length);
  });

  it("names a swap by what it pays and gets", () => {
    expect(headline({ direction: "sell_ltr_for_btc", pay_units: 80_000_000_000 })).toBe("800 LTR for Bitcoin");
    expect(headline({ direction: "sell_btc_for_ltr", pay_units: 200_000 })).toBe("0.002 BTC for LTR");
    expect(headline({ direction: "sell_ltr_for_btc", pay_units: 123_456_700_000_000 })).toBe(`1${NBSP}234${NBSP}567 LTR for Bitcoin`);
  });

  it("says confirmations as a count once there are enough, else against what is needed", () => {
    expect(confirmationsText({ chain: "lataris", txid: "a", confirmations: 46, needed: 10 })).toBe("46 confirmations");
    expect(confirmationsText({ chain: "bitcoin", txid: "a", confirmations: 1, needed: 1 })).toBe("1 confirmation");
    expect(confirmationsText({ chain: "bitcoin", txid: "a", confirmations: 1, needed: 2 })).toBe("1 of 2 confirmations on Bitcoin");
  });
});

describe("the track", () => {
  const leg = { chain: "bitcoin" as const, txid: "ab", confirmations: 2, needed: 2 };
  const phases = (state: SwapState, step: 1 | 2 | 3, makerLock: typeof leg | null = null) =>
    track({ state, step, maker_lock: makerLock }).map((s) => `${s.kind}:${s.phase}`);

  it("marks the steps done, under way and to come", () => {
    expect(phases("accepted", 1)).toEqual(["lock:now", "maker:next", "claim:next"]);
    expect(phases("locked", 2)).toEqual(["lock:done", "maker:now", "claim:next"]);
    expect(phases("claiming", 3, leg)).toEqual(["lock:done", "maker:done", "claim:now"]);
    expect(phases("done", 3, leg)).toEqual(["lock:done", "maker:done", "claim:done"]);
    expect(phases("abandoned", 1)).toEqual(["lock:next", "maker:next", "claim:next"]);
    expect(phases("lost", 3)).toEqual(["lock:done", "maker:done", "claim:next"]);
  });

  it("replaces what had not happened with the refund", () => {
    expect(phases("refund_pending", 2)).toEqual(["lock:done", "refund:now"]);
    expect(phases("refunding", 2)).toEqual(["lock:done", "refund:now"]);
    expect(phases("refunded", 3, leg)).toEqual(["lock:done", "maker:done", "refund:done"]);
  });
});

describe("the browser wallet", () => {
  it("is told apart by the build's backend variable", () => {
    vi.stubEnv("VITE_WALLET_BACKEND", "browser");
    expect(isBrowserBuild()).toBe(true);
    vi.stubEnv("VITE_WALLET_BACKEND", "walletd");
    expect(isBrowserBuild()).toBe(false);
  });

  it("gets a Swap card that sends it to the app; the app's card opens a new swap where swaps run", () => {
    const render = (available?: boolean, network = "regtest", open = true) => {
      const client = new QueryClient();
      if (available !== undefined) client.setQueryData(["swapinfo"], { available, network, pairs: [{ id: "btc", available: open, reason: open ? null : "not_active" }] });
      return renderToStaticMarkup(
        createElement(QueryClientProvider, { client }, createElement(MemoryRouter, null, createElement(SwapCard))),
      );
    };
    vi.stubEnv("VITE_WALLET_BACKEND", "browser");
    const browser = render();
    // Both apps that run swaps are named, and the button leads to their download page.
    expect(browser).toContain(en["dashboard.swaps_run_in_the_lataris_desktop_and_android_apps"]);
    expect(en["dashboard.swaps_run_in_the_lataris_desktop_and_android_apps"]).toMatch(/desktop and Android apps/);
    expect(browser).toContain(en["swap.get_the_lataris_app"]);
    expect(browser).toContain(`href="${DOWNLOAD_URL}"`);
    expect(browser).toContain('target="_blank"');
    expect(browser).not.toContain('href="/swap"');
    vi.stubEnv("VITE_WALLET_BACKEND", "");
    const app = render(true);
    expect(app).toContain('href="/swap"');
    expect(app).toContain(en["swap.new_swap"]);
    expect(app).not.toContain(DOWNLOAD_URL);
    // On the main network every pair is closed: the card says so and leads to the swaps already started, not to a new one.
    const closed = render(true, "main", false);
    expect(closed).toContain(en["swap.swaps_are_closed_on_the_main_network"]);
    expect(closed).toContain('href="/swaps"');
    expect(closed).not.toContain('href="/swap"');
    // Where the service runs no swaps (or has not answered), the app shows no card.
    expect(render(false)).toBe("");
    expect(render()).toBe("");
  });
});

describe("a wallet restored from its words", () => {
  it("says beside its swaps that they were not all looked for yet", () => {
    const render = (restore_note: string | null) => {
      const client = new QueryClient();
      client.setQueryData(["swapinfo"], { available: true, network: "regtest", pairs: [], restore_note });
      return renderToStaticMarkup(
        createElement(QueryClientProvider, { client }, createElement(MemoryRouter, null, createElement(SessionProvider, null, createElement(RestoreSwaps)))),
      );
    };
    expect(render("one may be missing here")).toContain("one may be missing here");
    expect(render(null)).not.toContain("attention-detail");
  });
});

describe("the Ethereum pairs", () => {
  it("name their sides, flip and keep their pair", () => {
    expect(payAssetOf("sell_ltr_for_eth")).toBe("LTR");
    expect(getAssetOf("sell_ltr_for_eth")).toBe("ETH");
    expect(payAssetOf("sell_usdc_for_ltr")).toBe("USDC");
    expect(getAssetOf("sell_usdc_for_ltr")).toBe("LTR");
    expect(flipped("sell_ltr_for_usdc")).toBe("sell_usdc_for_ltr");
    expect(flipped("sell_btc_for_ltr")).toBe("sell_ltr_for_btc");
    expect(directionOf("eth", true)).toBe("sell_ltr_for_eth");
    expect(directionOf("usdc", false)).toBe("sell_usdc_for_ltr");
    expect(pairOf("sell_eth_for_ltr")).toBe("eth");
    expect(isEvm("sell_ltr_for_btc")).toBe(false);
    expect(isEvm("sell_ltr_for_usdc")).toBe(true);
    expect(refundAfterHours("sell_eth_for_ltr")).toBe(7);
    expect(refundAfterHours("sell_btc_for_ltr")).toBe(12);
    expect(maxDecimals("USDC")).toBe(6);
    expect(maxDecimals("ETH")).toBe(8);
  });

  it("take USDC with at most 6 decimals", () => {
    expect(checkAmount("5.123456", null, 6).ok).toBe(true);
    expect(checkAmount("5.1234567", null, 6).ok).toBe(false);
    expect(checkAmount("0.12345678", null).ok).toBe(true);
  });

  it("check the Ethereum address's shape", () => {
    expect(checkEthAddress(" 0x5FbDB2315678afecb367f032d93F642f64180aa3 ")).toEqual({ ok: true, address: "0x5FbDB2315678afecb367f032d93F642f64180aa3", checksummed: true });
    // Typed in one case: no checksum to check, so the checksum form comes back to be shown.
    expect(checkEthAddress("0x5fbdb2315678afecb367f032d93f642f64180aa3")).toEqual({ ok: true, address: "0x5FbDB2315678afecb367f032d93F642f64180aa3", checksummed: false });
    // Mixed case with a wrong letter: refused.
    expect(checkEthAddress("0x5FbDB2315678afecb367f032d93F642f64180aA3").ok).toBe(false);
    expect(checkEthAddress("").ok).toBe(false);
    expect(checkEthAddress("0x5FbDB2315678afecb367f032d93F642f64180aa").ok).toBe(false);
    expect(checkEthAddress("5FbDB2315678afecb367f032d93F642f64180aa3a").ok).toBe(false);
    expect(checkEthAddress(`0x${"0".repeat(40)}`).ok).toBe(false);
  });

  it("say what to send to the swap address", () => {
    expect(nextText({ next: "send_deposit", maker, direction: "sell_ltr_for_eth" })).toContain("gas");
    expect(nextText({ next: "send_deposit", maker, direction: "sell_usdc_for_ltr" })).toContain("coins");
    expect(nextText({ next: "send_deposit", maker, direction: "sell_btc_for_ltr" })).toContain("Bitcoin");
    expect(headline({ direction: "sell_ltr_for_eth", pay_units: 100_000_000 })).toBe("1 LTR for ETH");
  });
});

describe("the fee bumps of the Lataris side", () => {
  const bump = (kind: LtrBump["kind"], action: LtrBump["action"], fee: number, fromWallet = 0): LtrBump => ({
    time: 1_800_000_000,
    kind,
    action,
    txid: "ab".repeat(32),
    replaces: null,
    fee_units: fee,
    fee_before_units: 1_600,
    from_wallet_units: fromWallet,
  });

  it("says in its own words what each one did", () => {
    const texts = [
      bump("lock", "rebroadcast", 0),
      bump("claim", "rebroadcast", 0),
      bump("refund", "rebroadcast", 0),
      bump("claim", "replaced", 3_200),
      bump("refund", "replaced", 3_200),
      bump("lock", "child", 4_800, 2_400),
      bump("refund", "at_cap", 160_000),
    ].map(bumpText);
    expect(texts.every((s) => s.length > 0)).toBe(true);
    expect(new Set(texts).size).toBe(texts.length);
  });

  it("names the fee of a replacement and what a child took from the balance", () => {
    expect(bumpText(bump("claim", "replaced", 3_200_000))).toBe("Your claim was replaced with one paying a higher fee: 0.032 LTR");
    expect(bumpText(bump("lock", "child", 4_800_000, 2_400_000))).toBe("A fee-paying payment sped up your lock: 0.024 LTR from your balance");
    expect(bumpText(bump("refund", "at_cap", 160_000))).toBe("The fee reached the most the wallet pays: 0.0016 LTR");
    expect(en["swap.fees_raised"]).toBe("Fees raised");
  });
});
