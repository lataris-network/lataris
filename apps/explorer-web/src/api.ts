// The explorer API (docs/EXPLORER.md). Amounts are integers in base units.

import { type Translate, withNetworkNames } from "@ltr/ui-kit";
import { EN } from "./i18n/text";
import type { StampAnswer } from "./stamp";

export interface BlockListItem {
  height: number;
  hash: string;
  time: number;
  tx_count: number;
  size: number;
  weight: number;
  fees: number;
  reward: number;
}

export interface Summary {
  network: string;
  synced: boolean;
  tip: { height: number; hash: string; time: number } | null;
  difficulty: string;
  hashrate: number;
  supply: number;
  mempool: { count: number; vsize: number; fees: number };
  blocks: BlockListItem[];
  /** What this explorer checks and who runs it (review finding R-16). */
  trust: { operator: string | null; notice: string; rejected: string | null };
}

export interface BlockPage {
  blocks: BlockListItem[];
  next: number | null;
}

export interface BlockTx {
  txid: string;
  fee: number | null;
  value_out: number;
  inputs: number;
  outputs: number;
  coinbase: boolean;
}

export interface Block {
  hash: string;
  height: number;
  confirmations: number;
  version: number;
  previousblockhash: string | null;
  nextblockhash: string | null;
  merkleroot: string;
  witnessroot: string;
  time: number;
  bits: string;
  nonce: number;
  difficulty: string;
  size: number;
  weight: number;
  tx_count: number;
  fees: number;
  reward: number;
  /** What the coinbase could have claimed and did not (units). */
  unclaimed: number;
  /** Signatures in the block's inputs. */
  sigs: number;
  work_behind: WorkBehind | null;
  txs: BlockTx[];
  page: number;
  pages: number;
}

export interface Lock {
  version: number;
  type: "p2pqh" | "p2pqms" | "p2slh" | "p2hyb" | "data" | "reserved" | "malformed";
  program: string;
  address?: string;
}

export interface TxInput {
  n: number;
  coinbase?: string;
  txid?: string;
  vout?: number;
  value?: number;
  lock?: Lock;
}

export interface TxOutput {
  n: number;
  value: number;
  lock: Lock;
  spent_by?: { txid: string; vin: number; confirmed: boolean };
}

export type TxStatus =
  | {
      confirmed: true;
      block_hash: string;
      block_height: number;
      block_time: number;
      confirmations: number;
      work_behind: WorkBehind | null;
    }
  | { confirmed: false; first_seen: number };

export interface Tx {
  txid: string;
  wtxid: string;
  version: number;
  locktime: number;
  size: number;
  vsize: number;
  weight: number;
  coinbase: boolean;
  fee: number | null;
  fee_rate: number | null;
  value_out: number;
  status: TxStatus;
  vin: TxInput[];
  vout: TxOutput[];
}

export interface AddressPage {
  address: string;
  type: string;
  balance: number;
  received: number;
  sent: number;
  tx_count: number;
  utxo_count: number;
  txs: { txid: string; height: number; time: number; received: number; sent: number }[];
  pages: number;
  /** Cursors for the next page of older transactions and the previous page of newer ones (null: none). */
  older: string | null;
  newer: string | null;
  /** All the address's mempool transactions; `pending` lists the newest of them. */
  pending_count: number;
  pending: { txid: string; time: number; received: number; sent: number }[];
  utxos: { txid: string; vout: number; value: number; height: number; coinbase: boolean }[];
}

/** Where a page of an address's history starts: the newest transactions, or those older or newer than a cursor
 * the API gave (`<height>.<place in the block>`). */
export type HistoryCursor = { older: string } | { newer: string } | null;

const CURSOR = /^\d{1,10}\.\d{1,10}$/;

/** The history cursor in a page's address (`?older=` or `?newer=`); anything else is the newest page. */
export function historyCursor(params: URLSearchParams): HistoryCursor {
  const older = params.get("older");
  if (older !== null && CURSOR.test(older)) return { older };
  const newer = params.get("newer");
  if (newer !== null && CURSOR.test(newer)) return { newer };
  return null;
}

function cursorQuery(at: HistoryCursor): string {
  if (at === null) return "";
  return "older" in at ? `?older=${encodeURIComponent(at.older)}` : `?newer=${encodeURIComponent(at.newer)}`;
}

export interface Mempool {
  count: number;
  vsize: number;
  fees: number;
  histogram: { min_fee_rate: number; count: number; vsize: number }[];
  txs: { txid: string; fee: number; vsize: number; fee_rate: number; time: number }[];
}

/**
 * The chain work from a block to the tip (`chainwork(tip) − chainwork(its parent)`): what a
 * rewrite would have to redo (review finding R-02, ADR 0014). Hashes are decimal strings (they
 * exceed 2^53).
 */
export interface WorkBehind {
  hashes: string;
  blocks: number;
  /** How long the network takes for that work at its recent rate; null when unknown. */
  at_current_rate: { seconds: number; hours: string; window: number } | null;
  estimate: true;
}

/** The supply page's countdown ([SUBSIDY-1], ADR 0013). Dates are the tip's time plus the target spacing per
 * block still to come: estimates. */
export interface HalvingCountdown {
  tip_height: number;
  tip_time: number;
  target_spacing: number;
  /** `null` once the subsidy is 0 (nothing left to halve). */
  next_halving: {
    height: number;
    blocks_left: number;
    /** The how-manyth halving. */
    number: number;
    subsidy_before: number;
    subsidy_after: number;
    estimated_time: number | null;
    estimate: true;
  } | null;
  /** `null` on a network without a free launch period. */
  launch_period: {
    last_free_height: number;
    first_paid_height: number;
    ended: boolean;
    blocks_left: number;
    first_subsidy: number;
    estimated_time: number | null;
    estimate: true;
  } | null;
}

export interface Supply {
  height: number | null;
  hash: string | null;
  schedule: {
    issued: number;
    next_subsidy: number | null;
    initial_subsidy: number;
    halving_interval: number;
    launch_free_blocks: number;
    /** [SUBSIDY-1]'s total: every era, less the free period and the genesis block, which issue nothing. */
    most_ever: number;
  };
  index: {
    claimed: number;
    fees: number;
    unclaimed: number;
    unclaimed_blocks: number;
    data_carrier_value: number;
    utxo_value: number;
    utxo_count: number;
  };
  check: { expected_utxo_value: number; difference: number; ok: boolean };
  unclaimed: { height: number; unclaimed: number }[];
  /** `null` while nothing is indexed. */
  halving: HalvingCountdown | null;
  node:
    | { compared: false; reason: string; height?: number; hash?: string; utxo_value?: number; utxo_count?: number; fetched_at?: number }
    | {
        compared: true;
        height: number;
        hash: string;
        utxo_value: number;
        utxo_count: number;
        fetched_at: number;
        difference: number;
        count_difference: number;
      };
}

export interface Rate {
  blocks: number;
  work: string;
  seconds: number;
  /** Decimal with three places. */
  hashes_per_second: string;
  estimate: true;
}

export interface Mining {
  tip: { height: number; hash: string; time: number } | null;
  target_spacing: number;
  requested: number;
  window: number;
  hashrate: Rate | null;
  difficulty: string;
  chain_work: string;
  recent: { height: number; time: number; interval: number; difficulty: string; tx_count: number; sigs: number }[];
  intervals: {
    count: number;
    mean: number | null;
    median: number | null;
    min: number | null;
    max: number | null;
    buckets: { label: string; min: number | null; max: number | null; count: number }[];
  };
  history: {
    bucket_blocks: number;
    /** Day buckets the chain has; `buckets` holds the newest 90. */
    days: number;
    buckets: {
      index: number;
      from_height: number;
      to_height: number;
      blocks: number;
      first_time: number;
      last_time: number;
      seconds: number;
      work: string;
      hashes_per_second: string;
      difficulty: string;
      txs: number;
      sigs: number;
    }[];
  };
}

/** Who found the blocks of a span: `blocks` counted, the `unattributed` ones (a coinbase with no spendable
 * output), the `addresses` that found one, the `largest_share` and `half_count`, the fewest addresses that together
 * found more than half (null when none do). Shares are fractions of `blocks` with three places ("0.453"). */
export interface Spread {
  blocks: number;
  unattributed: number;
  addresses: number;
  largest_share: string;
  half_count: number | null;
}

/** The window's spread, with the most successful payout addresses (`top`, at most ten); a day has none. */
export interface Miners extends Spread {
  from_height: number;
  to_height: number;
  top: {
    /** Null for a lock with no address form. */
    address: string | null;
    type: Lock["type"] | "p2pt";
    version: number;
    program: string;
    blocks: number;
    share: string;
  }[];
}

/** What the explorer's node knows of other nodes: counts of the addresses in its address manager, never the
 * addresses. `known` is what other nodes told it, unchecked (some may be out of date); `tried` is the nodes it has
 * itself connected to, a lower bound on the nodes that can be reached. `available: false` when the node gave no
 * counts or the operator hides them. */
export type NodeCounts =
  | {
      available: true;
      known: number;
      tried: number;
      networks: Record<"ipv4" | "ipv6" | "onion" | "i2p", { known: number; tried: number }>;
      fetched_at: number;
    }
  | { available: false; reason: string };

export interface Network {
  tip: { height: number; hash: string; time: number } | null;
  requested: number;
  /** Blocks counted: the window, or fewer near the start of the chain. */
  window: number;
  /** Absent while the chain has no block to count. */
  miners?: Miners;
  history?: {
    bucket_blocks: number;
    days: number;
    buckets: (Spread & {
      index: number;
      from_height: number;
      to_height: number;
      first_time: number;
      last_time: number;
    })[];
  };
  reorgs?: Reorgs;
  nodes: NodeCounts;
}

export interface Reorgs {
  recorded: number;
  kept: number;
  deepest_listed: number;
  max_reorg: number;
  reorgs: {
    seq: number;
    time: number;
    fork_height: number;
    depth: number;
    blocks: { height: number; hash: string; time: number }[];
  }[];
  /** Depths of the kept entries (the newest `kept`), counted in fixed ranges; `max` null for the open end. */
  histogram: { entries: number; buckets: { min: number; max: number | null; count: number }[] };
}

export interface OutputClass {
  version: number | null;
  /** `p2slh` and `p2hyb` (versions 0x03 and 0x04) where ADR 0016 is active; `reserved` elsewhere. */
  type: Lock["type"] | "p2slh" | "p2hyb";
  created: { count: number; value: number };
  unspent: { count: number; value: number };
  spent: { count: number; value: number };
}

export interface Outputs {
  height: number | null;
  /** Versions 0x03 and 0x04 have their ADR 0016 meanings (P2SLH, hybrid) on this network at the tip. */
  slh_dsa_active: boolean;
  classes: OutputClass[];
  total: { created: { count: number; value: number }; unspent: { count: number; value: number } };
  txs: number;
  inputs: number;
  signatures: number;
}

export interface SearchResult {
  type: "block" | "tx" | "address";
  id: string;
}

/** An API failure with its HTTP status (0: the explorer could not be reached). */
export class ApiError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** What an unreachable explorer is called inside the app; the page says it in the reader's language (errorText). */
const UNREACHABLE = "The explorer could not be reached.";

/** A server message as the page shows it: a failed segwit or Bech32 decode of an address (the decoder's own
 * words) becomes one plain sentence; any other message is kept as the server wrote it (technical detail), with the public test
 * network called testnet rather than by its identifier, devnet. */
export function errorText(message: string, t: Translate<string> = EN.t): string {
  if (/segwit|bech32/i.test(message)) return t("error.not_address");
  if (message === UNREACHABLE) return t("error.unreachable");
  return withNetworkNames(message);
}

async function get<T>(path: string): Promise<T> {
  let r: Response;
  try {
    r = await fetch(path, { headers: { accept: "application/json" } });
  } catch {
    throw new ApiError(0, UNREACHABLE);
  }
  const body: unknown = await r.json().catch(() => ({}));
  if (!r.ok) {
    const message =
      typeof body === "object" && body !== null && "error" in body && typeof body.error === "string"
        ? body.error
        : r.statusText;
    throw new ApiError(r.status, message);
  }
  return body as T;
}

const q = encodeURIComponent;

export const api = {
  summary: () => get<Summary>("/api/summary"),
  blocks: (before?: number, limit = 20) =>
    get<BlockPage>(`/api/blocks?limit=${limit}${before === undefined ? "" : `&before=${before}`}`),
  block: (id: string, page: number) => get<Block>(`/api/block/${q(id)}?page=${page}`),
  tx: (txid: string) => get<Tx>(`/api/tx/${q(txid)}`),
  address: (address: string, at: HistoryCursor) => get<AddressPage>(`/api/address/${q(address)}${cursorQuery(at)}`),
  mempool: () => get<Mempool>("/api/mempool"),
  search: (text: string) => get<SearchResult>(`/api/search?q=${q(text)}`),
  supply: () => get<Supply>("/api/supply"),
  mining: (window: number) => get<Mining>(`/api/mining?window=${window}`),
  network: (window: number) => get<Network>(`/api/network?window=${window}`),
  reorgs: () => get<Reorgs>("/api/reorgs?limit=50"),
  outputs: () => get<Outputs>("/api/outputs"),
  /** The stamps of a file digest (../stamp.ts): only the digest is sent, never the file. */
  stamp: (digest: string) => get<StampAnswer>(`/api/stamp/${q(digest)}`),
};

/** Where a search result lives in the app. */
export function resultPath(r: SearchResult): string {
  return `/${r.type}/${q(r.id)}`;
}
