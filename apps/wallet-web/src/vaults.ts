// Vaults (docs/WALLET.md, "Vaults"; SPEC [WAL-15]): coins on a policy-tree output that only the
// owner can spend after a height ("locked"), or that the owner can spend at any time and a
// recovery key can claim after some blocks without movement ("recovery"). The calls of the wallet
// API, and what the page says about a vault and its times, kept here so they can be tested.

import { formatDateL, formatNumber, formatUnitL } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { rpc } from "./api";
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
  /** A locked vault's height. */
  unlock_height?: number;
  /** A recovery vault's wait, in blocks without movement. */
  delay_blocks?: number;
} & Amounts<"total" | "confirmed" | "pending" | "claimable_now">;

/** `getvaultinfo`. */
export interface VaultInfo {
  available: boolean;
  reason: string | null;
  reason_code: string | null;
  network: string;
  main_switch: boolean;
  block_seconds: number;
  tip: number | null;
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

export type VaultPlan = { dry_run: true; kind: VaultKind; fee_rate: number; tip: number | null; recovery_fingerprint: string | null } & Amounts<"amount" | "fee">;

/** A recovery sheet as `getvaultsheet` gives it: the sheet, its text for a file, and a name for the file. */
export interface SheetReply {
  sheet: Record<string, unknown>;
  text: string;
  file_name: string;
  address: string | null;
  owner_fingerprint: string | null;
  recovery_fingerprint: string | null;
  checksum: string;
  /** `createvault` only: where the service wrote the sheet before it sent the funding (null where it has no wallet directory, as in the browser wallet). */
  file?: string | null;
}

export type VaultMade = { dry_run: false; txid: string; address: string; vault: Vault; sheet?: SheetReply } & Amounts<"fee">;

export type VaultSpend = {
  action: VaultAction;
  vault: string;
  coins: number;
  /** Coins that did not fit in one standard transaction: the same action again takes them. */
  coins_left: number;
  /** Coins left out because each is worth less than its own fee at this rate. */
  coins_uneconomic: number;
  destination: string;
  fee_rate: number;
  dry_run: boolean;
  /** A watch-only wallet's run: the unsigned PSLT, for the owner's wallet to sign. */
  pslt?: string;
  complete?: boolean;
  txid?: string;
} & Amounts<"total" | "fee" | "amount">;

export interface RecoveryKey {
  key: string;
  index: number;
  fingerprint: string;
  path: string;
}

export const vaults = {
  info: () => rpc<VaultInfo>("getvaultinfo"),
  plan: (r: VaultRequest) => rpc<VaultPlan>("createvault", { ...r, dry_run: true }),
  create: (r: VaultRequest) => rpc<VaultMade>("createvault", { ...r, dry_run: false }),
  planSpend: (vault: string, action: VaultAction, address?: string, feeRate?: number) =>
    rpc<VaultSpend>("spendvault", spendParams(vault, action, address, feeRate, true)),
  spend: (vault: string, action: VaultAction, address?: string, feeRate?: number) =>
    rpc<VaultSpend>("spendvault", spendParams(vault, action, address, feeRate, false)),
  sheet: (vault: string) => rpc<SheetReply>("getvaultsheet", { vault }),
  importSheet: (sheet: string) => rpc<{ vault: Vault; rescan_from: number | null }>("importvaultsheet", { sheet }),
  recoveryKey: (fresh = false) => rpc<RecoveryKey>("getvaultrecoverykey", { new: fresh }),
};

function spendParams(vault: string, action: VaultAction, address: string | undefined, feeRate: number | undefined, dryRun: boolean) {
  return {
    vault,
    action,
    ...(address !== undefined && address.trim() !== "" ? { address: address.trim() } : {}),
    ...(feeRate !== undefined ? { fee_rate: feeRate } : {}),
    dry_run: dryRun,
  };
}

/** Whether the Vaults page is offered: not in the Android app, where it has not been tested on a phone (docs/WALLET.md, "Vaults"). */
export function vaultsOffered(): boolean {
  return !inAndroidApp();
}

/** The key of `getvaultinfo` in the query cache, shared by the rail and the page. */
export const VAULT_INFO_KEY = ["vaults", "info"];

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
  });
}

/** About how long `blocks` blocks take at `spacing` seconds a block, in the reader's language. */
export function approxTime(blocks: number, spacing: number): string {
  const seconds = Math.max(0, blocks) * spacing;
  if (seconds < 60) return t("confirm.about_seconds", { count: seconds });
  const minutes = Math.round(seconds / 60);
  if (minutes < 90) return t("confirm.about_minutes", { count: minutes });
  const hours = Math.round(minutes / 60);
  if (hours < 48) return t("confirm.about_hours", { count: hours });
  return t("vaults.about_time", { time: formatUnitL(currentLocale(), Math.round(hours / 24), "day") });
}

/** About when block `height` comes, with the chain at `tip` now (`nowSeconds`). */
export function approxDate(height: number, tip: number, spacing: number, nowSeconds: number = Date.now() / 1000): string {
  return formatDateL(currentLocale(), Math.round(nowSeconds + Math.max(0, height - tip) * spacing));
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
  if (f.feeRate.trim() !== "") {
    const rate = whole(f.feeRate);
    if (rate === null || rate < 1) return { error: t("savings.the_fee_rate_is_a_whole") };
    request.fee_rate = rate;
  }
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

/** The state of a vault in words. */
export function stateLabel(state: VaultStateName): string {
  switch (state) {
    case "waiting_for_funds":
      return t("vaults.state_waiting_for_funds");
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

/** What a vault's terms say, with the approximate time: "Locked until block 1 200 (about …)" or
 * "The recovery key can claim after 4 320 blocks without movement (about 3 days)". */
export function termsText(v: Vault, spacing: number, nowSeconds?: number): string {
  if (v.kind === "locked") {
    const height = v.unlock_height ?? 0;
    return height <= v.tip
      ? t("vaults.unlocked_since_block", { height: formatNumber(height) })
      : t("vaults.locked_until_block", { height: formatNumber(height), date: approxDate(height, v.tip, spacing, nowSeconds) });
  }
  const delay = v.delay_blocks ?? 0;
  return t("vaults.recovery_after_blocks", { blocks: formatNumber(delay), time: approxTime(delay, spacing) });
}

/** When the recovery key can claim next, in words, or null when it cannot (no coins, or now). */
export function claimText(v: Vault, spacing: number, nowSeconds?: number): string | null {
  if (v.kind !== "recovery" || v.claimable_from === null || v.claimable_now_units > 0) return null;
  return t("vaults.claimable_from_block", {
    height: formatNumber(v.claimable_from),
    date: approxDate(v.claimable_from, v.tip, spacing, nowSeconds),
  });
}

/** The actions this wallet can take on a vault now. */
export function actionsFor(v: Vault): VaultAction[] {
  if (v.confirmed_units === 0) return [];
  // The owner's wallet, or a watch-only wallet that follows the owner's side, spends with the owner's
  // key; only the wallet that holds the recovery key claims.
  if (v.role === "recovery") return v.claimable_now_units > 0 ? ["claim"] : [];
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
 * The notes under a vault spend's plan or result: the coins that did not fit in one transaction, the coins left
 * in the vault as worth less than their own fee, and, for a renewal that leaves any coin behind, the warning
 * (`warn`) that the wait did not restart for those coins, so the recovery key's holder can still claim them.
 */
export function spendNotes(s: Pick<VaultSpend, "action" | "coins_left" | "coins_uneconomic">): { text: string; warn: boolean }[] {
  const notes: { text: string; warn: boolean }[] = [];
  if (s.coins_left > 0) notes.push({ text: t("vaults.coins_left", { n: formatNumber(s.coins_left) }), warn: false });
  if (s.coins_uneconomic > 0) notes.push({ text: t("vaults.coins_uneconomic", { n: formatNumber(s.coins_uneconomic) }), warn: false });
  if (s.action === "renew" && notes.length > 0) notes.push({ text: t("vaults.renew_wait_not_restarted"), warn: true });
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
