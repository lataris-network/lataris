// What a failure says in the reader's language. The wallet service (and the browser wallet's core) name what went
// wrong with a stable `error.data.reason` (docs/RPC.md, "Error reasons") and the figures a sentence needs; each
// reason has a sentence in every catalogue under `err.<reason>`. A failure with no reason, or one this wallet
// does not know (a newer service), is shown with the service's own English words (errorText in pages/common.tsx).
import { formatCoins, formatNumber, formatUnitL, NBSP, withNetworkNames } from "@ltr/ui-kit";
import { ApiError, Code } from "./api";
import { currentLocale, type MessageKey, t } from "./i18n/t";
import { groupFingerprint } from "./shared";

/** What a reason's sentence takes from the failure (`data` and the service's message), by placeholder. */
type Fill = (data: Readonly<Record<string, unknown>>, message: string) => Record<string, unknown>;

const num = (v: unknown): number => (typeof v === "number" && Number.isFinite(v) ? v : 0);
const units = (v: unknown): string => formatCoins(num(v));
/** An amount of a swap's asset, with its ticker where the caller knows it. */
const withAsset = (v: unknown, asset: unknown): string => (typeof asset === "string" && asset !== "" ? `${units(v)}${NBSP}${asset}` : units(v));
const network = (v: unknown): string => withNetworkNames(typeof v === "string" ? v : "");
/** The service's English words, for the sentences that end with the technical detail. */
const detail: Fill = (_d, message) => ({ detail: withNetworkNames(message) });
const none: Fill = () => ({});
/** A fingerprint (or any text of the service's) as it is, in groups of four where it is one. */
const text = (v: unknown): string => (typeof v === "string" ? groupFingerprint(v.trim()) : "");

/** Every reason a person can meet, with what its sentence fills in. A sentence is `err.<reason>` in each catalogue. */
export const REASONS = {
  // The wallet and its password.
  wallet_locked: none,
  wallet_db_locked: none,
  unlocked_elsewhere: none,
  wrong_password: none,
  too_many_attempts: (d) => ({ time: formatUnitL(currentLocale(), num(d.wait_secs), "second") }),
  no_wallet: none,
  watch_only: none,
  watch_export_invalid: none,
  watch_export_wrong_network: none,
  wallet_exists: none,
  wallet_unfinished: none,
  key_pool_empty: none,
  wallet_wrong_network: none,
  bad_wallet_file: none,
  weak_wallet_file: none,
  wallet_inconsistent: none,
  unknown_coin: none,
  invalid_words: none,
  invalid_pslt: none,
  wallet_not_synced: none,
  // Money.
  insufficient_funds: (d) => ({ needed: units(d.needed_units), available: units(d.available_units) }),
  fee_too_high: none,
  fee_too_low: none,
  fee_rate_out_of_range: (d) => ({ max: num(d.max) }),
  not_enough_for_fee: none,
  uneconomic_output: (d) => ({ cost: num(d.spend_cost_units), rate: num(d.fee_rate) }),
  invalid_address: none,
  address_wrong_network: (d) => ({ found: network(d.found), expected: network(d.expected) }),
  amount_below_dust: (d) => ({ dust: num(d.dust) }),
  amount_invalid: none,
  invoice_amount_out_of_range: (d) => ({ dust: num(d.dust) }),
  no_recipients: none,
  tx_rejected: detail,
  tx_already_confirmed: none,
  // The node, the service, the limits.
  node_unreachable: none,
  storage_error: none,
  rate_limited: none,
  answer_too_large: none,
  method_not_allowed: none,
  not_available_here: none,
  invalid_request_id: none,
  request_id_reused: none,
  swaps_elsewhere: none,
  session_expired: none,
  session_refused: none,
  sign_in_link_refused: none,
  // Swaps.
  swap_quote_expired: none,
  swap_not_signed: none,
  swap_quote_other_network: none,
  swap_terms_differ: none,
  swap_exists: none,
  swap_maker_paused: none,
  swap_pair_not_traded: none,
  swap_amount_range: (d) => ({ min: withAsset(d.min_units, d.asset), max: withAsset(d.max_units, d.asset) }),
  swap_quote_mismatch: none,
  swap_fees_exceed: none,
  swap_chain_stale: none,
  swap_maker_unknown: none,
  swap_maker_identity: none,
  swap_maker_url_invalid: none,
  swap_bitcoin_address_invalid: none,
  swap_ethereum_address_invalid: none,
  swap_no_bitcoin_address_needed: none,
  swap_cannot_cancel: none,
  swap_nothing_to_refund: none,
  swap_refund_not_open: none,
  swap_abort_unavailable: none,
  swap_node_refused: detail,
  swap_network_not_allowed: none,
  swap_internal: none,
  swap_source_unreachable: detail,
  swap_sources_disagree: none,
  swap_storage: none,
  swap_changed: none,
  swap_request_failed: none,
  swap_not_set_up: none,
  swap_refused: detail,
  swap_not_found: none,
  // Vaults (docs/WALLET.md, "Vaults").
  vaults_unavailable: none,
  vaults_not_multisig: none,
  vault_unknown: none,
  vault_height_out_of_range: none,
  vault_delay_out_of_range: (d) => ({ max: formatNumber(num(d.max)) }),
  vault_height_passed: (d) => ({ tip: formatNumber(num(d.tip)) }),
  vault_recovery_key_missing: none,
  vault_recovery_key_invalid: none,
  vault_recovery_key_network: none,
  vault_not_owner: none,
  vault_renew_locked: none,
  vault_not_recovery: none,
  vault_sheet_needed: none,
  vault_locked: (d) => ({ height: formatNumber(num(d.height)) }),
  vault_not_claimable_yet: (d) => ({ height: formatNumber(num(d.height)) }),
  vault_unconfirmed: none,
  vault_empty: none,
  vault_sheet_invalid: none,
  vault_sheet_network: none,
  vault_sheet_not_ours: none,
  vault_sheet_unavailable: none,
  vault_amount_too_small: (d) => ({ min: units(d.min_units) }),
  vault_height_too_far: (d) => ({ max: formatNumber(num(d.max)) }),
  vault_recovery_key_own: none,
  vault_funding_unknown: none,
  vault_fee_rose: (d) => ({ fee: units(d.fee_units) }),
  vault_spend_changed: none,
  vault_claim_too_dear: (d) => ({ fee: units(d.fee_units), total: units(d.total_units) }),
  vault_sheet_reads_far: (d) => ({ height: formatNumber(num(d.height)), blocks: formatNumber(num(d.blocks)) }),
  blocks_missing: (d) => ({ height: formatNumber(num(d.height)) }),
  vault_coins_immature: (d) => ({ height: formatNumber(num(d.height)) }),
  // Shared wallets (docs/WALLET.md, "Shared wallets"). `cosigner` counts from 0 in the service and from 1 for the reader.
  multisig_cosigner_count: (d) => ({ max: formatNumber(num(d.max)) }),
  multisig_threshold: (d) => ({ cosigners: formatNumber(num(d.cosigners)) }),
  multisig_bundle_count: (d) => ({ given: formatNumber(num(d.given)), cosigners: formatNumber(num(d.cosigners)) }),
  multisig_key_invalid: (d) => ({ n: formatNumber(num(d.cosigner) + 1) }),
  multisig_key_differs: (d) => ({ n: formatNumber(num(d.cosigner) + 1) }),
  multisig_key_twice: (d) => ({ n: formatNumber(num(d.cosigner) + 1) }),
  multisig_key_repeated: (d) => ({ n: formatNumber(num(d.cosigner) + 1) }),
  multisig_own_key_differs: (d) => ({ n: formatNumber(num(d.cosigner) + 1) }),
  multisig_key_gap: (d) => ({ n: formatNumber(num(d.cosigner) + 1), from: formatNumber(num(d.from)) }),
  multisig_keys_missing: none,
  multisig_not_a_cosigner: none,
  cosigner_keys_needed: none,
  setup_id_mismatch: (d) => ({ setup_id: text(d.setup_id), expected: text(d.expected) }),
  setup_id_length: (d) => ({ digits: formatNumber(num(d.digits)), needed: formatNumber(num(d.needed)) }),
  setup_id_needed: none,
  multisig_keys_exist: none,
  no_multisig_keys: none,
  invoice_shared_wallet: none,
  shared_keys_used_up: none,
  not_multisig: none,
  wallet_has_history: none,
  upload_too_slow: none,
  // Split recovery words: sheets (docs/WALLET.md, "Split recovery words"). `share` is the sheet's number in the order given.
  share_unknown_word: (d) => ({ share: num(d.share), position: num(d.position) }),
  share_length: (d) => ({ share: num(d.share), words: num(d.words) }),
  share_checksum: (d) => ({ share: num(d.share) }),
  share_invalid: (d) => ({ share: num(d.share) }),
  shares_mixed_sets: (d) => ({ share: num(d.share) }),
  share_duplicate: (d) => ({ share: num(d.share), first: num(d.first) }),
  shares_too_few: (d) => ({ needed: num(d.needed), got: num(d.got) }),
  shares_too_many: (d) => ({ needed: num(d.needed), got: num(d.got) }),
  shares_groups: (d) => ({ needed: num(d.needed), got: num(d.got) }),
  shares_digest: none,
  shares_not_wallet: (d) => ({ bytes: num(d.bytes) }),
  shares_iteration_exponent: (d) => ({ exponent: num(d.exponent), max: num(d.max) }),
  split_parameters: (d) => ({ max: num(d.max) }),
  no_recovery_words: none,
} as const satisfies Record<string, Fill>;

export type Reason = keyof typeof REASONS;

export const REASON_LIST = Object.keys(REASONS) as Reason[];

/** The catalogue key of a reason's sentence. */
export const reasonKey = (r: Reason): MessageKey => `err.${r}` as MessageKey;

export function isReason(r: unknown): r is Reason {
  return typeof r === "string" && Object.hasOwn(REASONS, r);
}

/**
 * The reason of a failure: the one the service named; else, for a service that names none, what the code and the
 * HTTP status say (an older walletd, the sign-in's refusals).
 */
export function reasonOf(e: ApiError): Reason | null {
  if (e.reason !== null) return isReason(e.reason) ? e.reason : null;
  switch (e.code) {
    case Code.WRONG_PASSWORD:
      return "wrong_password";
    case Code.UNLOCK_NEEDED:
      return "wallet_locked";
    case Code.NO_WALLET:
      return "no_wallet";
    default:
      break;
  }
  if (e.code === null) {
    if (e.status === 401) return "session_expired";
    if (e.status === 403) return "session_refused";
    if (e.status === 429) return "rate_limited";
  }
  return null;
}

/** The sentence of a reason with the figures of its `data`, in the reader's language; null for a reason not known here. */
export function reasonSentence(reason: unknown, data: Readonly<Record<string, unknown>> = {}, message = ""): string | null {
  if (!isReason(reason)) return null;
  const fill: Fill = REASONS[reason];
  return t(reasonKey(reason), fill(data, message));
}

/** The sentence for the failure in the reader's language, or null when it has no known reason. */
export function failureText(e: ApiError): string | null {
  const r = reasonOf(e);
  if (r === null) return null;
  return reasonSentence(r, e.data ?? {}, e.message);
}
