// Vaults (docs/WALLET.md, "Vaults"; SPEC [WAL-15]): coins on a policy-tree output that only the
// owner can spend after a height ("locked"), or that the owner can spend at any time and a
// recovery key can claim after some blocks without movement ("recovery"). The calls of the wallet
// API, and what the page says about a vault and its times, kept here so they can be tested.

import { formatCoins, formatDateL, formatNumber, formatUnitL } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { ApiError, rpc } from "./api";
import { parseCoins } from "./amount";
import { currentLocale, t } from "./i18n/t";
import { inAndroidApp } from "./network";

/** An amount as the wallet API returns it: a decimal string plus `<name>_units`. */
type Amounts<K extends string> = { [P in K]: string } & { [P in K as `${P}_units`]: number };

export type VaultKind = "locked" | "recovery";
export type VaultRole = "owner" | "recovery" | "watch";
export type VaultAction = "close" | "renew" | "claim";
export type VaultStateName =
  | "waiting_for_funds"
  | "funding_dropped"
  | "closed"
  | "pending"
  | "locked"
  | "spendable"
  | "claimable"
  | "waiting"
  | "claimable_by_recovery_key"
  | "active";

export type VaultCoin = { outpoint: string; height: number | null; claimable_from: number | null } & Amounts<"value">;

export type Vault = {
  id: string;
  address: string | null;
  kind: VaultKind;
  role: VaultRole;
  label: string;
  index: number;
  created_height: number;
  state: VaultStateName;
  tip: number;
  owner_can_spend: boolean;
  claimable_from: number | null;
  all_claimable_from: number | null;
  coin_count: number;
  coins: VaultCoin[];
  sheet_available: boolean;
  txids: string[];
  /** Whether a block has ever held coins of the vault. Until then its address is not shown: a payment to it by hand would not be found from the words. */
  funded: boolean;
  /** Whether a payment out of the vault waits for a block, this wallet's or not. */
  spend_pending: boolean;
  /** Whether that payment is the recovery key's claim. */
  claim_pending: boolean;
  /** Whether a block holds a claim of its coins: `claimed` is their value. */
  claimed_by_recovery_key: boolean;
  /** Whether the owner took coins out, in a block: a claim then took only a part. */
  closed_by_owner: boolean;
  /** Spends that wait for a block and that this wallet can replace at a higher fee. */
  pending_spends?: string[];
  /** A locked vault's height. */
  unlock_height?: number;
  /** A recovery vault's wait, in blocks without movement. */
  delay_blocks?: number;
} & Amounts<"total" | "confirmed" | "pending" | "claimable_now" | "claimed">;

/**
 * What a person is told, and confirms, before a vault is made or a recovery key is given: `getvaultinfo`, `createvault`
 * and `getvaultrecoverykey` carry it, the text in English and a code that names it.
 */
export interface VaultNotice {
  notice?: string | null;
  notice_code?: string | null;
}

/** The one-time look through the wallet's earlier blocks for its vaults: `stopped_at` is the block the node did not give. */
export type VaultScan = { state: "scanning"; from: number; next: number; end: number; stopped_at: number | null } | { state: "done"; from: number };

/** `getvaultinfo`. */
export interface VaultInfo extends VaultNotice {
  available: boolean;
  reason: string | null;
  reason_code: string | null;
  network: string;
  main_switch: boolean;
  block_seconds: number;
  tip: number | null;
  /** The wallet or its node is behind the chain, or reads blocks again: no date can be worked out, and coins may be missing. */
  catching_up: boolean;
  /** The wallet reads blocks again, or a restored one for the first time: it hands out no address, so it renews and does not close to one of its own. */
  rescanning?: boolean;
  scan: VaultScan | null;
  wallet_kind: "hd" | "watchonly" | "multisig";
  max_delay_blocks: number;
  vaults: Vault[];
  total_units?: number;
}

export interface VaultRequest {
  kind: VaultKind;
  amount: string;
  unlock_height?: number;
  delay_blocks?: number;
  recovery_key?: string;
  fee_rate?: number;
  label?: string;
}

export type VaultPlan = VaultNotice & { dry_run: true; kind: VaultKind; fee_rate: number; tip: number | null; recovery_fingerprint: string | null } & Amounts<"amount" | "fee">;

/** A recovery sheet as `getvaultsheet` gives it: the sheet, its text for a file, and a name for the file. */
export interface SheetReply {
  sheet: Record<string, unknown>;
  text: string;
  file_name: string;
  address: string | null;
  owner_fingerprint: string | null;
  recovery_fingerprint: string | null;
  /** 40 digits, as the two fingerprints. */
  checksum: string;
  /** `createvault` only: where the service wrote the sheet before it sent the funding (null where it has no wallet directory, as in the browser wallet). */
  file?: string | null;
}

export type VaultMade = { dry_run: false; txid: string; address: string; vault: Vault; sheet?: SheetReply } & Amounts<"fee">;

export type VaultSpend = {
  action: VaultAction;
  vault: string;
  coins: number;
  /** Coins that did not fit in one standard transaction, or would have made it dearer: the same action again takes them. */
  coins_left: number;
  /** Claims that wait for a block and that this spend does not take the place of: the same action again answers the next ones. */
  claims_left: number;
  /** Waiting claims that cost more to stop than their coins are worth. */
  claims_too_dear: number;
  /** Coins left out because each is worth less than its own fee at this rate. */
  coins_uneconomic: number;
  /** Coins left out because they are block rewards that have not matured yet. */
  coins_immature: number;
  /** The vault's spends, still waiting for a block, that this one takes the place of. */
  replaces: string[];
  destination: string;
  fee_rate: number;
  /** The rate it was planned at: a replacement can raise it (`fee_rate`), and a run asks for this one again. */
  asked_fee_rate: number;
  /** Whether it was planned as a replacement of what waits. */
  replace: boolean;
  dry_run: boolean;
  /** A watch-only wallet's run: the unsigned PSLT, for the owner's wallet to sign. */
  pslt?: string;
  complete?: boolean;
  txid?: string;
} & Amounts<"total" | "fee" | "amount">;

/** What importing a sheet would do: the first block the wallet reads again and how many, and whether that has to be confirmed. */
export interface SheetPlan {
  dry_run: true;
  vault_id: string;
  known: boolean;
  rescan_from: number | null;
  rescan_blocks: number;
  confirm: boolean;
  /** The check code the wallet works out from the sheet, all 40 digits. */
  checksum: string;
  /** Whether the sheet itself has only the first 16 of them, as an earlier version wrote it. */
  short_checksum: boolean;
}

export interface RecoveryKey extends VaultNotice {
  key: string;
  index: number;
  fingerprint: string;
  path: string;
}

export const vaults = {
  info: () => rpc<VaultInfo>("getvaultinfo"),
  plan: (r: VaultRequest) => rpc<VaultPlan>("createvault", { ...r, dry_run: true }),
  /**
   * Make the vault a plan showed, at the plan's fee rate: the node's estimate may have moved since. `requestId` names
   * this one vault: sent again with it, the service answers with the same vault and never makes a second one.
   */
  createPlanned: (r: VaultRequest, plan: Pick<VaultPlan, "fee_rate">, requestId: string) =>
    rpc<VaultMade>("createvault", { ...r, fee_rate: plan.fee_rate, dry_run: false, request_id: requestId }),
  /** What an action on `v` would take and pay. A payment out of the vault that waits for a block is replaced: two cannot both count. */
  planSpend: (v: Pick<Vault, "id" | "pending_spends">, action: VaultAction, o: SpendOptions = {}) =>
    rpc<VaultSpend>("spendvault", {
      vault: v.id,
      action,
      ...(o.address !== undefined && o.address.trim() !== "" ? { address: o.address.trim() } : {}),
      ...(o.feeRate !== undefined ? { fee_rate: o.feeRate } : {}),
      ...(spendWaits(v) ? { replace: true } : {}),
      ...(o.allowHighFee ? { allow_high_fee: true } : {}),
      dry_run: true,
    }),
  /**
   * Send the spend a plan showed: to the address it named (a renewal pays the vault itself), for no more than its fee
   * and for no fewer coins. Anything else is refused by the service ([`planIsStale`]), and nothing is sent.
   */
  spendPlanned: (plan: Pick<VaultSpend, "vault" | "action" | "destination" | "asked_fee_rate" | "replace" | "fee" | "total">, allowHighFee = false) =>
    rpc<VaultSpend>("spendvault", {
      vault: plan.vault,
      action: plan.action,
      ...(plan.action === "renew" ? {} : { address: plan.destination }),
      fee_rate: plan.asked_fee_rate,
      ...(plan.replace ? { replace: true } : {}),
      ...(allowHighFee ? { allow_high_fee: true } : {}),
      confirmed_fee: plan.fee,
      confirmed_total: plan.total,
      dry_run: false,
    }),
  sheet: (vault: string) => rpc<SheetReply>("getvaultsheet", { vault }),
  planImport: (sheet: string) => rpc<SheetPlan>("importvaultsheet", { sheet, dry_run: true }),
  /** `confirmedFrom`: the block a person agreed to read from again, where the plan asked for that. */
  importSheet: (sheet: string, confirmedFrom?: number) =>
    rpc<{ vault: Vault; rescan_from: number | null }>("importvaultsheet", { sheet, ...(confirmedFrom !== undefined ? { confirmed_from: confirmedFrom } : {}) }),
  recoveryKey: (fresh = false) => rpc<RecoveryKey>("getvaultrecoverykey", { new: fresh }),
};

/**
 * Whether a run was refused because the spend is no longer the one its plan showed: it costs more, or a claim or another
 * payment out of the vault came in between. Nothing was sent, and it has to be planned again.
 */
export function planIsStale(e: unknown): boolean {
  return e instanceof ApiError && (e.reason === "vault_fee_rose" || e.reason === "vault_spend_changed");
}

/** What a person chose for a spend of a vault; what is left out, the wallet chooses. */
export interface SpendOptions {
  address?: string;
  feeRate?: number;
  /** Pay a fee above the wallet's own limit. */
  allowHighFee?: boolean;
}

/** A new name for one payment, so that sending it twice cannot make it twice. */
export function newRequestId(): string {
  return [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** The fee rate typed into a field: undefined when it is empty (the node's estimate), null when it is not one. */
export function typedFeeRate(text: string): number | undefined | null {
  if (text.trim() === "") return undefined;
  const rate = whole(text);
  return rate === null || rate < 1 ? null : rate;
}

/** Whether the Vaults page is offered: not in the Android app, where it has not been tested on a phone (docs/WALLET.md, "Vaults"). */
export function vaultsOffered(): boolean {
  return !inAndroidApp();
}

/** The key of `getvaultinfo` in the query cache, shared by the rail and the page. */
export const VAULT_INFO_KEY = ["vaults", "info"];

/** How often it is asked again: a claim or a wait's end does not always change the balance, which refreshes the rest. */
export const VAULT_POLL_MS = 15_000;

/** Whether the rail lists the Vaults page: only on an answer that says vaults are available (none yet, an error, or the main network's refusal leave it out). */
export function vaultsListed(info: Pick<VaultInfo, "available"> | undefined): boolean {
  return info?.available === true;
}

/**
 * `getvaultinfo`, once for the rail and the page. Never asked in the Android app (`vaultsOffered`) nor in the
 * browser wallet (keys in the page, no wallet service: it has no vaults). The rail lists Vaults only when the
 * answer says they are available, so a network where they are refused shows no entry for them.
 */
export function useVaultInfo(enabled = true) {
  return useQuery({
    queryKey: VAULT_INFO_KEY,
    queryFn: vaults.info,
    enabled: enabled && vaultsOffered() && import.meta.env.VITE_WALLET_BACKEND !== "browser",
    refetchInterval: VAULT_POLL_MS,
  });
}

/**
 * About how long `blocks` blocks take at `spacing` seconds a block, in the reader's language. Rounded down, and in hours
 * up to three days: whoever plans a renewal by it is early rather than late.
 */
export function approxTime(blocks: number, spacing: number): string {
  const seconds = Math.max(0, blocks) * spacing;
  if (seconds < 60) return t("confirm.about_seconds", { count: seconds });
  const minutes = Math.floor(seconds / 60);
  if (minutes < 90) return t("confirm.about_minutes", { count: minutes });
  const hours = Math.floor(minutes / 60);
  if (hours <= 72) return t("confirm.about_hours", { count: hours });
  return t("vaults.about_time", { time: formatUnitL(currentLocale(), Math.floor(hours / 24), "day") });
}

/** About when block `height` comes, with the chain at `tip` now (`nowSeconds`), rounded down. */
export function approxDate(height: number, tip: number, spacing: number, nowSeconds: number = Date.now() / 1000): string {
  return formatDateL(currentLocale(), Math.floor(nowSeconds + Math.max(0, height - tip) * spacing));
}

/** The first height expected after `date` (`YYYY-MM-DD`, midnight UTC), or null for a date that is
 * not after now. */
export function heightForDate(date: string, tip: number, spacing: number, nowSeconds: number = Date.now() / 1000): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  if (!m) return null;
  const at = Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])) / 1000;
  if (!Number.isFinite(at) || at <= nowSeconds) return null;
  return tip + Math.ceil((at - nowSeconds) / spacing);
}

export interface VaultForm {
  kind: VaultKind;
  amount: string;
  /** "date" or "height": how a locked vault's unlock is given. */
  unlockBy: "date" | "height";
  date: string;
  height: string;
  delay: string;
  recoveryKey: string;
  feeRate: string;
  label: string;
}

const whole = (v: string): number | null => (/^\d+$/.test(v.trim()) ? Number(v.trim()) : null);

/** The request for the form, or what is wrong with it. */
export function vaultRequest(f: VaultForm, tip: number, spacing: number, maxDelay: number, nowSeconds?: number): { request: VaultRequest } | { error: string } {
  const amount = parseCoins(f.amount);
  if (!amount.ok) return { error: amount.error };
  const request: VaultRequest = { kind: f.kind, amount: amount.text };
  const rate = typedFeeRate(f.feeRate);
  if (rate === null) return { error: t("savings.the_fee_rate_is_a_whole") };
  if (rate !== undefined) request.fee_rate = rate;
  if (f.label.trim() !== "") request.label = f.label.trim();
  if (f.kind === "locked") {
    const height = f.unlockBy === "date" ? heightForDate(f.date, tip, spacing, nowSeconds) : whole(f.height);
    if (height === null) return { error: f.unlockBy === "date" ? t("vaults.choose_a_date_after_today") : t("vaults.the_height_is_a_whole_number") };
    if (height <= tip) return { error: t("err.vault_height_passed", { tip: formatNumber(tip) }) };
    request.unlock_height = height;
  } else {
    const delay = whole(f.delay);
    if (delay === null || delay < 1 || delay > maxDelay) return { error: t("err.vault_delay_out_of_range", { max: formatNumber(maxDelay) }) };
    if (f.recoveryKey.trim() === "") return { error: t("err.vault_recovery_key_missing") };
    request.delay_blocks = delay;
    request.recovery_key = f.recoveryKey.trim();
  }
  return { request };
}

/** The unlock height or the delay the form gives so far, each only when it is one the wallet would take. */
export function termsOf(f: VaultForm, tip: number, spacing: number, maxDelay: number, nowSeconds?: number): { height?: number; delay?: number } {
  if (f.kind === "locked") {
    const height = f.unlockBy === "date" ? heightForDate(f.date, tip, spacing, nowSeconds) : whole(f.height);
    return height !== null && height > tip ? { height } : {};
  }
  const delay = whole(f.delay);
  return delay !== null && delay >= 1 && delay <= maxDelay ? { delay } : {};
}

/**
 * The notice of an answer in the reader's language, with the sentence its box is ticked under; null when the answer
 * carries none. A notice this wallet has no text for is shown as the service wrote it, and is confirmed all the same.
 */
export function noticeOf(a: VaultNotice): { text: string; confirm: string } | null {
  if (a.notice_code === "vault_keys_not_rescuable") {
    return { text: t("vaults.notice_keys_not_rescuable"), confirm: t("vaults.notice_keys_not_rescuable_confirm") };
  }
  return a.notice ? { text: a.notice, confirm: t("vaults.i_understand") } : null;
}

/** What happened to a vault, or is happening, in words: a claim, and a payment out of it that waits, before its state. */
export function vaultStateText(v: Pick<Vault, "state" | "spend_pending" | "claimed_by_recovery_key" | "closed_by_owner">): string {
  if (v.state === "closed" && v.claimed_by_recovery_key && !v.closed_by_owner) return t("vaults.state_claimed");
  if (v.state === "pending" && v.spend_pending) return t("savings.pending");
  return stateLabel(v.state);
}

/** The value the recovery key took when that is only a part of what the vault held, which its state does not say; 0 otherwise. */
export function claimedInPart(v: Pick<Vault, "state" | "closed_by_owner" | "claimed_units">): number {
  return v.state === "closed" && !v.closed_by_owner ? 0 : v.claimed_units;
}

/**
 * What the owner is told about a vault that no block has funded: not to pay its address by hand, and, only once the wallet
 * is certain that the funding was dropped, to make a new one. One that waits for its block would otherwise be made twice.
 */
export function fundingHint(v: Pick<Vault, "funded" | "role" | "state">, info: Pick<VaultInfo, "catching_up" | "scan">): string | null {
  if (v.funded || v.role !== "owner") return null;
  const dropped = v.state === "funding_dropped" && uncertainText(info) === null;
  return dropped ? `${t("vaults.funding_dropped")} ${t("vaults.do_not_pay_the_address")} ${t("vaults.make_a_new_vault")}` : t("vaults.do_not_pay_the_address");
}

/** The state of a vault in words. */
export function stateLabel(state: VaultStateName): string {
  switch (state) {
    case "waiting_for_funds":
      return t("vaults.state_waiting_for_funds");
    case "funding_dropped":
      return t("vaults.state_funding_dropped");
    case "closed":
      return t("vaults.state_closed");
    case "pending":
      return t("vaults.state_pending");
    case "locked":
      return t("vaults.state_locked");
    case "spendable":
      return t("vaults.state_spendable");
    case "claimable":
      return t("vaults.state_claimable");
    case "waiting":
      return t("vaults.state_waiting");
    case "claimable_by_recovery_key":
      return t("vaults.state_claimable_by_recovery_key");
    case "active":
      return t("vaults.state_active");
    default:
      return state;
  }
}

export function kindLabel(kind: VaultKind): string {
  return kind === "locked" ? t("vaults.kind_locked") : t("vaults.kind_recovery");
}

export function roleLabel(role: VaultRole): string {
  switch (role) {
    case "owner":
      return t("vaults.role_owner");
    case "recovery":
      return t("vaults.role_recovery");
    default:
      return t("vaults.role_watch");
  }
}

/**
 * What a vault's terms say, with the approximate time: "Locked until block 1 200 (about …)" or "The recovery key can
 * claim after 4 320 blocks without movement (about 72 hours)". `behind`: the wallet does not know the chain's tip yet, so
 * a height is given without a date.
 */
export function termsText(v: Pick<Vault, "kind" | "tip" | "unlock_height" | "delay_blocks">, spacing: number, nowSeconds?: number, behind = false): string {
  if (v.kind === "locked") {
    const height = v.unlock_height ?? 0;
    if (height > v.tip && behind) return t("err.vault_locked", { height: formatNumber(height) });
    return height <= v.tip
      ? t("vaults.unlocked_since_block", { height: formatNumber(height) })
      : t("vaults.locked_until_block", { height: formatNumber(height), date: approxDate(height, v.tip, spacing, nowSeconds) });
  }
  const delay = v.delay_blocks ?? 0;
  return t("vaults.recovery_after_blocks", { blocks: formatNumber(delay), time: approxTime(delay, spacing) });
}

/** When the recovery key can claim the next coins, in words, or null when none wait. What it can claim now is said apart ([`claimableNowText`]). */
export function claimText(v: Vault, spacing: number, nowSeconds?: number, behind = false): string | null {
  if (v.kind !== "recovery" || v.claimable_from === null) return null;
  if (behind) return t("err.vault_not_claimable_yet", { height: formatNumber(v.claimable_from) });
  return t("vaults.claimable_from_block", {
    height: formatNumber(v.claimable_from),
    date: approxDate(v.claimable_from, v.tip, spacing, nowSeconds),
  });
}

/** Whether a spend of the vault waits for a block, so that the same action would take its place. */
export function spendWaits(v: Pick<Vault, "pending_spends">): boolean {
  return (v.pending_spends ?? []).length > 0;
}

/** That the recovery key's holder is taking the coins, and what the owner can still do. */
export function claimWaitsText(info: Pick<VaultInfo, "rescanning">): string {
  return info.rescanning ? t("vaults.claim_waits_renew") : t("vaults.claim_waits");
}

/** That a payment out of the vault waits for a block, and how to replace it. */
export function spendWaitsText(info: Pick<VaultInfo, "rescanning">): string {
  return info.rescanning ? t("vaults.spend_waits_renew") : t("vaults.spend_waits");
}

/** That the recovery key can claim now, with the amount when that is only a part of what the vault holds; null when it cannot. */
export function claimableNowText(v: Pick<Vault, "claimable_now_units" | "total_units">, info: Pick<VaultInfo, "rescanning">): string | null {
  if (v.claimable_now_units <= 0) return null;
  if (v.claimable_now_units >= v.total_units) return info.rescanning ? t("vaults.the_recovery_key_can_claim_now_renew") : t("vaults.the_recovery_key_can_claim_now");
  const part = { amount: formatCoins(v.claimable_now_units), total: formatCoins(v.total_units) };
  return info.rescanning ? t("vaults.part_claimable_now_renew", part) : t("vaults.part_claimable_now", part);
}

/** A wait shorter than a week of blocks is warned about before the vault is made. */
const SHORT_WAIT_SECONDS = 7 * 86_400;

/** The warning for a wait that leaves the owner little time to renew; null for a longer one. */
export function shortWaitText(delay: number | undefined, spacing: number): string | null {
  if (delay === undefined || delay * spacing >= SHORT_WAIT_SECONDS) return null;
  return t("vaults.short_wait", { time: approxTime(delay, spacing) });
}

/** The key a warning about a vault is shown under. */
export interface VaultAlert {
  id: string;
  name: string;
  text: string;
}

/**
 * What the owner of a recovery vault has to know outside the Vaults page: the recovery key's claim is under way, its
 * holder can claim now, a renewal still waits for a block, or no more than a quarter of the wait is left. Where only
 * less than a tenth of the vault can be claimed now (dust that no renewal takes stays claimable for good), what is
 * said of the rest comes first. While the wallet is behind the chain it cannot tell how much is left, and says only
 * what it has seen.
 */
export function vaultAlerts(info: Pick<VaultInfo, "available" | "vaults" | "catching_up" | "rescanning" | "block_seconds"> | undefined, nowSeconds?: number): VaultAlert[] {
  if (!info?.available) return [];
  const alertFor = (v: Vault): string | null => {
    if (v.kind !== "recovery" || v.role === "recovery") return null;
    if (v.claim_pending) return claimWaitsText(info);
    const rest = spendWaits(v) ? spendWaitsText(info) : endsSoon(v);
    const now = claimableNowText(v, info);
    if (now === null || rest === null) return now ?? rest;
    return v.claimable_now_units * 10 < v.total_units ? `${rest} ${now}` : now;
  };
  const endsSoon = (v: Vault): string | null => {
    if (info.catching_up || v.claimable_from === null || v.delay_blocks === undefined) return null;
    if ((v.claimable_from - v.tip) * 4 > v.delay_blocks) return null;
    return t("vaults.wait_ends_soon", { height: formatNumber(v.claimable_from), date: approxDate(v.claimable_from, v.tip, info.block_seconds, nowSeconds) });
  };
  return info.vaults.flatMap((v) => {
    const text = alertFor(v);
    return text === null ? [] : [{ id: v.id, name: v.label !== "" ? v.label : kindLabel(v.kind), text }];
  });
}

/**
 * Why the amounts and states of the vaults are not certain yet, or null when they are: the wallet is behind the chain or
 * reads blocks again, or its one-time look through the earlier blocks is under way or has stopped at a block the node
 * does not give.
 */
export function uncertainText(info: Pick<VaultInfo, "catching_up" | "scan">): string | null {
  const scan = info.scan;
  if (scan?.state === "scanning" && scan.stopped_at !== null) return t("vaults.scan_stopped", { height: formatNumber(scan.stopped_at) });
  if (info.catching_up) return t("vaults.catching_up");
  if (scan?.state === "scanning") return t("vaults.scan_running", { next: formatNumber(scan.next), end: formatNumber(scan.end) });
  return null;
}

/** The line over a payment that was sent, with what became of it since. */
export function sentText(status: string | undefined, sent: string): string {
  return status === "dropped" ? t("vaults.sent_dropped") : sent;
}

/** The actions this wallet can take on a vault now. */
export function actionsFor(v: Vault): VaultAction[] {
  if (v.confirmed_units === 0 && !spendWaits(v)) return [];
  // The owner's wallet, or a watch-only wallet that follows the owner's side, spends with the owner's
  // key; only the wallet that holds the recovery key claims.
  if (v.role === "recovery") return v.claimable_now_units > 0 || spendWaits(v) ? ["claim"] : [];
  if (v.kind === "locked") return v.owner_can_spend ? ["close"] : [];
  return ["close", "renew"];
}

export function actionLabel(a: VaultAction): string {
  switch (a) {
    case "close":
      return t("vaults.action_close");
    case "renew":
      return t("vaults.action_renew");
    default:
      return t("vaults.action_claim");
  }
}

/**
 * The notes under a vault spend's plan or result: that it takes the place of one that waits for a block, the claims it
 * leaves unanswered (`warn`: they go through unless the same is done again) or that cost more to stop than their coins
 * are worth, the coins it does not move yet, the coins
 * left in the vault as worth less than their own fee, the mined coins that have not matured, and, for a renewal that
 * leaves any coin behind, the warning that the wait did not restart for those coins, so the recovery key's holder can
 * still claim them.
 */
export function spendNotes(
  s: Pick<VaultSpend, "action" | "claims_left" | "claims_too_dear" | "coins_left" | "coins_uneconomic" | "coins_immature" | "replaces">,
): { text: string; warn: boolean }[] {
  const notes: { text: string; warn: boolean }[] = [];
  if (s.replaces.length > 0) notes.push({ text: t("vaults.replaces_waiting"), warn: false });
  if (s.claims_left > 0) notes.push({ text: t("vaults.claims_left", { n: formatNumber(s.claims_left) }), warn: true });
  if (s.claims_too_dear > 0) notes.push({ text: t("vaults.claims_too_dear", { n: formatNumber(s.claims_too_dear) }), warn: true });
  if (s.coins_left > 0) notes.push({ text: t("vaults.coins_left", { n: formatNumber(s.coins_left) }), warn: false });
  if (s.coins_uneconomic > 0) notes.push({ text: t("vaults.coins_uneconomic", { n: formatNumber(s.coins_uneconomic) }), warn: false });
  if (s.coins_immature > 0) notes.push({ text: t("vaults.coins_immature", { n: formatNumber(s.coins_immature) }), warn: false });
  if (s.action === "renew" && s.coins_left + s.coins_uneconomic + s.coins_immature > 0) notes.push({ text: t("vaults.renew_wait_not_restarted"), warn: true });
  return notes;
}

/** Save `text` as a file named `name` (a recovery sheet). */
export function saveFile(name: string, text: string): void {
  const url = URL.createObjectURL(new Blob([text], { type: "application/json" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  // Later, not at once: WebKit reads the data after the click.
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
