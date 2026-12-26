// Swaps with a maker (docs/plans: swaps-design.md §8): the wallet service's swap calls and the pure helpers
// the swap screens share (countdowns, rates, the order of quotes, the Bitcoin address check, the words for
// each state). Amounts come as decimal strings plus `<name>_units` integers; LTR and BTC both have 8
// decimals, so the kit's amount helpers take either.

import { amountParts, type AmountParts, digitGroups, formatCoins, formatNumber, fractionGroups, groupDigits, NBSP } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { ApiError, Code, rpc } from "../api";
import { parseCoins } from "../amount";
import { toChecksumAddress } from "../eip55";
import { isReason, REASONS, reasonKey } from "../errorreason";
import { t } from "../i18n/t";

export type Direction =
  | "sell_ltr_for_btc"
  | "sell_btc_for_ltr"
  | "sell_ltr_for_eth"
  | "sell_eth_for_ltr"
  | "sell_ltr_for_usdc"
  | "sell_usdc_for_ltr";
export type Asset = "LTR" | "BTC" | "ETH" | "USDC";
export type Chain = "lataris" | "bitcoin" | "ethereum";

export interface Maker {
  name: string;
  url: string;
  source: "list" | "added";
}

export type UnavailableReason =
  | "not_active"
  | "no_bitcoin_sources"
  | "no_wallet"
  | "watch_only"
  | "no_ethereum_sources"
  | "no_ethereum_deployment"
  | "ethereum_unreachable";

export interface Pair {
  id: "btc" | "eth" | "usdc" | "usdt";
  asset: string;
  chain: string;
  available: boolean;
  /** Why it is not available (each Ethereum pair has its own). */
  reason?: UnavailableReason | null;
}

/** `getswapinfo` */
export interface SwapInfo {
  available: boolean;
  reason: UnavailableReason | null;
  network: string;
  bitcoin_network: "main" | "testnet" | "signet" | "regtest" | null;
  pairs: Pair[];
  makers: Maker[];
  /** Starting a swap needs the wallet unlocked. */
  locked: boolean;
  /** The wallet's database is encrypted: open swaps keep running while it is locked; after a restart they wait for the next unlock. */
  encrypted_db: boolean;
  /** The Bitcoin address prefix ("tb", "bcrt", "bc"). */
  btc_hrp: string;
  /** The Ethereum network of the Ethereum pairs ("sepolia", "anvil"). */
  ethereum_network?: string;
  /** The search for the swaps of a wallet restored from its words is not complete: a swap may be missing (English). */
  restore_note?: string | null;
}

/** One maker's signed quote (`getswapquotes`). */
export interface Quote {
  maker: Maker;
  quote: { bytes: string; signature: string };
  pay_asset: Asset;
  get_asset: Asset;
  pay: string;
  pay_units: number;
  pay_fee: string;
  pay_fee_units: number;
  maker_locks: string;
  maker_locks_units: number;
  get_fee: string;
  get_fee_units: number;
  get: string;
  get_units: number;
  /** LTR per 1 BTC, before fees. */
  rate: string;
  rate_units: number;
  /** LTR per 1 BTC after both networks' fees. */
  effective_rate: string;
  effective_rate_units: number;
  expires: number;
  /** Seconds left when the service answered. */
  expires_in: number;
  min: string;
  min_units: number;
  max: string;
  max_units: number;
  /** Ethereum pairs with a token: the ETH the swap address needs for gas, beside the token. */
  gas_eth?: string;
  gas_eth_units?: number;
}

export interface Quotes {
  direction: Direction;
  amount: string;
  amount_units: number;
  quotes: Quote[];
  /** A maker that gave no quote: its English words, the stable reason (docs/RPC.md, "Error reasons") and, for an amount outside what it takes, that range in units. */
  errors: { maker: Maker; error: string; reason?: string; min_units?: number; max_units?: number }[];
}

export type SwapState = "accepted" | "locked" | "claiming" | "done" | "refund_pending" | "refunding" | "refunded" | "lost" | "abandoned";
export type Next =
  | "send_deposit"
  | "fund"
  | "wait_maker_lock"
  | "wait_confirmations"
  | "claim"
  | "wait_claim"
  | "wait_refund_time"
  | "wait_refund"
  | "unlock"
  | "send_on"
  | "withdraw"
  | "confirm_amount"
  | "none";
export type AttentionCode =
  | "sources_disagree"
  | "tip_stale"
  | "waiting_for_deposit"
  | "maker_late"
  | "not_sent"
  | "lock_spent"
  | "unlock_needed"
  | "clock_off"
  | "refund_stuck"
  | "unattached_funds"
  | "fees_high"
  | "lock_too_small"
  | "owed"
  | "fee_capped"
  | "confirm_amount"
  | "other";

/** What the wallet did to speed up one of the swap's Lataris transactions (`getswap`'s `ltr_fees`). */
export interface LtrBump {
  time: number;
  kind: "lock" | "claim" | "refund";
  /** Sent again; replaced at a higher fee; a fee-paying payment from the lock's change; the fee reached the cap. */
  action: "rebroadcast" | "replaced" | "child" | "at_cap";
  txid: string;
  replaces: string | null;
  fee_units: number;
  fee_before_units: number;
  /** What the wallet's other coins paid (a lock's fee-paying payment), else 0. */
  from_wallet_units: number;
}

export interface Leg {
  chain: Chain;
  txid: string | null;
  confirmations: number;
  needed: number;
}

export interface Deposit {
  address: string;
  /** Bitcoin: the BTC to send. Ethereum: the ETH to send (the amount when selling ETH, and the gas). */
  at_least: string;
  at_least_units: number;
  received: string;
  received_units: number;
  /** Ethereum pairs: the asset of the swap ("ETH", "USDC"). */
  asset?: string;
  /** Selling a token: the token to send, and what arrived. */
  token_at_least?: string;
  token_at_least_units?: number;
  token_received?: string;
  token_received_units?: number;
}

/** `getswap`, and each row of `listswaps`. */
export interface SwapStatus {
  id: string;
  direction: Direction;
  state: SwapState;
  /** The step under way: 1 your lock, 2 the maker's lock, 3 your claim (done: 3). */
  step: 1 | 2 | 3;
  next: Next;
  maker: Maker;
  restored: boolean;
  created: number | null;
  pay_asset: Asset;
  get_asset: Asset;
  pay: string;
  pay_units: number;
  /** What the maker locks. */
  get: string;
  get_units: number;
  own_lock: Leg | null;
  /** Confirmations this wallet's lock needs before the maker locks. */
  own_lock_needed: number;
  maker_lock: Leg | null;
  /** Confirmations the maker's lock needs before the claim (known before it is made). */
  maker_lock_needed: number;
  claim: (Leg & { to: string }) | null;
  refund: Leg | null;
  refund_at: number;
  refund_in: number;
  refund_open: boolean;
  claim_window_in: number | null;
  lock_by: number;
  lock_by_in: number;
  fund_by: number;
  fund_by_in: number;
  deposit: Deposit | null;
  payout_address: string;
  attention: { code: AttentionCode; detail: string }[];
  can_cancel: boolean;
  can_refund_now: boolean;
  /** A swap found through the recovery words: `get` is the amount in the maker's lock, claimed only once
   * `confirmswap` confirms it. Absent from an older service. */
  can_confirm?: boolean;
  keys_in_memory: boolean;
  /** Ethereum pairs: the swap's own address, where the claim pays and deposits go. */
  swap_address?: string | null;
  /** Ethereum pairs: sending what the swap address holds on to the user's address once it ends. */
  sweep?: { to: string; txid: string | null; done: boolean } | null;
  /** Ethereum pairs: the contract holds coins for this swap (a payment it could not make): `withdrawswap`. */
  can_withdraw?: boolean;
  /** Every fee bump of the swap's Lataris transactions, oldest first. */
  ltr_fees?: LtrBump[];
  /** Bitcoin pairs: what the swap's deposit address holds (null when it has none to show). */
  deposit_left?: DepositLeft | null;
  /** Something at the deposit address may be moved now (`sweepswapdeposit`). */
  can_sweep?: boolean;
}

/** What a swap's Bitcoin deposit address holds (`getswap`'s `deposit_left`, Bitcoin pairs): amounts as decimal text with their `_units`. */
export interface DepositLeft {
  address: string;
  /** Everything there, confirmed or not. */
  total: string;
  total_units: number;
  /** What `sweepswapdeposit` may move now. */
  sweepable: string;
  sweepable_units: number;
  /** Why some of it waits (the first reason met), or null. */
  held: "unconfirmed" | "needed_to_fund" | "swap_output" | "sweep_pending" | null;
}

/** `sweepswapdeposit`: what was sent (after the fee), the fee, and whether it went out. */
export interface SweepResult {
  txid: string;
  amount: string;
  amount_units: number;
  fee: string;
  fee_units: number;
  /** Sent to the Bitcoin servers; false: stored, and the next call sends it again (`not_sent` says why). */
  sent: boolean;
  /** A sweep stored earlier, sent again instead of a new one. */
  again: boolean;
  not_sent: string | null;
}

export interface Restored {
  restored: number;
  deposits: { address: string; value: string; value_units: number; attached: boolean }[];
  /** What the search had to leave out, in English, when a Bitcoin server listed more than it reads. */
  note?: string;
}

export const swaps = {
  info: () => rpc<SwapInfo>("getswapinfo"),
  quotes: (direction: Direction, amount: string) => rpc<Quotes>("getswapquotes", { direction, amount }),
  /** `btcAddress`: where the claimed Bitcoin goes when selling LTR. `ethAddress`: the user's Ethereum address (Ethereum pairs). */
  start: (q: Quote, btcAddress?: string, ethAddress?: string) =>
    rpc<{ id: string; state: SwapState }>("startswap", {
      quote: q.quote,
      maker_url: q.maker.url,
      ...(btcAddress ? { btc_address: btcAddress } : {}),
      ...(ethAddress ? { eth_address: ethAddress } : {}),
    }),
  get: (id: string) => rpc<SwapStatus>("getswap", { id }),
  list: () => rpc<SwapStatus[]>("listswaps"),
  cancel: (id: string) => rpc<{ state: SwapState }>("cancelswap", { id }),
  refund: (id: string) => rpc<{ state: SwapState }>("refundswap", { id }),
  withdraw: (id: string) => rpc<{ state: SwapState }>("withdrawswap", { id }),
  /** The amount found in the maker's lock is the one agreed on. `amount`: `get` exactly as `getswap` gave it. */
  confirm: (id: string, amount: string) => rpc<{ confirmed: string }>("confirmswap", { id, amount }),
  /** Move what the deposit address holds and the swap does not need to `btcAddress`; `feeRate` in sat/vB (default: the servers' estimate). */
  sweep: (id: string, btcAddress: string, feeRate?: number) =>
    rpc<SweepResult>("sweepswapdeposit", { id, btc_address: btcAddress, ...(feeRate === undefined ? {} : { fee_rate: feeRate }) }),
  restore: () => rpc<Restored>("restoreswaps"),
  addMaker: (url: string, name?: string) => rpc<Maker>("addswapmaker", name ? { url, name } : { url }),
  removeMaker: (url: string) => rpc<null>("removeswapmaker", { url }),
};

/** The browser wallet (keys in the page, no wallet service): it has no swaps, they run in the app. Read
 * when called, so a test can set the build's variable. */
export function isBrowserBuild(): boolean {
  return import.meta.env.VITE_WALLET_BACKEND === "browser";
}

/** Where the browser wallet sends people for swaps. */
export const DOWNLOAD_URL = "https://lataris.com/download";

/** `getswapinfo`, once for the rail and the pages (never in the browser wallet). */
export function useSwapInfo(enabled = true) {
  return useQuery({ queryKey: ["swapinfo"], queryFn: swaps.info, enabled: enabled && !isBrowserBuild() });
}

// ---------------------------------------------------------------------------------------------------
// Directions and assets
// ---------------------------------------------------------------------------------------------------

/** The asset a direction swaps LTR with: BTC, ETH or USDC. */
export function otherAssetOf(d: Direction): Asset {
  if (d.endsWith("_btc") || d.startsWith("sell_btc")) return "BTC";
  if (d.endsWith("_eth") || d.startsWith("sell_eth")) return "ETH";
  return "USDC";
}

/** Whether the person pays LTR in this direction. */
export function sellsLtr(d: Direction): boolean {
  return d.startsWith("sell_ltr");
}

/** Whether the direction is an Ethereum pair's (ETH or USDC). */
export function isEvm(d: Direction): boolean {
  return otherAssetOf(d) !== "BTC";
}

export function payAssetOf(d: Direction): Asset {
  return sellsLtr(d) ? "LTR" : otherAssetOf(d);
}

export function getAssetOf(d: Direction): Asset {
  return sellsLtr(d) ? otherAssetOf(d) : "LTR";
}

/** The direction of `pair`, paying LTR or getting it. */
export function directionOf(pair: Pair["id"], sellLtr: boolean): Direction {
  const other = pair === "usdt" ? "usdc" : pair;
  return (sellLtr ? `sell_ltr_for_${other}` : `sell_${other}_for_ltr`) as Direction;
}

/** The pair of a direction. */
export function pairOf(d: Direction): Pair["id"] {
  return otherAssetOf(d).toLowerCase() as Pair["id"];
}

export function flipped(d: Direction): Direction {
  return directionOf(pairOf(d), !sellsLtr(d));
}

/** The chain an asset lives on. */
export function chainOf(a: Asset): Chain {
  if (a === "LTR") return "lataris";
  return a === "BTC" ? "bitcoin" : "ethereum";
}

/** A chain's name as people say it. */
export function chainName(c: Chain): string {
  if (c === "lataris") return t("swap.lataris");
  return c === "bitcoin" ? t("swap.bitcoin") : t("swap.ethereum");
}

/** An asset's name in full (for the ticker's title). */
export function assetName(a: Asset): string {
  return a === "USDC" ? t("swap.usdc") : chainName(chainOf(a));
}

/** About how long a block takes, in seconds: Lataris one minute, Bitcoin ten, Ethereum twelve seconds. */
export function blockSeconds(c: Chain): number {
  if (c === "lataris") return 60;
  return c === "bitcoin" ? 600 : 12;
}

/** The most decimals an amount of `a` is typed with: 8 (LTR, BTC, ETH as the screens show it), USDC 6. */
export function maxDecimals(a: Asset): number {
  return a === "USDC" ? 6 : 8;
}

/**
 * How long after the start a swap's own lock comes back by itself if the maker never locks (D1 of the
 * design's timeouts, 12 h in both directions). The service does not report it before the swap starts.
 */
export const REFUND_AFTER_HOURS = 12;

/** The same for the Ethereum pairs (D1 of their timeouts: 7 h in both directions). */
export const EVM_REFUND_AFTER_HOURS = 7;

/** How long after the start a swap's own lock comes back if the maker never locks, in `d`. */
export function refundAfterHours(d: Direction): number {
  return isEvm(d) ? EVM_REFUND_AFTER_HOURS : REFUND_AFTER_HOURS;
}

// ---------------------------------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------------------------------

/** Seconds left of a countdown that had `left` seconds at `readAt` (ms), at `now` (ms); never below 0. */
export function secondsLeft(left: number, readAt: number, now: number): number {
  return Math.max(0, Math.ceil(left - (now - readAt) / 1000));
}

/** A countdown as a clock: `41` → `"0:41"`, `178` → `"2:58"`, `3725` → `"1:02:05"`. */
export function clock(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

/** A span of time in its two largest units: hours and minutes, else minutes and seconds, else seconds. */
export function durationParts(seconds: number): { value: number; unit: "h" | "min" | "s" }[] {
  const s = Math.max(0, Math.floor(seconds));
  if (s >= 3600) return [{ value: Math.floor(s / 3600), unit: "h" }, { value: Math.floor((s % 3600) / 60), unit: "min" }];
  if (s >= 60) return [{ value: Math.floor(s / 60), unit: "min" }, { value: s % 60, unit: "s" }];
  return [{ value: s, unit: "s" }];
}

/** A span of time as text: `"23 h 14 min"`, `"9 min 5 s"`, `"40 s"`. */
export function durationText(seconds: number): string {
  const [a, b] = durationParts(seconds);
  if (a?.unit === "h") return t("swap.n_h_m", { h: formatNumber(a.value), m: b?.value ?? 0 });
  if (a?.unit === "min") return t("swap.n_min_s", { m: a.value, s: b?.value ?? 0 });
  return t("swap.n_s", { s: a?.value ?? 0 });
}

/** About how long the confirmations still missing take: `"about 10 minutes more"`. Null when none are. */
export function timeMore(leg: Leg): string | null {
  const missing = leg.needed - leg.confirmations;
  if (missing <= 0) return null;
  const minutes = Math.ceil((missing * blockSeconds(leg.chain)) / 60);
  return t("swap.about_minutes_more", { count: minutes });
}

// ---------------------------------------------------------------------------------------------------
// Rates and amounts
// ---------------------------------------------------------------------------------------------------

const COIN = 100_000_000n;

/** LTR per 1 BTC, in LTR units, from two amounts in units (rounded to the nearest unit). */
export function rateUnits(ltrUnits: number, btcUnits: number): number {
  if (btcUnits <= 0) return 0;
  const b = BigInt(btcUnits);
  return Number((BigInt(ltrUnits) * COIN * 2n + b) / (2n * b));
}

/** A rate for display: whole LTR from 100 LTR up (`414 650`), else up to 8 decimals. */
export function rateParts(units: number): AmountParts {
  const u = BigInt(Math.max(0, Math.round(units)));
  const shown = u >= 100n * COIN ? ((u + COIN / 2n) / COIN) * COIN : u;
  return amountParts(shown);
}

/** An amount as text with its decimals in groups, as the comps show a computed one: `"0.001 916 93"`. */
export function groupedCoins(units: number): string {
  const p = amountParts(units, { decimals: "ledger" });
  return p.sign + p.whole.join(NBSP) + (p.fraction.length ? `.${p.fraction.join(NBSP)}` : "");
}

/** A decimal amount as the service wrote it, in the kit's figure groups, with every digit kept (ETH has more than
 * the 8 decimals of `get_units`). Only trailing zeros are left out. */
export function exactParts(amount: string): AmountParts {
  const [whole = "0", rest = ""] = amount.split(".");
  const fraction = rest.replace(/0+$/, "");
  return { sign: "", whole: digitGroups(whole), fraction: fractionGroups(fraction), plain: whole + (fraction ? `.${fraction}` : "") };
}

/** The same as text with its coin, for a sentence or a button. */
export function exactAmount(amount: string, asset: Asset): string {
  const [whole = "0", fraction] = exactParts(amount).plain.split(".");
  return `${groupDigits(whole)}${fraction ? `.${fraction}` : ""}${NBSP}${asset}`;
}

/** The best quotes first: the most you get after fees. A guard over the service's own order. */
export function bestFirst(quotes: readonly Quote[]): Quote[] {
  return quotes
    .map((q, i) => ({ q, i }))
    .sort((a, b) => b.q.get_units - a.q.get_units || a.i - b.i)
    .map((x) => x.q);
}

/** The quote chosen by its maker's address, or the best one. */
export function chosenQuote(quotes: readonly Quote[], url: string | null): Quote | undefined {
  return quotes.find((q) => q.maker.url === url) ?? quotes[0];
}

/** The amount typed into You pay, checked: up to 8 decimals (`decimals`: fewer, as USDC's 6), and no more than is available (LTR). */
export function checkAmount(
  text: string,
  availableUnits: number | null,
  decimals = 8,
): { ok: true; units: number; text: string } | { ok: false; error: string } {
  const p = parseCoins(text);
  if (!p.ok) return p;
  const frac = text.trim().split(".")[1] ?? "";
  if (frac.length > decimals) return { ok: false, error: t("swap.at_most_n_decimal_places", { n: decimals }) };
  if (availableUnits !== null && p.units > BigInt(availableUnits)) return { ok: false, error: t("swap.that_is_more_than_you_have") };
  return { ok: true, units: Number(p.units), text: p.text };
}

/** Whether `units` is outside the maker's limits for its quote. */
export function outsideLimits(q: Quote, units: number): boolean {
  return units < q.min_units || units > q.max_units;
}

/**
 * The person's Ethereum address: `0x` and 40 hexadecimal digits, not the zero address, and in mixed case exactly its
 * EIP-55 checksum. `address` is always the checksum form (sent to `startswap`); `checksummed` says whether it was typed
 * that way: an address typed all in one case carries no checksum, so the screen shows the checksum form back to be
 * compared with the person's wallet (review E, L3).
 */
export function checkEthAddress(text: string): { ok: true; address: string; checksummed: boolean } | { ok: false; error: string } {
  const a = text.trim();
  if (a === "") return { ok: false, error: t("swap.enter_your_ethereum_address") };
  if (!/^0x[0-9a-fA-F]{40}$/.test(a) || /^0x0{40}$/.test(a)) return { ok: false, error: t("swap.that_is_not_an_ethereum_address") };
  const body = a.slice(2);
  const mixed = body !== body.toLowerCase() && body !== body.toUpperCase();
  const sum = toChecksumAddress(a);
  if (mixed && sum !== a) return { ok: false, error: t("swap.the_address_checksum_does_not_match") };
  return { ok: true, address: sum, checksummed: mixed };
}

/** A `bitcoin:` link for a deposit, with the amount to send. */
export function bitcoinUri(address: string, amount: string): string {
  return `bitcoin:${address}?amount=${amount}`;
}

// ---------------------------------------------------------------------------------------------------
// The Bitcoin address the claim pays (BIP 173 and BIP 350: segwit addresses, bech32 and bech32m)
// ---------------------------------------------------------------------------------------------------

const CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const BECH32 = 1;
const BECH32M = 0x2bc830a3;

function polymod(values: number[]): number {
  const gen = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
  let chk = 1;
  for (const v of values) {
    const top = chk >>> 25;
    chk = ((chk & 0x1ffffff) << 5) ^ v;
    for (let i = 0; i < 5; i++) if ((top >>> i) & 1) chk ^= gen[i] ?? 0;
  }
  return chk;
}

function hrpExpand(hrp: string): number[] {
  const codes = [...hrp].map((c) => c.charCodeAt(0));
  return [...codes.map((c) => c >> 5), 0, ...codes.map((c) => c & 31)];
}

function fromFiveBits(data: number[]): number[] | null {
  let acc = 0;
  let bits = 0;
  const out: number[] = [];
  for (const v of data) {
    acc = (acc << 5) | v;
    bits += 5;
    while (bits >= 8) {
      bits -= 8;
      out.push((acc >> bits) & 0xff);
    }
    acc &= (1 << bits) - 1;
  }
  if (bits >= 5 || acc !== 0) return null;
  return out;
}

/** A segwit address's checksum constant and its data, or null when it is no bech32 string of `hrp`. */
function decodeSegwit(address: string, hrp: string): { version: number; program: number[]; constant: number } | null {
  if (address.length > 90) return null;
  const s = address.toLowerCase();
  const sep = s.lastIndexOf("1");
  if (sep < 1 || sep + 7 > s.length || s.slice(0, sep) !== hrp) return null;
  const data: number[] = [];
  for (const c of s.slice(sep + 1)) {
    const v = CHARSET.indexOf(c);
    if (v < 0) return null;
    data.push(v);
  }
  const constant = polymod([...hrpExpand(hrp), ...data]);
  if (constant !== BECH32 && constant !== BECH32M) return null;
  const [version, ...rest] = data.slice(0, -6);
  if (version === undefined || version > 16) return null;
  const program = fromFiveBits(rest);
  if (!program) return null;
  return { version, program, constant };
}

/**
 * The Bitcoin address to claim to, checked against the network's prefix (`hrp`, from getswapinfo): a segwit
 * address of that network, with a valid checksum. Gives the address in lower case.
 */
export function checkBtcAddress(text: string, hrp: string): { ok: true; address: string } | { ok: false; error: string } {
  const a = text.trim();
  if (a === "") return { ok: false, error: t("swap.enter_the_bitcoin_address") };
  // Another network's address (or an old-style one) first: saying which prefix to use helps most.
  if (!a.toLowerCase().startsWith(`${hrp}1`)) return { ok: false, error: t("swap.use_an_address_that_starts_with", { prefix: `${hrp}1` }) };
  if (a !== a.toLowerCase() && a !== a.toUpperCase()) return { ok: false, error: t("swap.that_is_not_a_bitcoin_address") };
  const d = decodeSegwit(a, hrp);
  if (!d) return { ok: false, error: t("swap.that_is_not_a_bitcoin_address") };
  const lengthOk = d.program.length >= 2 && d.program.length <= 40 && (d.version !== 0 || d.program.length === 20 || d.program.length === 32);
  const checksumOk = d.version === 0 ? d.constant === BECH32 : d.constant === BECH32M;
  if (!lengthOk || !checksumOk) return { ok: false, error: t("swap.that_is_not_a_bitcoin_address") };
  return { ok: true, address: a.toLowerCase() };
}

// ---------------------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------------------

/** The wallet must be unlocked first (-13). */
export function needsUnlock(e: unknown): boolean {
  return e instanceof ApiError && e.code === Code.UNLOCK_NEEDED;
}

/**
 * A refusal of `sweepswapdeposit` the wallet words only in English (reason `swap_refused`), in the reader's
 * language; null for any other failure, which `errorText` words by its reason.
 */
export function sweepErrorText(e: unknown): string | null {
  if (!(e instanceof ApiError) || e.reason !== "swap_refused") return null;
  if (/would be dust/i.test(e.message)) return t("swap.sweep_error_dust");
  if (/\(10 % of the|above the most allowed/i.test(e.message)) return t("swap.sweep_error_fee");
  if (/nothing to move/i.test(e.message)) return t("swap.sweep_error_nothing");
  if (/deposit address itself/i.test(e.message)) return t("swap.sweep_error_own_address");
  return null;
}

/** Why part of a deposit address's coins cannot be moved yet, with how much; null when nothing waits. */
export function heldText(d: DepositLeft): string | null {
  const units = d.total_units - d.sweepable_units;
  if (units <= 0 || d.held === null) return null;
  const amount = `${formatCoins(units)}${NBSP}BTC`;
  switch (d.held) {
    case "unconfirmed":
      return t("swap.sweep_held_unconfirmed", { amount });
    case "sweep_pending":
      return t("swap.sweep_held_pending", { amount });
    case "needed_to_fund":
      return t("swap.sweep_held_needed_to_fund", { amount });
    case "swap_output":
      return t("swap.sweep_held_swap_output", { amount });
  }
}

/** Coins lie at the swap's deposit address (any amount, confirmed or not). */
export function hasDepositLeft(s: Pick<SwapStatus, "deposit_left">): boolean {
  return (s.deposit_left?.total_units ?? 0) > 0;
}

/** Every pair is closed (on the main network: new swaps are refused there, existing ones go on). */
export function swapsClosed(info: Pick<SwapInfo, "pairs">): boolean {
  return info.pairs.length > 0 && info.pairs.every((p) => !p.available);
}

/** Why a new swap cannot start although swaps can be used: on the main network they are closed, elsewhere the first pair's reason. */
export function closedText(info: Pick<SwapInfo, "network" | "pairs">): string {
  return info.network === "main" ? t("swap.swaps_are_closed_on_the_main_network") : reasonText(info.pairs[0]?.reason ?? null);
}

/** The maker's quote ran out before the swap started: ask for new quotes. */
export function quoteExpired(e: unknown): boolean {
  return e instanceof ApiError && (e.reason === "swap_quote_expired" || /quote has expired/i.test(e.message));
}

/**
 * A maker's refusal as the page says it: in the reader's language by the reason the wallet gave (a failure of
 * the wallet's own asking is a reason of a failed call: `errorreason.ts`), a stale chain tip in plain words, any
 * other text as given.
 */
export function quoteErrorText(error: string, reason?: string, range?: { min_units?: number; max_units?: number; asset?: string }): string {
  if (isReason(reason)) {
    const data = { min_units: range?.min_units, max_units: range?.max_units, asset: range?.asset };
    return t(reasonKey(reason), REASONS[reason](data, error));
  }
  return /\bstale\b/i.test(error) ? t("swap.refused_a_network_has_had_no_new_block") : error;
}

// ---------------------------------------------------------------------------------------------------
// The words for each state
// ---------------------------------------------------------------------------------------------------

/** Why swaps cannot be used here, from `getswapinfo`'s reason. */
export function reasonText(reason: UnavailableReason | null): string {
  switch (reason) {
    case "not_active":
      return t("swap.swaps_are_not_active_on_this_network");
    case "no_bitcoin_sources":
      return t("swap.swaps_need_a_way_to_read_the_bitcoin");
    case "watch_only":
      return t("swap.a_watch_only_wallet_cannot_swap");
    case "no_wallet":
      return t("swap.open_a_wallet_to_swap");
    case "no_ethereum_sources":
      return t("swap.swaps_with_eth_need_ethereum_servers");
    case "no_ethereum_deployment":
      return t("swap.swaps_with_eth_are_not_open_here_yet");
    case "ethereum_unreachable":
      return t("swap.the_ethereum_servers_do_not_answer");
    default:
      return t("swap.swaps_are_not_available_here");
  }
}

/** The page's heading for a swap: `"800 LTR for Bitcoin"`. */
export function headline(s: Pick<SwapStatus, "direction" | "pay_units">): string {
  const amount = formatCoins(s.pay_units);
  if (s.direction === "sell_ltr_for_btc") return t("swap.amount_ltr_for_bitcoin", { amount });
  if (s.direction === "sell_btc_for_ltr") return t("swap.amount_btc_for_ltr", { amount });
  const asset = otherAssetOf(s.direction);
  return sellsLtr(s.direction) ? t("swap.amount_ltr_for_asset", { amount, asset }) : t("swap.amount_asset_for_ltr", { amount, asset });
}

/** One fee bump in the swap's details: what was done, and the fee it took. */
export function bumpText(b: LtrBump): string {
  const amount = formatCoins(b.fee_units);
  switch (b.action) {
    case "rebroadcast":
      return b.kind === "lock"
        ? t("swap.fee_bump_lock_sent_again")
        : b.kind === "claim"
          ? t("swap.fee_bump_claim_sent_again")
          : t("swap.fee_bump_refund_sent_again");
    case "replaced":
      return b.kind === "refund" ? t("swap.fee_bump_refund_replaced", { amount }) : t("swap.fee_bump_claim_replaced", { amount });
    case "child":
      return t("swap.fee_bump_lock_child", { amount: formatCoins(b.from_wallet_units) });
    case "at_cap":
      return t("swap.fee_bump_at_cap", { amount });
  }
}

export type Lamp = { kind: "done" | "pending" | "failed"; tone: "ok" | "warn" | "danger" | "muted"; text: string };

/** Where a swap stands, as a lamp and a word: "In progress · step 2 of 3", "Done", "Needs attention". */
export function stateLamp(s: Pick<SwapStatus, "state" | "step" | "attention" | "can_confirm">): Lamp {
  if ((s.attention.length > 0 || s.can_confirm === true) && s.state !== "done" && s.state !== "refunded" && s.state !== "lost") {
    return { kind: "pending", tone: "warn", text: t("swap.needs_attention") };
  }
  switch (s.state) {
    case "accepted":
    case "locked":
    case "claiming":
      return { kind: "pending", tone: "warn", text: t("swap.in_progress_step_n_of_3", { n: s.step }) };
    case "done":
      return { kind: "done", tone: "ok", text: t("swap.done") };
    case "refund_pending":
      return { kind: "pending", tone: "warn", text: t("swap.refund_pending") };
    case "refunding":
      return { kind: "pending", tone: "warn", text: t("swap.refunding") };
    case "refunded":
      return { kind: "done", tone: "ok", text: t("swap.refunded") };
    case "lost":
      return { kind: "failed", tone: "danger", text: t("swap.lost") };
    case "abandoned":
      return { kind: "failed", tone: "muted", text: t("swap.stopped") };
  }
}

/** The next automatic action, or what the person must do: one sentence. Empty when there is nothing next. */
export function nextText(s: Pick<SwapStatus, "next" | "maker" | "direction">): string {
  const maker = s.maker.name;
  switch (s.next) {
    case "send_deposit":
      if (!isEvm(s.direction)) return t("swap.next_send_the_bitcoin_to_the_deposit");
      return sellsLtr(s.direction) ? t("swap.next_send_the_gas_to_the_swap_address") : t("swap.next_send_the_coins_and_gas_to_the_swap_address");
    case "send_on":
      return t("swap.next_your_wallet_sends_the_coins_on");
    case "withdraw":
      return t("swap.next_your_wallet_withdraws_what_the_contract_holds");
    case "fund":
      return t("swap.next_your_wallet_locks_your_coins");
    case "wait_maker_lock":
      return t("swap.next_maker_locks_the_coins", { maker });
    case "wait_confirmations":
      return t("swap.next_the_locks_get_their_confirmations");
    case "claim":
      return t("swap.next_your_wallet_claims_the_coins");
    case "wait_claim":
      return t("swap.next_your_claim_gets_its_confirmations");
    case "wait_refund_time":
      return t("swap.next_the_refund_opens");
    case "wait_refund":
      return t("swap.next_the_refund_gets_its_confirmations");
    case "unlock":
      return t("swap.unlock_the_wallet_to_continue_this_swap");
    case "confirm_amount":
      return t("swap.next_confirm_the_amount");
    case "none":
      return "";
  }
}

/** A notice's words, by its code (the service's own detail goes in a disclosure under it). */
export function attentionText(code: AttentionCode, maker: string, evm = false): string {
  switch (code) {
    case "sources_disagree":
      return evm ? t("swap.attention_ethereum_sources_disagree") : t("swap.attention_sources_disagree");
    case "tip_stale":
      return t("swap.attention_tip_stale");
    case "waiting_for_deposit":
      return evm ? t("swap.attention_waiting_for_the_swap_address") : t("swap.attention_waiting_for_deposit");
    case "fees_high":
      return t("swap.attention_fees_high");
    case "lock_too_small":
      return t("swap.attention_lock_too_small");
    case "owed":
      return t("swap.attention_owed");
    case "fee_capped":
      return t("swap.attention_fee_capped");
    case "maker_late":
      return t("swap.attention_maker_late", { maker });
    case "not_sent":
      return t("swap.attention_not_sent");
    case "lock_spent":
      return t("swap.attention_lock_spent");
    case "unlock_needed":
      return t("swap.unlock_the_wallet_to_continue_this_swap");
    case "clock_off":
      return t("swap.attention_clock_off");
    case "refund_stuck":
      return t("swap.attention_refund_stuck");
    case "unattached_funds":
      return t("swap.attention_unattached_funds");
    case "confirm_amount":
      return t("swap.attention_confirm_amount");
    case "other":
      return t("swap.attention_other");
  }
}

export type StepKind = "lock" | "maker" | "claim" | "refund";
export type Phase = "done" | "now" | "next";

/**
 * The steps of a swap as its track shows them: your lock, the maker's lock, your claim, each done, under
 * way or to come. A refund replaces what had not happened: after your lock (and the maker's, if it was
 * made), the refund is the last step.
 */
export function track(s: Pick<SwapStatus, "state" | "step" | "maker_lock">): { kind: StepKind; phase: Phase }[] {
  if (s.state === "refund_pending" || s.state === "refunding" || s.state === "refunded") {
    const steps: { kind: StepKind; phase: Phase }[] = [{ kind: "lock", phase: "done" }];
    if (s.maker_lock?.txid) steps.push({ kind: "maker", phase: "done" });
    steps.push({ kind: "refund", phase: s.state === "refunded" ? "done" : "now" });
    return steps;
  }
  const kinds: StepKind[] = ["lock", "maker", "claim"];
  return kinds.map((kind, i) => {
    const n = i + 1;
    if (s.state === "done") return { kind, phase: "done" };
    if (s.state === "abandoned") return { kind, phase: "next" };
    // Both locks were made, and the claim never was.
    if (s.state === "lost") return { kind, phase: kind === "claim" ? "next" : "done" };
    return { kind, phase: n < s.step ? "done" : n === s.step ? "now" : "next" };
  });
}

/** A leg's confirmations in words: `"46 confirmations"`, `"1 of 2 confirmations on Bitcoin"`. */
export function confirmationsText(leg: Leg): string {
  if (leg.confirmations >= leg.needed) {
    return t("common.n_confirmations", { count: leg.confirmations });
  }
  return t("swap.n_of_needed_confirmations_on_chain", {
    n: formatNumber(leg.confirmations),
    count: leg.needed,
    chain: chainName(leg.chain),
  });
}
