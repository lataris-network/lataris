// Vaults in words (docs/WALLET.md, "Vaults"): the form's checks, the dates that become heights,
// the approximate times, which actions a vault offers, and the calls the page makes.
import { formatNumber } from "@ltr/ui-kit";
import { afterEach, describe, expect, it, vi } from "vitest";
import { en } from "./i18n/en";
import {
  actionsFor,
  approxTime,
  claimText,
  heightForDate,
  spendNotes,
  stateLabel,
  termsOf,
  termsText,
  type Vault,
  type VaultForm,
  vaultRequest,
  type VaultSpend,
  vaults,
  vaultsListed,
  vaultsOffered,
} from "./vaults";

const NOW = Date.UTC(2026, 11, 20, 12, 0, 0) / 1000;

const form = (f: Partial<VaultForm>): VaultForm => ({
  kind: "locked",
  amount: "2.5",
  unlockBy: "height",
  date: "",
  height: "",
  delay: "",
  recoveryKey: "",
  feeRate: "",
  label: "",
  ...f,
});

const vault = (v: Partial<Vault>): Vault => ({
  id: "ab".repeat(32),
  address: "rlt1example",
  kind: "recovery",
  role: "owner",
  label: "",
  index: 0,
  created_height: 100,
  state: "active",
  tip: 120,
  owner_can_spend: true,
  claimable_from: 105,
  all_claimable_from: 105,
  coin_count: 1,
  coins: [],
  sheet_available: true,
  txids: [],
  delay_blocks: 6,
  total: "3",
  total_units: 300_000_000,
  confirmed: "3",
  confirmed_units: 300_000_000,
  pending: "0",
  pending_units: 0,
  claimable_now: "0",
  claimable_now_units: 0,
  ...v,
});

describe("vaults in words", () => {
  afterEach(() => vi.restoreAllMocks());

  it("turns a date into the first height expected after it, and refuses today or earlier", () => {
    // 36 hours ahead at one block a minute: 2 160 blocks past the tip.
    expect(heightForDate("2026-12-22", 1_000, 60, NOW)).toBe(1_000 + 2_160);
    expect(heightForDate("2026-12-20", 1_000, 60, NOW)).toBeNull();
    expect(heightForDate("2026-12-19", 1_000, 60, NOW)).toBeNull();
    expect(heightForDate("22/12/2026", 1_000, 60, NOW)).toBeNull();
  });

  it("writes an approximate time for a number of blocks", () => {
    expect(approxTime(1, 60)).toBe("about a minute");
    expect(approxTime(45, 60)).toBe("about 45 minutes");
    expect(approxTime(600, 60)).toBe("about 10 hours");
    expect(approxTime(65_535, 60)).toBe("about 46 days");
  });

  it("checks the form before anything is asked of the wallet", () => {
    expect(vaultRequest(form({ height: "1500" }), 1_000, 60, 65_535)).toEqual({ request: { kind: "locked", amount: "2.5", unlock_height: 1_500 } });
    expect(vaultRequest(form({ height: "900" }), 1_000, 60, 65_535)).toEqual({ error: `That block is already in the chain, which is at block ${formatNumber(1_000)}. Choose a later one.` });
    expect(vaultRequest(form({ height: "soon" }), 1_000, 60, 65_535)).toEqual({ error: en["vaults.the_height_is_a_whole_number"] });
    expect(vaultRequest(form({ unlockBy: "date", date: "2026-12-01" }), 1_000, 60, 65_535, NOW)).toEqual({ error: en["vaults.choose_a_date_after_today"] });
    expect(vaultRequest(form({ unlockBy: "date", date: "2026-12-22" }), 1_000, 60, 65_535, NOW)).toEqual({ request: { kind: "locked", amount: "2.5", unlock_height: 3_160 } });
    expect("error" in vaultRequest(form({ amount: "" }), 1_000, 60, 65_535)).toBe(true);

    const recovery = form({ kind: "recovery", delay: "4320", recoveryKey: " ltrkey1.regtest.0.abc.0123 ", feeRate: "3", label: " Sister " });
    expect(vaultRequest(recovery, 1_000, 60, 65_535)).toEqual({
      request: { kind: "recovery", amount: "2.5", delay_blocks: 4_320, recovery_key: "ltrkey1.regtest.0.abc.0123", fee_rate: 3, label: "Sister" },
    });
    expect(vaultRequest({ ...recovery, delay: "70000" }, 1_000, 60, 65_535)).toEqual({ error: `The wait must be from 1 to ${formatNumber(65_535)} blocks.` });
    expect(vaultRequest({ ...recovery, delay: "0" }, 1_000, 60, 65_535)).toEqual({ error: `The wait must be from 1 to ${formatNumber(65_535)} blocks.` });
    expect(vaultRequest({ ...recovery, recoveryKey: "" }, 1_000, 60, 65_535)).toEqual({ error: en["err.vault_recovery_key_missing"] });
    expect(vaultRequest({ ...recovery, feeRate: "0" }, 1_000, 60, 65_535)).toEqual({ error: en["savings.the_fee_rate_is_a_whole"] });
  });

  it("reads the terms as they are typed, before the rest of the form is filled", () => {
    expect(termsOf(form({ amount: "", height: "1500" }), 1_000, 60, 65_535)).toEqual({ height: 1_500 });
    expect(termsOf(form({ height: "999" }), 1_000, 60, 65_535)).toEqual({});
    expect(termsOf(form({ unlockBy: "date", date: "2026-12-22" }), 1_000, 60, 65_535, NOW)).toEqual({ height: 3_160 });
    expect(termsOf(form({ kind: "recovery", delay: "5" }), 1_000, 60, 65_535)).toEqual({ delay: 5 });
    expect(termsOf(form({ kind: "recovery", delay: "65536" }), 1_000, 60, 65_535)).toEqual({});
  });

  it("offers each wallet only what it can do with a vault now", () => {
    expect(actionsFor(vault({}))).toEqual(["close", "renew"]);
    expect(actionsFor(vault({ role: "watch" }))).toEqual(["close", "renew"]);
    expect(actionsFor(vault({ role: "recovery" }))).toEqual([]);
    expect(actionsFor(vault({ role: "recovery", claimable_now_units: 300_000_000 }))).toEqual(["claim"]);
    expect(actionsFor(vault({ kind: "locked", owner_can_spend: false, unlock_height: 200 }))).toEqual([]);
    expect(actionsFor(vault({ kind: "locked", owner_can_spend: true, unlock_height: 110 }))).toEqual(["close"]);
    expect(actionsFor(vault({ confirmed_units: 0, pending_units: 1 }))).toEqual([]);
  });

  it("states the terms and the next claim with the approximate time", () => {
    expect(termsText(vault({}), 60)).toBe("The recovery key can claim after 6 blocks without movement (about 6 minutes)");
    expect(termsText(vault({ kind: "locked", unlock_height: 100, tip: 120 }), 60)).toBe("Unlocked since block 100");
    expect(termsText(vault({ kind: "locked", unlock_height: 180, tip: 120 }), 60, NOW)).toBe("Locked until block 180, about Dec 20, 2026, 13:00 UTC");
    expect(claimText(vault({ claimable_from: 125 }), 60, NOW)).toBe("The recovery key can claim from block 125, about Dec 20, 2026, 12:05 UTC.");
    expect(claimText(vault({ claimable_now_units: 1 }), 60)).toBeNull();
    expect(claimText(vault({ kind: "locked" }), 60)).toBeNull();
    expect(stateLabel("claimable_by_recovery_key")).toBe(en["vaults.state_claimable_by_recovery_key"]);
  });

  it("says which coins a spend leaves in the vault, and that a renewal did not restart their wait", () => {
    const spend = (s: Partial<VaultSpend>): VaultSpend => ({
      action: "renew",
      vault: "ab".repeat(32),
      coins: 80,
      coins_left: 0,
      coins_uneconomic: 0,
      destination: "rlt1example",
      fee_rate: 2,
      dry_run: true,
      total: "1",
      total_units: 100_000_000,
      fee: "0.0001",
      fee_units: 10_000,
      amount: "0.9999",
      amount_units: 99_990_000,
      ...s,
    });
    const left = (n: number) => ({ text: en["vaults.coins_left"].replace("{n}", formatNumber(n)), warn: false });
    const uneconomic = (n: number) => ({ text: en["vaults.coins_uneconomic"].replace("{n}", formatNumber(n)), warn: false });
    const waitGoesOn = { text: en["vaults.renew_wait_not_restarted"], warn: true };
    expect(spendNotes(spend({}))).toEqual([]);
    expect(spendNotes(spend({ coins_left: 3 }))).toEqual([left(3), waitGoesOn]);
    expect(spendNotes(spend({ coins_uneconomic: 2 }))).toEqual([uneconomic(2), waitGoesOn]);
    expect(spendNotes(spend({ coins_left: 1_200, coins_uneconomic: 2 }))).toEqual([left(1_200), uneconomic(2), waitGoesOn]);
    // A close or a claim restarts nothing: only the counts.
    expect(spendNotes(spend({ action: "close", coins_left: 3, coins_uneconomic: 2 }))).toEqual([left(3), uneconomic(2)]);
    expect(spendNotes(spend({ action: "claim", coins_uneconomic: 1 }))).toEqual([uneconomic(1)]);
  });

  it("asks the service with the documented names, dry runs by default", async () => {
    const calls: { method: string; params: unknown }[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (_url: string, init: RequestInit) => {
        const body = JSON.parse(String(init.body)) as { id: unknown; method: string; params: unknown };
        calls.push({ method: body.method, params: body.params });
        return new Response(JSON.stringify({ jsonrpc: "2.0", id: body.id, result: {} }), { status: 200, headers: { "content-type": "application/json" } });
      }),
    );
    await vaults.plan({ kind: "locked", amount: "1", unlock_height: 10 });
    await vaults.spend("ab", "claim", " rlt1x ", 2);
    await vaults.planSpend("ab", "close");
    await vaults.importSheet("{}");
    await vaults.recoveryKey(true);
    expect(calls).toEqual([
      { method: "createvault", params: { kind: "locked", amount: "1", unlock_height: 10, dry_run: true } },
      { method: "spendvault", params: { vault: "ab", action: "claim", address: "rlt1x", fee_rate: 2, dry_run: false } },
      { method: "spendvault", params: { vault: "ab", action: "close", dry_run: true } },
      { method: "importvaultsheet", params: { sheet: "{}" } },
      { method: "getvaultrecoverykey", params: { new: true } },
    ]);
    vi.unstubAllGlobals();
  });

  it("is not offered in the Android app, where its window script defines the app's calls", () => {
    expect(vaultsOffered()).toBe(true);
    const g = globalThis as { __LATARIS_NETWORK__?: unknown };
    g.__LATARIS_NETWORK__ = {};
    try {
      expect(vaultsOffered()).toBe(false);
    } finally {
      delete g.__LATARIS_NETWORK__;
    }
  });

  it("is listed in the menu only where the wallet service says vaults are available", () => {
    expect(vaultsListed(undefined)).toBe(false); // no answer yet, or the call failed
    expect(vaultsListed({ available: false })).toBe(false); // the main network's refusal
    expect(vaultsListed({ available: true })).toBe(true);
  });
});
