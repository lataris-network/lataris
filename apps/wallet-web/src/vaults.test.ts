// Vaults in words (docs/WALLET.md, "Vaults"): the form's checks, the dates that become heights,
// the approximate times, which actions a vault offers, and the calls the page makes.
import { formatNumber } from "@ltr/ui-kit";
import { afterEach, describe, expect, it, vi } from "vitest";
import { en } from "./i18n/en";
import {
  actionsFor,
  approxTime,
  claimedInPart,
  claimableNowText,
  claimText,
  claimWaitsText,
  heightForDate,
  newRequestId,
  sentText,
  shortWaitText,
  spendNotes,
  spendWaitsText,
  stateLabel,
  termsOf,
  termsText,
  typedFeeRate,
  uncertainText,
  type Vault,
  vaultAlerts,
  type VaultForm,
  vaultRequest,
  type VaultSpend,
  vaults,
  vaultsListed,
  vaultsOffered,
  vaultStateText,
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
  funded: true,
  spend_pending: false,
  claim_pending: false,
  claimed_by_recovery_key: false,
  closed_by_owner: false,
  delay_blocks: 6,
  total: "3",
  total_units: 300_000_000,
  confirmed: "3",
  confirmed_units: 300_000_000,
  pending: "0",
  pending_units: 0,
  claimable_now: "0",
  claimable_now_units: 0,
  claimed: "0",
  claimed_units: 0,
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
    // Rounded down, and in hours up to three days: 72 hours are not "about 3 days", which may be read as almost four.
    expect(approxTime(89, 60)).toBe("about 89 minutes");
    expect(approxTime(119, 60)).toBe("about an hour");
    expect(approxTime(4_319, 60)).toBe("about 71 hours");
    expect(approxTime(4_320, 60)).toBe("about 72 hours");
    expect(approxTime(4_380, 60)).toBe("about 3 days");
    expect(approxTime(5_759, 60)).toBe("about 3 days");
    expect(approxTime(65_535, 60)).toBe("about 45 days");
  });

  it("takes a date exactly 30 years ahead, whose block is no further than the wallet allows", () => {
    // 30 years hold at most 8 leap days: 10 958 days of 1 440 blocks (treevault::MAX_LOCK_AHEAD).
    for (const year of [2026, 2027, 2028]) {
      const midnight = Date.UTC(year, 1, 1) / 1000;
      const height = heightForDate(`${year + 30}-02-01`, 1_000, 60, midnight) ?? 0;
      expect(height - 1_000).toBeGreaterThan(30 * 365 * 1_440);
      expect(height - 1_000).toBeLessThanOrEqual(10_958 * 1_440);
    }
  });

  it("warns of a wait that leaves less than a week to renew", () => {
    expect(shortWaitText(10_079, 60)).toBe("This wait is short (about 6 days). If you do not renew the vault in time, the holder of the recovery key can take the coins.");
    expect(shortWaitText(10_080, 60)).toBeNull();
    expect(shortWaitText(undefined, 60)).toBeNull();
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
    // A renewal or a claim that waits for a block can be sent again at a higher fee.
    const waits = { confirmed_units: 0, pending_units: 1, pending_spends: ["cd".repeat(32)] };
    expect(actionsFor(vault(waits))).toEqual(["close", "renew"]);
    expect(actionsFor(vault({ ...waits, role: "recovery" }))).toEqual(["claim"]);
    expect(actionsFor(vault({ ...waits, kind: "locked", owner_can_spend: true }))).toEqual(["close"]);
  });

  it("states the terms and the next claim with the approximate time", () => {
    expect(termsText(vault({}), 60)).toBe("The recovery key can claim after 6 blocks without movement (about 6 minutes)");
    expect(termsText(vault({ kind: "locked", unlock_height: 100, tip: 120 }), 60)).toBe("Unlocked since block 100");
    expect(termsText(vault({ kind: "locked", unlock_height: 180, tip: 120 }), 60, NOW)).toBe("Locked until block 180, about Dec 20, 2026, 13:00 UTC");
    expect(claimText(vault({ claimable_from: 125 }), 60, NOW)).toBe("The recovery key can claim from block 125, about Dec 20, 2026, 12:05 UTC.");
    // Coins that can be claimed now do not hide the date of the others.
    expect(claimText(vault({ claimable_from: 125, claimable_now_units: 1 }), 60, NOW)).toBe("The recovery key can claim from block 125, about Dec 20, 2026, 12:05 UTC.");
    expect(claimText(vault({ claimable_from: null, claimable_now_units: 1 }), 60)).toBeNull();
    expect(claimText(vault({ kind: "locked" }), 60)).toBeNull();
    // Behind the chain a height stands for no date.
    expect(termsText(vault({ kind: "locked", unlock_height: 180, tip: 120 }), 60, NOW, true)).toBe("This vault is locked until block 180.");
    expect(claimText(vault({ claimable_from: 125 }), 60, NOW, true)).toBe("The recovery key can claim this vault from block 125.");
    expect(stateLabel("claimable_by_recovery_key")).toBe(en["vaults.state_claimable_by_recovery_key"]);
  });

  it("says who emptied a vault, and that a payment out of it waits", () => {
    expect(vaultStateText(vault({ state: "closed" }))).toBe(en["vaults.state_closed"]);
    expect(vaultStateText(vault({ state: "closed", claimed_by_recovery_key: true }))).toBe(en["vaults.state_claimed"]);
    // The owner took the rest: the value of the claim is given instead.
    const part = vault({ state: "closed", claimed_by_recovery_key: true, closed_by_owner: true, claimed_units: 5 });
    expect(vaultStateText(part)).toBe(en["vaults.state_closed"]);
    expect(claimedInPart(part)).toBe(5);
    expect(claimedInPart({ ...part, closed_by_owner: false })).toBe(0);
    expect(claimedInPart({ ...part, state: "active", closed_by_owner: false })).toBe(5);
    expect(vaultStateText(vault({ state: "pending" }))).toBe(en["vaults.state_pending"]);
    // Also in the holder's wallet, which cannot replace the owner's payment and so lists none.
    expect(vaultStateText(vault({ state: "pending", spend_pending: true, pending_spends: [] }))).toBe(en["savings.pending"]);
    expect(vaultStateText(vault({ state: "funding_dropped" }))).toBe(en["vaults.state_funding_dropped"]);
  });

  it("warns outside the Vaults page of a claim and of a wait that ends soon", () => {
    const alerts = (v: Partial<Vault>, more: { available?: boolean; catching_up?: boolean; rescanning?: boolean } = {}) =>
      vaultAlerts({ available: true, catching_up: false, block_seconds: 60, vaults: [vault({ delay_blocks: 100, tip: 1_000, ...v })], ...more }, NOW).map((a) => a.text);
    const soon = `The wait of this vault ends soon: the recovery key can claim it from block ${formatNumber(1_025)}, about Dec 20, 2026, 12:25 UTC. Renew it now.`;
    expect(alerts({ claimable_from: 1_026 })).toEqual([]);
    expect(alerts({ claimable_from: 1_025 })).toEqual([soon]);
    expect(alerts({ claimable_from: null, claimable_now_units: 300_000_000 })).toEqual([en["vaults.the_recovery_key_can_claim_now"]]);
    expect(alerts({ claimable_from: null, claimable_now_units: 1, claim_pending: true, pending_spends: ["cd"] })).toEqual([en["vaults.claim_waits"]]);
    // A renewal that waits hides its coins, and the wait goes on.
    expect(alerts({ claimable_from: null, pending_spends: ["cd"] })).toEqual([en["vaults.spend_waits"]]);
    expect(alerts({ claimable_from: 1_025, role: "watch" })).toEqual([soon]);
    // Not to the key's holder, not for a locked vault, and no date while the wallet is behind.
    expect(alerts({ claimable_from: 1_025, role: "recovery" })).toEqual([]);
    expect(alerts({ claimable_from: null, kind: "locked" })).toEqual([]);
    expect(alerts({ claimable_from: 1_025 }, { catching_up: true })).toEqual([]);
    expect(alerts({ claim_pending: true }, { catching_up: true })).toEqual([en["vaults.claim_waits"]]);
    expect(alerts({ claim_pending: true }, { available: false })).toEqual([]);
    expect(vaultAlerts(undefined)).toEqual([]);
    const named = { available: true, catching_up: false, block_seconds: 60, vaults: [vault({ claim_pending: true, label: "For my sister" }), vault({ claim_pending: true })] };
    expect(vaultAlerts(named).map((a) => a.name)).toEqual(["For my sister", en["vaults.kind_recovery"]]);
  });

  it("says of a small part that can be claimed now how much it is, after what is said of the rest", () => {
    // 5 LTR whose wait of 1,000 blocks ends in 10, and 6,000 units that no renewal takes, claimable for good.
    const dust = vault({ delay_blocks: 1_000, tip: 5_000, claimable_from: 5_010, claimable_now_units: 6_000, total_units: 500_006_000 });
    const alert = (v: Partial<Vault>, more: { catching_up?: boolean; rescanning?: boolean } = {}) =>
      vaultAlerts({ available: true, catching_up: false, block_seconds: 60, vaults: [{ ...dust, ...v }], ...more }, NOW)[0]?.text;
    const part = "The recovery key can claim 0.00006 LTR of the 5.00006 LTR in this vault now. Renew the vault to restart the wait, or close it.";
    expect(alert({})).toBe(`The wait of this vault ends soon: the recovery key can claim it from block ${formatNumber(5_010)}, about Dec 20, 2026, 12:10 UTC. Renew it now. ${part}`);
    expect(alert({ claimable_from: 5_900 })).toBe(part);
    expect(alert({}, { catching_up: true })).toBe(part);
    // A renewal that waits hides the coins it takes: what is left of the vault is dust, and the wait goes on.
    expect(alert({ claimable_from: null, pending_spends: ["cd"] })).toBe(`${en["vaults.spend_waits"]} ${part}`);
    // From a tenth of the vault on, that it can be claimed now is what counts.
    expect(alert({ claimable_now_units: 50_000_600 })).toBe(part.replace("0.00006", "0.500006"));
    expect(alert({ claimable_now_units: 50_000_599 })).toContain("ends soon");
  });

  it("does not advise to close a vault while the wallet reads blocks again and gives out no address", () => {
    const now = { claimable_now_units: 300_000_000, total_units: 300_000_000 };
    const part = { claimable_now_units: 6_000, total_units: 300_000_000 };
    const texts = (rescanning: boolean) => [claimWaitsText({ rescanning }), spendWaitsText({ rescanning }), claimableNowText(now, { rescanning }), claimableNowText(part, { rescanning })];
    for (const text of texts(false)) expect(text).toMatch(/\bclose\b/);
    for (const text of texts(true)) {
      expect(text).toMatch(/\brenew\b/i);
      expect(text).not.toMatch(/\bclose\b/);
    }
    expect(claimableNowText({ ...now, claimable_now_units: 0 }, {})).toBeNull();
    const waits = { available: true, catching_up: true, rescanning: true, block_seconds: 60 };
    expect(vaultAlerts({ ...waits, vaults: [vault({ claim_pending: true })] })[0]?.text).toBe(en["vaults.claim_waits_renew"]);
    expect(vaultAlerts({ ...waits, vaults: [vault({ pending_spends: ["cd"] })] })[0]?.text).toBe(en["vaults.spend_waits_renew"]);
  });

  it("says why the amounts are not certain: a scan, a scan that stopped, a wallet behind the chain", () => {
    const scanning = (stopped_at: number | null) => ({ state: "scanning" as const, from: 1, next: 40, end: 900, stopped_at });
    expect(uncertainText({ catching_up: false, scan: null })).toBeNull();
    expect(uncertainText({ catching_up: false, scan: { state: "done", from: 1 } })).toBeNull();
    expect(uncertainText({ catching_up: true, scan: null })).toBe(en["vaults.catching_up"]);
    expect(uncertainText({ catching_up: false, scan: scanning(null) })).toBe(en["vaults.scan_running"].replace("{next}", "40").replace("{end}", "900"));
    expect(uncertainText({ catching_up: true, scan: scanning(40) })).toBe(en["vaults.scan_stopped"].replace("{height}", "40"));
  });

  it("does not go on saying that a dropped payment was sent", () => {
    expect(sentText(undefined, "Sent:")).toBe("Sent:");
    expect(sentText("pending", "Sent:")).toBe("Sent:");
    expect(sentText("confirmed", "Sent:")).toBe("Sent:");
    expect(sentText("dropped", "Sent:")).toBe(en["vaults.sent_dropped"]);
  });

  it("takes a fee rate typed into the field, and none for an empty one", () => {
    expect(typedFeeRate(" ")).toBeUndefined();
    expect(typedFeeRate(" 12 ")).toBe(12);
    for (const wrong of ["0", "1.5", "-1", "fast"]) expect(typedFeeRate(wrong), wrong).toBeNull();
  });

  it("names each payment anew", () => {
    const ids = new Set(Array.from({ length: 50 }, newRequestId));
    expect(ids.size).toBe(50);
    for (const id of ids) expect(id).toMatch(/^[0-9a-f]{32}$/);
  });

  it("says which coins a spend leaves in the vault, and that a renewal did not restart their wait", () => {
    const spend = (s: Partial<VaultSpend>): VaultSpend => ({
      action: "renew",
      vault: "ab".repeat(32),
      coins: 80,
      coins_left: 0,
      claims_left: 0,
      claims_too_dear: 0,
      coins_uneconomic: 0,
      coins_immature: 0,
      replaces: [],
      destination: "rlt1example",
      fee_rate: 2,
      asked_fee_rate: 2,
      replace: false,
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
    // Mined coins stay until they can be spent, and their wait goes on as well.
    const immature = { text: en["vaults.coins_immature"].replace("{n}", "1"), warn: false };
    expect(spendNotes(spend({ coins_immature: 1 }))).toEqual([immature, waitGoesOn]);
    // Taking the place of a renewal that waits is said, and is no coin left behind.
    const replaces = { text: en["vaults.replaces_waiting"], warn: false };
    expect(spendNotes(spend({ replaces: ["cd".repeat(32)] }))).toEqual([replaces]);
    expect(spendNotes(spend({ replaces: ["cd".repeat(32)], coins_left: 3 }))).toEqual([replaces, left(3), waitGoesOn]);
    // Claims it leaves unanswered are a warning of their own, whatever the action.
    const claims = { text: en["vaults.claims_left"].replace("{n}", "2"), warn: true };
    expect(spendNotes(spend({ replaces: ["cd".repeat(32)], claims_left: 2, coins_left: 5 }))).toEqual([replaces, claims, left(5), waitGoesOn]);
    expect(spendNotes(spend({ action: "close", claims_left: 2, coins_left: 5 }))).toEqual([claims, left(5)]);
    const dear = { text: en["vaults.claims_too_dear"].replace("{n}", "3"), warn: true };
    expect(spendNotes(spend({ claims_left: 2, claims_too_dear: 3 }))).toEqual([claims, dear]);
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
    await vaults.planSpend({ id: "ab", pending_spends: [] }, "claim", { address: " rlt1x ", feeRate: 2 });
    await vaults.planSpend({ id: "ab" }, "close");
    await vaults.planImport("{}");
    await vaults.importSheet("{}");
    await vaults.importSheet("{}", 7);
    await vaults.recoveryKey(true);
    expect(calls).toEqual([
      { method: "createvault", params: { kind: "locked", amount: "1", unlock_height: 10, dry_run: true } },
      { method: "spendvault", params: { vault: "ab", action: "claim", address: "rlt1x", fee_rate: 2, dry_run: true } },
      { method: "spendvault", params: { vault: "ab", action: "close", dry_run: true } },
      { method: "importvaultsheet", params: { sheet: "{}", dry_run: true } },
      { method: "importvaultsheet", params: { sheet: "{}" } },
      { method: "importvaultsheet", params: { sheet: "{}", confirmed_from: 7 } },
      { method: "getvaultrecoverykey", params: { new: true } },
    ]);
    vi.unstubAllGlobals();
  });

  it("sends what the plan showed: the fee rate it was asked at, its fee and total, and the address it named", async () => {
    // The node's estimate, or this wallet's next address, can change between the plan and the button.
    const sent: { method: string; params: Record<string, unknown> }[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (_url: string, init: RequestInit) => {
        const body = JSON.parse(String(init.body)) as { id: unknown; method: string; params: Record<string, unknown> };
        sent.push({ method: body.method, params: body.params });
        return new Response(JSON.stringify({ jsonrpc: "2.0", id: body.id, result: {} }), { status: 200, headers: { "content-type": "application/json" } });
      }),
    );
    const spend = { vault: "ab", fee: "0.0001", total: "3", replace: false };
    await vaults.createPlanned({ kind: "locked", amount: "1", unlock_height: 10 }, { fee_rate: 7 }, "id-1");
    await vaults.spendPlanned({ ...spend, action: "close", destination: "rlt1shown", asked_fee_rate: 9 });
    await vaults.spendPlanned({ ...spend, action: "renew", destination: "rlt1thevault", asked_fee_rate: 3 });
    // A payment out of the vault waits: the plan takes its place, whichever action it is.
    await vaults.planSpend({ id: "ab", pending_spends: ["cd"] }, "renew", { allowHighFee: true });
    await vaults.spendPlanned({ ...spend, action: "renew", destination: "rlt1thevault", asked_fee_rate: 5, replace: true }, true);
    expect(sent).toEqual([
      { method: "createvault", params: { kind: "locked", amount: "1", unlock_height: 10, fee_rate: 7, dry_run: false, request_id: "id-1" } },
      { method: "spendvault", params: { vault: "ab", action: "close", address: "rlt1shown", fee_rate: 9, confirmed_fee: "0.0001", confirmed_total: "3", dry_run: false } },
      // A renewal pays the vault itself: no address is given.
      { method: "spendvault", params: { vault: "ab", action: "renew", fee_rate: 3, confirmed_fee: "0.0001", confirmed_total: "3", dry_run: false } },
      // Only a plan made as a replacement is sent as one, at the rate it was asked at and not the one it came to.
      { method: "spendvault", params: { vault: "ab", action: "renew", replace: true, allow_high_fee: true, dry_run: true } },
      { method: "spendvault", params: { vault: "ab", action: "renew", fee_rate: 5, replace: true, allow_high_fee: true, confirmed_fee: "0.0001", confirmed_total: "3", dry_run: false } },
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
