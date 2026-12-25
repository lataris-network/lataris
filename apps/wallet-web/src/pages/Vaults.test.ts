// The vault screens (docs/WALLET.md, "Vaults"), rendered to markup: what is shown and confirmed before a vault is made
// and before this wallet's recovery key is given.
import { formatNumber } from "@ltr/ui-kit";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { en } from "../i18n/en";
import { LANGUAGE_CODES, loadLanguage, setLanguage, t } from "../i18n/t";
import type { Vault, VaultInfo, VaultNotice, VaultPlan, VaultRequest } from "../vaults";
import { CreateVault, MyRecoveryKey, SpendForm, UncertainNotice, VaultCard, VaultReview } from "./Vaults";

const noop = () => {};
const render = (node: ReactElement) => renderToStaticMarkup(createElement(QueryClientProvider, { client: new QueryClient() }, node));
const text = (html: string) =>
  html
    .replace(/<[^>]+>/g, " ")
    .replace(/&#x27;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ");
/** A figure as [`text`] leaves it: its no-break spaces are ordinary ones. */
const figure = (n: number) => formatNumber(n).replace(/\s+/g, " ");
/** Whether the button that says `label` is disabled. */
const disabled = (html: string, label: string) => {
  const button = html.match(new RegExp(`<button[^>]*>${label}</button>`));
  if (button === null) throw new Error(`no button ${label}`);
  return button[0].includes(" disabled");
};

afterEach(() => setLanguage("en"));

const NOTICE: VaultNotice = { notice: "The notice in English, from the service.", notice_code: "vault_keys_not_rescuable" };
const NONE: VaultNotice = { notice: null, notice_code: null };

const plan = (over: Partial<VaultPlan> = {}): VaultPlan => ({
  ...NOTICE,
  dry_run: true,
  kind: "locked",
  fee_rate: 2,
  tip: 1_000,
  recovery_fingerprint: null,
  amount: "2.5",
  amount_units: 250_000_000,
  fee: "0.0001",
  fee_units: 10_000,
  ...over,
});
const LOCKED: VaultRequest = { kind: "locked", amount: "2.5", unlock_height: 1_500 };

const review = (over: Partial<Parameters<typeof VaultReview>[0]> = {}) =>
  render(
    createElement(VaultReview, {
      plan: plan(),
      request: LOCKED,
      spacing: 60,
      locked: false,
      busy: false,
      understood: false,
      noticed: false,
      password: "",
      onUnderstood: noop,
      onNoticed: noop,
      onPassword: noop,
      onSubmit: noop,
      ...over,
    }),
  );

describe("before a vault is made", () => {
  it("shows the notice about vault keys, with a box of its own", () => {
    const html = review();
    expect(text(html)).toContain(en["vaults.notice_keys_not_rescuable"]);
    expect(text(html)).toContain(en["vaults.notice_keys_not_rescuable_confirm"]);
    expect((html.match(/type="checkbox"/g) ?? []).length).toBe(2);
    // The service's English text is not shown beside the wallet's own.
    expect(text(html)).not.toContain("from the service");
  });

  it("makes no vault until both the terms and the notice are confirmed", () => {
    const make = en["vaults.make_the_vault"];
    expect(disabled(review(), make)).toBe(true);
    expect(disabled(review({ understood: true }), make)).toBe(true);
    expect(disabled(review({ noticed: true }), make)).toBe(true);
    expect(disabled(review({ understood: true, noticed: true }), make)).toBe(false);
    expect(disabled(review({ understood: true, noticed: true, locked: true }), make)).toBe(true);
    expect(disabled(review({ understood: true, noticed: true, locked: true, password: "x" }), make)).toBe(false);
  });

  it("asks nothing more when the service has no notice", () => {
    const html = review({ plan: plan(NONE), understood: true });
    expect((html.match(/type="checkbox"/g) ?? []).length).toBe(1);
    expect(disabled(html, en["vaults.make_the_vault"])).toBe(false);
  });

  it("shows a notice it does not know as the service wrote it, and has it confirmed too", () => {
    const other = plan({ notice: "Something new about vaults.", notice_code: "something_new" });
    expect(text(review({ plan: other }))).toContain("Something new about vaults.");
    expect(disabled(review({ plan: other, understood: true }), en["vaults.make_the_vault"])).toBe(true);
    expect(disabled(review({ plan: other, understood: true, noticed: true }), en["vaults.make_the_vault"])).toBe(false);
  });

  it("says it in every language, with the name of the signature scheme as it is", async () => {
    for (const code of LANGUAGE_CODES) {
      await loadLanguage(code);
      setLanguage(code);
      const shown = text(review());
      for (const key of ["vaults.notice_keys_not_rescuable", "vaults.notice_keys_not_rescuable_confirm"] as const) {
        expect(shown, `${code} ${key}`).toContain(t(key));
        expect(t(key), `${code} ${key}`).toContain("ML-DSA-65");
        if (code !== "en") expect(t(key), `${code} ${key}`).not.toBe(en[key]);
      }
    }
  });
});

describe("the terms, before a vault is made", () => {
  it("are written out as they will be sent: the block and its approximate date", () => {
    // 60 blocks past the tip and a year typed wrong read the same in a box of digits, and not in a date.
    const near = text(review({ request: { ...LOCKED, unlock_height: 1_060 } }));
    expect(near).toContain(`Locked until block ${figure(1_060)}, about `);
    const year = new Date(Date.now() + 200 * 365.25 * 86_400_000).getUTCFullYear();
    const far = text(review({ request: { ...LOCKED, unlock_height: 1_000 + 200 * 525_960 } }));
    expect(far).toMatch(new RegExp(`Locked until block ${figure(105_193_000)}, about .*${year}`));
  });

  it("are written out for a recovery vault: the blocks and about how long they take", () => {
    // 30 blocks, taken for 30 days.
    const request: VaultRequest = { kind: "recovery", amount: "2.5", delay_blocks: 30, recovery_key: "ltrkey1.regtest.0.abc.0123" };
    expect(text(review({ plan: plan({ kind: "recovery" }), request }))).toContain("The recovery key can claim after 30 blocks without movement (about 30 minutes)");
  });

  it("say how often to renew, and warn of a short wait", () => {
    const request = (delay_blocks: number): VaultRequest => ({ kind: "recovery", amount: "2.5", delay_blocks, recovery_key: "ltrkey1.regtest.0.abc.0123" });
    const shown = (r: VaultRequest) => text(review({ plan: plan({ kind: r.kind }), request: r }));
    expect(shown(request(43_200))).toContain(en["vaults.renew_this_often"]);
    expect(shown(request(43_200))).not.toContain("This wait is short");
    expect(shown(request(1_440))).toContain("This wait is short (about 24 hours).");
    expect(text(review())).not.toContain(en["vaults.renew_this_often"]);
  });
});

describe("a vault in the list", () => {
  const INFO: VaultInfo = {
    ...NOTICE,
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
    vaults: [],
  };
  const VAULT: Vault = {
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
  };
  const card = (v: Partial<Vault>, info: Partial<VaultInfo> = {}) => text(render(createElement(VaultCard, { v: { ...VAULT, ...v }, info: { ...INFO, ...info }, locked: false })));

  it("says that the recovery sheet is missing after a restore from the words, and what to do", () => {
    const missing = en["vaults.sheet_missing"];
    expect(card({ sheet_available: false })).toContain(missing);
    expect(card({})).not.toContain(missing);
    // Nothing to find once it is empty, and the recovery key's holder came by the sheet.
    expect(card({ sheet_available: false, state: "closed", coin_count: 0, total_units: 0, confirmed_units: 0 })).not.toContain(missing);
    expect(card({ sheet_available: false, role: "recovery" })).not.toContain(missing);
  });

  it("says that a renewal still waits for a block, and offers to replace it", () => {
    // Its coins count as spent, so nothing else on the card says that the recovery key's wait goes on.
    const waits: Partial<Vault> = { state: "pending", confirmed_units: 0, pending_units: 300_000_000, spend_pending: true, pending_spends: ["cd".repeat(32)] };
    const said = en["vaults.spend_waits"];
    const shown = card(waits);
    expect(shown).toContain(said);
    expect(card(waits, { rescanning: true })).toContain(en["vaults.spend_waits_renew"]);
    expect(shown).toContain(en["vaults.action_renew"]);
    expect(shown).toContain(en["vaults.action_close"]);
    expect(shown).not.toContain(en["vaults.state_pending"]);
    expect(card({ ...waits, spend_pending: false, pending_spends: [] })).toContain(en["vaults.state_pending"]);
    expect(card({ pending_spends: [] })).not.toContain(said);
    // The holder of the recovery key can send its claim again; a locked vault has no recovery key.
    expect(card({ ...waits, role: "recovery" })).not.toContain(said);
    expect(card({ ...waits, role: "recovery" })).toContain(en["vaults.action_claim"]);
    expect(card({ ...waits, kind: "locked" })).not.toContain(said);
  });

  it("tells the owner that the recovery key's holder is taking the coins, and what became of it", () => {
    const claims: Partial<Vault> = { state: "pending", coin_count: 0, confirmed_units: 0, total_units: 0, spend_pending: true, claim_pending: true, pending_spends: ["cd".repeat(32)] };
    for (const role of ["owner", "watch"] as const) {
      const shown = card({ ...claims, role });
      expect(shown).toContain(en["vaults.claim_waits"]);
      expect(card({ ...claims, role }, { rescanning: true })).toContain(en["vaults.claim_waits_renew"]);
      expect(shown).not.toContain(en["vaults.spend_waits"]);
      expect(shown).toContain(en["vaults.action_renew"]);
      expect(shown).toContain(en["vaults.action_close"]);
    }
    expect(card({ ...claims, role: "recovery" })).not.toContain(en["vaults.claim_waits"]);
    expect(card({ state: "closed", coin_count: 0, claimed_by_recovery_key: true })).toContain(en["vaults.state_claimed"]);
    expect(card({})).not.toContain(en["vaults.state_claimed"]);
  });

  it("warns that the recovery key can claim now, and says how often to renew", () => {
    const now = en["vaults.the_recovery_key_can_claim_now"];
    expect(card({ state: "claimable_by_recovery_key", claimable_now_units: 300_000_000 })).toContain(now);
    expect(card({ state: "claimable_by_recovery_key", claimable_now_units: 300_000_000 }, { rescanning: true })).toContain(en["vaults.the_recovery_key_can_claim_now_renew"]);
    // A part of it: how much, and when the rest can be claimed.
    const part = card({ state: "claimable_by_recovery_key", claimable_now_units: 6_000 });
    expect(part).toContain("The recovery key can claim 0.00006 LTR of the 3 LTR in this vault now.");
    expect(part).toContain("The recovery key can claim from block 125");
    expect(part).not.toContain(now);
    expect(card({})).not.toContain(now);
    expect(card({ role: "recovery", state: "claimable", claimable_now_units: 1 })).not.toContain(now);
    const often = en["vaults.renew_this_often"];
    expect(card({})).toContain(often);
    expect(card({ coin_count: 0, state: "closed" })).not.toContain(often);
    expect(card({ role: "recovery" })).not.toContain(often);
    expect(card({ kind: "locked", unlock_height: 500 })).not.toContain(often);
  });

  it("shows an address only once a block has held the vault's coins", () => {
    const no = en["vaults.do_not_pay_the_address"];
    expect(card({})).toContain("rlt1example");
    expect(card({})).not.toContain(no);
    for (const state of ["waiting_for_funds", "pending", "funding_dropped"] as const) {
      const shown = card({ state, funded: false });
      expect(shown, state).not.toContain("rlt1example");
      expect(shown, state).toContain(no);
      expect(shown.includes(en["vaults.funding_dropped"]), state).toBe(state === "funding_dropped");
    }
  });

  it("gives no date and calls no amount certain while the wallet is behind or still looks for vaults", () => {
    const shown = card({ claimable_from: 125 }, { catching_up: true });
    expect(shown).toContain("The recovery key can claim this vault from block 125.");
    expect(shown).not.toContain("about Dec");
    expect(shown).toContain(en["vaults.in_the_vault_checking"]);
    const scan = { state: "scanning" as const, from: 1, next: 1, end: 900, stopped_at: 1 };
    expect(card({}, { scan })).toContain(en["vaults.in_the_vault_checking"]);
    expect(card({}, { scan: { state: "done", from: 1 } })).not.toContain(en["vaults.in_the_vault_checking"]);
    const notice = (info: Partial<VaultInfo>) => text(render(createElement(UncertainNotice, { info: { ...INFO, ...info } })));
    expect(notice({ scan })).toContain(en["vaults.scan_stopped"].replace("{height}", "1"));
    expect(notice({})).toBe("");
  });

  it("offers no new vault while the wallet is behind the chain", () => {
    const create = (info: Partial<VaultInfo>) => render(createElement(CreateVault, { info: { ...INFO, ...info }, locked: false, onSheetPending: noop }));
    expect(create({})).toContain(en["vaults.check_dry_run"]);
    expect(create({ catching_up: true })).not.toContain(en["vaults.check_dry_run"]);
    expect(text(create({ catching_up: true }))).toContain(en["err.wallet_not_synced"]);
  });
});

describe("before a spend of a vault is sent", () => {
  const form = (over: Partial<Parameters<typeof SpendForm>[0]> = {}) =>
    render(
      createElement(SpendForm, {
        action: "renew",
        plan: null,
        address: "",
        feeRate: "",
        highFee: false,
        allowHighFee: false,
        locked: false,
        watchOnly: false,
        busy: false,
        password: "",
        onAddress: noop,
        onFeeRate: noop,
        onAllowHighFee: noop,
        onPassword: noop,
        onPlan: noop,
        onCancel: noop,
        onSubmit: noop,
        ...over,
      }),
    );

  it("has a field for the fee rate, whichever action it is", () => {
    for (const action of ["close", "renew", "claim"] as const) {
      const shown = text(form({ action }));
      expect(shown, action).toContain(en["savings.fee_rate_units_per_vbyte"]);
      expect(shown.includes(en["vaults.leave_empty_for_a_new_address"]), action).toBe(action !== "renew");
    }
  });

  it("offers to allow a high fee only once the wallet has refused one", () => {
    expect(form()).not.toContain('type="checkbox"');
    const asked = form({ highFee: true });
    expect(asked).toContain('type="checkbox"');
    expect(text(asked)).toContain(en["send.allow_a_high_fee_for_this"].trim());
  });
});

describe("before this wallet's recovery key is given", () => {
  it("shows the notice and gives the key only once it is confirmed", () => {
    const html = render(createElement(MyRecoveryKey, { info: NOTICE, locked: false }));
    expect(text(html)).toContain(en["vaults.notice_keys_not_rescuable"]);
    expect(disabled(html, en["vaults.show_my_recovery_key"])).toBe(true);
  });

  it("offers the key at once when there is no notice", () => {
    const html = render(createElement(MyRecoveryKey, { info: NONE, locked: false }));
    expect(html).not.toContain('type="checkbox"');
    expect(disabled(html, en["vaults.show_my_recovery_key"])).toBe(false);
  });
});
