// The vault pages in use (docs/WALLET.md, "Vaults"): what is planned and sent when a person types, ticks and presses, what
// they are told when a claim comes in between, and what the pages say while the wallet is behind the chain.
import { formatNumber } from "@ltr/ui-kit";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { type ComponentType, createElement, type ReactElement } from "react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { en } from "../i18n/en";
import { Page } from "../testing/page.test.kit";
import { type SheetPlan, type Vault, VAULT_INFO_KEY, type VaultInfo, type VaultPlan, type VaultSpend } from "../vaults";
import { OverviewPage } from "./Overview";
import { CreateVault, ImportSheet, VaultCard, VaultsPage } from "./Vaults";

vi.mock("react", async (original) => (await import("../testing/page.test.kit")).stateful(await original()));
vi.mock("react/jsx-runtime", async (original) => (await import("../testing/page.test.kit")).recording(await original<object>()));
vi.mock("react/jsx-dev-runtime", async (original) => (await import("../testing/page.test.kit")).recording(await original<object>()));
vi.mock("../session", () => ({ useSession: () => ({ state: { status: "ready", network: "regtest" } }) }));

const ID = "ab".repeat(32);
const CLAIM = "cd".repeat(32);
const FEE_RATE = en["savings.fee_rate_units_per_vbyte"];
const HIGH_FEE = en["send.allow_a_high_fee_for_this"];
const RENEW = en["vaults.action_renew"];
/** A figure as the page's text has it: its no-break spaces are ordinary ones. */
const figure = (n: number) => formatNumber(n).replace(/\s+/g, " ");
const filled = (text: string, figures: Record<string, string>) => Object.entries(figures).reduce((s, [k, v]) => s.replace(`{${k}}`, v), text);

const VAULT: Vault = {
  id: ID,
  address: "rlt1example",
  kind: "recovery",
  role: "owner",
  label: "",
  index: 0,
  created_height: 100,
  state: "active",
  tip: 120,
  owner_can_spend: true,
  claimable_from: 125,
  all_claimable_from: 125,
  coin_count: 1,
  coins: [],
  sheet_available: true,
  txids: [],
  funded: true,
  spend_pending: false,
  claim_pending: false,
  claimed_by_recovery_key: false,
  closed_by_owner: false,
  pending_spends: [],
  delay_blocks: 6,
  total: "3.5",
  total_units: 350_000_000,
  confirmed: "3.5",
  confirmed_units: 350_000_000,
  pending: "0",
  pending_units: 0,
  claimable_now: "0",
  claimable_now_units: 0,
  claimed: "0",
  claimed_units: 0,
};
/** The vault with a claim of a part of its coins on its way. */
const CLAIMED: Partial<Vault> = { spend_pending: true, claim_pending: true, pending_spends: [CLAIM] };

const INFO: VaultInfo = {
  notice: null,
  notice_code: null,
  available: true,
  reason: null,
  reason_code: null,
  network: "regtest",
  main_switch: false,
  block_seconds: 60,
  tip: 120,
  catching_up: false,
  scan: null,
  wallet_kind: "hd",
  max_delay_blocks: 65_535,
  vaults: [VAULT],
};

const SPEND: VaultSpend = {
  action: "renew",
  vault: ID,
  coins: 2,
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
  total: "3.5",
  total_units: 350_000_000,
  fee: "0.0001",
  fee_units: 10_000,
  amount: "3.4999",
  amount_units: 349_990_000,
};

type Params = Record<string, unknown>;
type Call = { method: string } & Params;

/** The service's refusal, with the reason it names. */
class Refusal extends Error {
  readonly data: Params;
  constructor(reason: string, figures: Params = {}) {
    super(reason);
    this.data = { reason, ...figures };
  }
}

let calls: Call[] = [];
/** The wallet service, answered by `answer`; what it is asked is kept in `calls`. */
function service(answer: (method: string, params: Params) => unknown): void {
  vi.stubGlobal("fetch", async (_url: string, init: RequestInit) => {
    const { id, method, params } = JSON.parse(String(init.body)) as { id: number; method: string; params: Params };
    calls.push({ method, ...params });
    const reply: Params = { jsonrpc: "2.0", id };
    try {
      reply.result = answer(method, params) ?? null;
    } catch (e) {
      if (!(e instanceof Refusal)) throw e;
      reply.error = { code: -8, message: e.message, data: e.data };
    }
    return new Response(JSON.stringify(reply), { status: 200, headers: { "content-type": "application/json" } });
  });
}
/** What `spendvault` was asked for so far, without what every call has. */
const spends = () => calls.filter((c) => c.method === "spendvault").map(({ method: _m, vault: _v, action: _a, ...rest }) => rest);

let client = new QueryClient();
const inside = (node: ReactElement) => createElement(QueryClientProvider, { client }, node);
const card = (v: Partial<Vault> = {}, info: Partial<VaultInfo> = {}) =>
  new Page(inside(createElement(VaultCard, { v: { ...VAULT, ...v }, info: { ...INFO, ...info }, locked: false })));

beforeEach(() => {
  calls = [];
  client = new QueryClient();
});
afterEach(() => vi.unstubAllGlobals());

describe("a spend of a vault", () => {
  it("is planned at the fee rate that is typed, and sent as the plan showed it", async () => {
    service((_method, p) => ({ ...SPEND, asked_fee_rate: p.fee_rate ?? 2, dry_run: p.dry_run, txid: p.dry_run === true ? undefined : "ef".repeat(32), complete: true }));
    const page = card();
    await page.press(RENEW);
    expect(spends()).toEqual([{ dry_run: true }]);
    await page.type(FEE_RATE, "7");
    expect(spends()[1]).toEqual({ fee_rate: 7, dry_run: true });
    expect(page.box(HIGH_FEE)).toBeUndefined();
    await page.submit(RENEW);
    expect(spends()[2]).toEqual({ fee_rate: 7, confirmed_fee: "0.0001", confirmed_total: "3.5", dry_run: false });
    expect(page.text).toContain(en["vaults.sent"]);
  });

  it("asks nothing for a fee rate that is not one", async () => {
    service(() => SPEND);
    const page = card();
    await page.press(RENEW);
    await page.type(FEE_RATE, "fast");
    expect(spends()).toHaveLength(1);
    expect(page.text).toContain(en["savings.the_fee_rate_is_a_whole"]);
    expect(page.button(RENEW, true)?.disabled).toBe(true);
  });

  it("pays more than the wallet's limit only once that is allowed", async () => {
    service((_method, p) => {
      if (p.allow_high_fee !== true) throw new Refusal("fee_too_high");
      return { ...SPEND, replace: p.replace === true, replaces: [CLAIM], fee_rate: 1_001, fee: "0.2", dry_run: p.dry_run, txid: "ef".repeat(32), complete: true };
    });
    const page = card(CLAIMED);
    expect(page.box(HIGH_FEE)).toBeUndefined();
    await page.press(RENEW);
    expect(spends()).toEqual([{ replace: true, dry_run: true }]);
    expect(page.box(HIGH_FEE)?.checked).toBe(false);
    expect(page.button(RENEW, true)?.disabled).toBe(true);
    // What waits sets the price: a lower fee is no way out.
    expect(page.text).toContain(en["vaults.replace_costs_more"]);
    expect(page.text).not.toContain(en["err.fee_too_high"]);
    await page.tick(HIGH_FEE);
    expect(spends()[1]).toEqual({ replace: true, allow_high_fee: true, dry_run: true });
    expect(page.text).not.toContain(en["vaults.replace_costs_more"]);
    await page.submit(RENEW);
    // The rate that was asked for, not the one the replacement came to.
    expect(spends()[2]).toEqual({ fee_rate: 2, replace: true, allow_high_fee: true, confirmed_fee: "0.2", confirmed_total: "3.5", dry_run: false });
  });

  it("says to choose a lower fee where that helps: when nothing waits", async () => {
    service(() => {
      throw new Refusal("fee_too_high");
    });
    const page = card();
    await page.press(RENEW);
    expect(page.text).toContain(en["err.fee_too_high"]);
    expect(page.box(HIGH_FEE)?.checked).toBe(false);
  });

  it("says what stopping a claim costs when that is more than its coins are worth", async () => {
    service(() => {
      throw new Refusal("vault_claim_too_dear", { fee_units: 40_000, total_units: 30_000 });
    });
    const page = card(CLAIMED);
    await page.press(RENEW);
    expect(page.text).toContain(filled(en["err.vault_claim_too_dear"], { fee: "0.0004", total: "0.0003" }));
    expect(page.button(RENEW, true)?.disabled).toBe(true);
  });

  it("is planned again as a replacement when a claim came in after the plan, and says why", async () => {
    const now = { ...INFO, vaults: [{ ...VAULT, ...CLAIMED }] };
    service((method, p) => {
      if (method === "getvaultinfo") return now;
      if (p.replace === true) return { ...SPEND, replace: true, replaces: [CLAIM], fee: "0.0004", dry_run: p.dry_run, txid: "ef".repeat(32), complete: true };
      if (p.dry_run === false) throw new Refusal("vault_spend_changed", { total_units: 50_000_000 });
      return SPEND;
    });
    const page = card();
    await page.press(RENEW);
    await page.submit(RENEW);
    expect(calls.map((c) => c.method)).toEqual(["spendvault", "spendvault", "getvaultinfo", "spendvault"]);
    expect(spends()[2]).toEqual({ replace: true, dry_run: true });
    expect(page.text).toContain(en["err.vault_spend_changed"]);
    expect(page.text).toContain(en["vaults.replaces_waiting"]);
    expect(page.text).not.toContain(en["vaults.sent"]);
    // Confirmed anew, it takes the place of the claim.
    await page.submit(RENEW);
    expect(spends()[3]).toEqual({ fee_rate: 2, replace: true, confirmed_fee: "0.0004", confirmed_total: "3.5", dry_run: false });
    expect(page.text).toContain(en["vaults.sent"]);
    expect(page.text).not.toContain(en["err.vault_spend_changed"]);
  });

  it("says so, and offers nothing to send, when no coins are left by then", async () => {
    service((method, p) => {
      if (method === "getvaultinfo") return { ...INFO, vaults: [{ ...VAULT, state: "closed", claimed_by_recovery_key: true, coin_count: 0 }] };
      if (p.dry_run === false) throw new Refusal("vault_spend_changed", { total_units: 0 });
      if (calls.length > 2) throw new Refusal("vault_empty");
      return SPEND;
    });
    const page = card();
    await page.press(RENEW);
    await page.submit(RENEW);
    expect(page.text).toContain(`${en["err.vault_spend_changed"]} ${en["err.vault_empty"]}`);
    expect(page.button(RENEW, true)?.disabled).toBe(true);
  });

  it("is planned again when its fee rose, and shows the fee it takes now", async () => {
    service((method, p) => {
      if (method === "getvaultinfo") return INFO;
      if (p.dry_run === false) throw new Refusal("vault_fee_rose", { fee_units: 40_000 });
      return calls.length > 2 ? { ...SPEND, fee: "0.0004", fee_units: 40_000 } : SPEND;
    });
    const page = card();
    await page.press(RENEW);
    expect(page.text).not.toContain("0.0004");
    await page.submit(RENEW);
    expect(page.text).toContain(filled(en["err.vault_fee_rose"], { fee: "0.0004" }));
    expect(spends()[2]).toEqual({ dry_run: true });
    expect(page.button(RENEW, true)?.disabled).toBe(false);
  });
});

describe("a vault's card", () => {
  it("gives a locked vault's block without a date while the wallet is behind the chain", () => {
    const locked: Partial<Vault> = { kind: "locked", state: "locked", unlock_height: 500_000, owner_can_spend: false, claimable_from: null };
    expect(card(locked).text).toContain(`Locked until block ${figure(500_000)}, about `);
    const behind = card(locked, { catching_up: true }).text;
    expect(behind).toContain(filled(en["err.vault_locked"], { height: figure(500_000) }));
    expect(behind).not.toContain("about ");
  });

  it("advises a new vault only when the funding was certainly dropped", () => {
    const advice = en["vaults.make_a_new_vault"];
    const dropped: Partial<Vault> = { funded: false, state: "funding_dropped", coin_count: 0 };
    expect(card(dropped).text).toContain(`${en["vaults.funding_dropped"]} ${en["vaults.do_not_pay_the_address"]} ${advice}`);
    const scan = { state: "scanning" as const, from: 1, next: 1, end: 900, stopped_at: null };
    for (const [v, info] of [
      // Waiting for its block, also after the node did not answer whether it took the payment.
      [{ funded: false, state: "pending" }, {}],
      [{ funded: false, state: "waiting_for_funds" }, {}],
      [dropped, { catching_up: true }],
      [dropped, { scan }],
    ] as [Partial<Vault>, Partial<VaultInfo>][]) {
      const shown = card(v, info).text;
      expect(shown).toContain(en["vaults.do_not_pay_the_address"]);
      expect(shown).not.toContain(advice);
      expect(shown).not.toContain(en["vaults.funding_dropped"]);
    }
    expect(card().text).not.toContain(advice);
  });

  it("says that a vault was claimed only when the recovery key took all of it, and else how much", () => {
    const claimed = en["vaults.state_claimed"];
    const part = en["vaults.taken_with_the_recovery_key"];
    const took: Partial<Vault> = { coin_count: 0, claimed_by_recovery_key: true, claimed: "0.5", claimed_units: 50_000_000 };
    const all = card({ ...took, state: "closed" }).text;
    expect(all).toContain(claimed);
    expect(all).not.toContain(part);
    const some = card({ ...took, state: "closed", closed_by_owner: true }).text;
    expect(some).toContain(en["vaults.state_closed"]);
    expect(some).not.toContain(claimed);
    expect(some).toContain(part);
    // The rest is still in it.
    expect(card({ ...took, coin_count: 1 }).text).toContain(part);
    expect(card().text).not.toContain(part);
  });
});

describe("a new vault", () => {
  it("is not left to be confirmed when the wallet falls behind the chain", async () => {
    const plan: VaultPlan = { notice: null, notice_code: null, dry_run: true, kind: "locked", fee_rate: 2, tip: 120, recovery_fingerprint: null, amount: "1", amount_units: 100_000_000, fee: "0.0001", fee_units: 10_000 };
    service(() => plan);
    const create = (info: Partial<VaultInfo>) => inside(createElement(CreateVault, { info: { ...INFO, ...info }, locked: false, onSheetPending: () => {} }));
    const page = new Page(create({}));
    await page.type(en["vaults.amount_ltr"], "1");
    await page.type(en["vaults.unlock"], "height");
    await page.type(en["vaults.unlock_height"], "500");
    await page.submit(en["vaults.check_dry_run"]);
    expect(calls).toEqual([{ method: "createvault", kind: "locked", amount: "1", unlock_height: 500, dry_run: true }]);
    expect(page.button(en["vaults.make_the_vault"], true)).toBeDefined();
    page.show(create({ catching_up: true }));
    expect(page.button(en["vaults.make_the_vault"], true)).toBeUndefined();
    expect(page.text).toContain(en["err.wallet_not_synced"]);
  });
});

describe("the import of a recovery sheet", () => {
  const SHEET = '{"format":"lataris-vault-sheet"}';
  const PASTE = en["vaults.or_paste_the_sheet"];
  const IMPORT = en["vaults.import"];
  const AGREE = en["vaults.read_these_blocks_again"];
  const CODE = "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4";
  const GROUPS = "3fa9 02c1 d8e7 b456 0f1e 2d3c 4b5a 6978 8796 a5b4";
  const plan = (p: Partial<SheetPlan>): SheetPlan => ({ dry_run: true, vault_id: ID, known: false, rescan_from: null, rescan_blocks: 0, confirm: false, checksum: CODE, short_checksum: false, ...p });
  const page = () => new Page(inside(createElement(ImportSheet, { locked: false, watchOnly: false })));
  const reads = (from: number, blocks: number) => filled(en["vaults.sheet_reads_again"], { from: figure(from), blocks: figure(blocks) });

  it("says how far back the wallet reads, and asks nothing when that is not far", async () => {
    service((_m, p) => (p.dry_run === true ? plan({ rescan_from: 1_000, rescan_blocks: 1_441 }) : { vault: VAULT, rescan_from: 1_000 }));
    const p = page();
    await p.type(PASTE, SHEET);
    await p.submit(IMPORT);
    expect(calls).toEqual([
      { method: "importvaultsheet", sheet: SHEET, dry_run: true },
      { method: "importvaultsheet", sheet: SHEET },
    ]);
    expect(p.text).toContain(filled(en["vaults.imported_as"], { role: en["vaults.role_owner"] }));
    expect(p.text).toContain(reads(1_000, 1_441));
    expect(p.text).not.toContain(en["vaults.sheet_reads_far"]);
  });

  it("asks before the wallet reads many blocks again, with the first block and their number", async () => {
    let from = 7;
    service((_m, p) => (p.dry_run === true ? plan({ rescan_from: from, rescan_blocks: 500_000, confirm: true }) : { vault: VAULT, rescan_from: from }));
    const p = page();
    await p.type(PASTE, SHEET);
    await p.submit(IMPORT);
    expect(calls).toHaveLength(1);
    expect(p.text).toContain(`${reads(7, 500_000)} ${en["vaults.sheet_reads_far"]}`);
    expect(p.button(IMPORT, true)?.disabled).toBe(true);
    // Another sheet is another question.
    await p.type(PASTE, `${SHEET} `);
    expect(p.box(AGREE)).toBeUndefined();
    await p.submit(IMPORT);
    await p.tick(AGREE);
    // From a lower block than the one agreed to, it is asked again.
    from = 3;
    await p.submit(IMPORT);
    expect(p.text).toContain(reads(3, 500_000));
    expect(p.box(AGREE)?.checked).toBe(false);
    expect(calls.every((c) => c.dry_run === true)).toBe(true);
    await p.tick(AGREE);
    await p.submit(IMPORT);
    expect(calls.at(-1)).toEqual({ method: "importvaultsheet", sheet: `${SHEET} `, confirmed_from: 3 });
    expect(p.text).toContain(filled(en["vaults.imported_as"], { role: en["vaults.role_owner"] }));
  });

  it("says when a sheet has only the short check code of an earlier version, with the whole one", async () => {
    for (const short_checksum of [true, false]) {
      service((_m, p) => (p.dry_run === true ? plan({ short_checksum }) : { vault: VAULT, rescan_from: null }));
      const p = page();
      await p.type(PASTE, SHEET);
      await p.submit(IMPORT);
      expect(p.text).toContain(filled(en["vaults.imported_as"], { role: en["vaults.role_owner"] }));
      expect(p.text.includes(en["vaults.sheet_has_a_short_code"])).toBe(short_checksum);
      expect(p.text.includes(GROUPS)).toBe(short_checksum);
    }
  });

  it("says why a sheet is refused, before the wallet is unlocked for it", async () => {
    service(() => {
      throw new Refusal("vault_sheet_invalid");
    });
    const p = page();
    await p.type(PASTE, "{}");
    await p.submit(IMPORT);
    expect(p.text).toContain(en["err.vault_sheet_invalid"]);
    expect(calls).toHaveLength(1);
  });
});

describe("the pages", () => {
  const BALANCES = { confirmed: "1", confirmed_units: 100_000_000, unconfirmed: "0", unconfirmed_units: 0, immature: "0", immature_units: 0, total: "1", total_units: 100_000_000 };
  const LOADED = { loaded: true, network: "regtest", kind: "hd", locked: false, unlocked_for: null, synced_height: 120, birth_height: 0, txcount: 1, gap_exceeded: false, gap_window: 20, gap_window_set: null, gap_window_max: 1_000, node_height: 120, sync_error: null, balances: BALANCES };
  const open = (at: ComponentType, info: Partial<VaultInfo>) => {
    client.setQueryData(["info"], LOADED);
    client.setQueryData(VAULT_INFO_KEY, { ...INFO, ...info });
    return new Page(inside(createElement(MemoryRouter, null, createElement(at)))).text;
  };

  it("say why the amounts are not certain", () => {
    expect(open(VaultsPage, { catching_up: true })).toContain(en["vaults.catching_up"]);
    expect(open(VaultsPage, { scan: { state: "scanning", from: 1, next: 40, end: 900, stopped_at: null } })).toContain(filled(en["vaults.scan_running"], { next: "40", end: "900" }));
    const certain = open(VaultsPage, {});
    expect(certain).toContain(en["vaults.intro"]);
    expect(certain).not.toContain(en["vaults.catching_up"]);
  });

  it("warn of a claim on the first page too", () => {
    expect(open(OverviewPage, { vaults: [{ ...VAULT, ...CLAIMED }] })).toContain(en["vaults.claim_waits"]);
    const quiet = open(OverviewPage, { vaults: [{ ...VAULT, delay_blocks: 100, claimable_from: 220 }] });
    expect(quiet).toContain(formatNumber(1));
    expect(quiet).not.toContain(en["vaults.claim_waits"]);
  });

  it("say of a shared wallet that it cannot hold vaults, and offer nothing", () => {
    const none = { available: false, reason: "a shared (multisig) wallet has no vaults", reason_code: "vaults_not_multisig", wallet_kind: "multisig" } as const;
    const page = open(VaultsPage, { ...none, vaults: [] });
    expect(page).toContain(`${en["vaults.vaults_are_not_available_here"]} A shared wallet cannot hold vaults.`);
    for (const offer of ["vaults.intro", "vaults.no_vaults_yet", "vaults.import"] as const) expect(page).not.toContain(en[offer]);
  });
});
