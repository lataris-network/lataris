import { activeBackend } from "./backend";
import { t } from "./i18n/t";
// The wallet service's browser API (docs/WALLET.md, "The web wallet"): a session cookie set
// by signing in with the login link, a CSRF token sent with every call, and JSON-RPC.
//
// Browsers send a 127.0.0.1 cookie to every port of the host, so the cookie alone gives nothing: every
// call also carries the CSRF token, which only the sign-in's own answer (POST /api/session) ever
// contains. The token is kept in this tab's sessionStorage, so a reload keeps the session; another
// tab, or a page of another port, has none.

/** A signed-in session: the network the wallet service runs on. */
export interface Session {
  network: string;
}

/** The sessionStorage key of the CSRF token. */
export const CSRF_KEY = "ltr.wallet.csrf";

/** This tab's sessionStorage, or null where there is none (or it is refused). */
function tabStorage(): Storage | null {
  try {
    return typeof sessionStorage === "undefined" ? null : sessionStorage;
  } catch {
    return null;
  }
}

function storedToken(): string {
  try {
    return tabStorage()?.getItem(CSRF_KEY) ?? "";
  } catch {
    return "";
  }
}

/** Keep the token of a new session (or forget it: ""), here and in this tab's storage. */
function keepToken(token: string) {
  csrf = token;
  try {
    if (token) tabStorage()?.setItem(CSRF_KEY, token);
    else tabStorage()?.removeItem(CSRF_KEY);
  } catch {
    // Storage refused: the token lives as long as this page.
  }
}

/** An amount as the wallet API returns it: a decimal string plus `<name>_units`. */
type Amounts<K extends string> = { [P in K]: string } & { [P in K as `${P}_units`]: number };

export type Balances = Amounts<"confirmed" | "unconfirmed" | "immature" | "total">;

/** One cosigner's keys in a shared wallet's setup (`createmultisig`, `getwalletinfo.multisig`). */
export interface SharedCosigner {
  slot: number;
  /** A short name of the cosigner's keys, shown in the setup and in its key file. */
  key_id: string;
  keys: { receive: number; change: number };
  /** These are this device's own keys. */
  own: boolean;
}

/** A shared wallet's setup as the service computed it (docs/WALLET.md, "Shared wallets"). */
export interface SharedSetup {
  threshold: number;
  cosigners: number;
  /** This device's place in the setup (null: it holds no keys). */
  own_slot: number | null;
  /** The setup's fingerprint: what the cosigners compare. */
  setup_id: string;
  /** The keys every cosigner has, per chain: the addresses the setup can hand out. */
  keys: { receive: number; change: number };
  cosigner_keys: SharedCosigner[];
  first_address: string | null;
  dry_run?: boolean;
  /** `importmultisigkeys`: how many keys the batch added. */
  added?: number;
}

/** `getwalletinfo.multisig`: the setup, the addresses left per chain, and whether this device signs. */
export type SharedInfo = SharedSetup & {
  keys_left: { receive: number; change: number };
  signs: boolean;
  /** The person said the setup file of these keys is saved (`recordsetupsaved`), or the wallet was restored from it. */
  setup_saved?: boolean;
};

/** What a shared wallet is restored from: the setup file's content, and the cosigner's words or sheets. */
export interface RestoreShared {
  setup: { threshold: number; cosigners: KeyBundle[]; setupId: string };
  words: { mnemonic: string } | { sheets: string[] };
  passphrase: string;
  password: string;
}

/** A cosigner's public keys as a file (`exportmultisigkeys`; the answer saved as it is). */
export interface KeyBundle {
  format: string;
  version: number;
  network: string;
  keys: unknown[];
  key_id?: string;
  frames?: string[];
  /** The next keys of a loaded shared wallet: whose they are (`cosigner`, from 0) and of which setup. */
  cosigner?: number;
  setup_id?: string;
}

export type WalletInfo =
  | {
      loaded: false;
      network: string;
      node_height: number | null;
      sync_error: string | null;
      /** This device's cosigner keys were made and wait for their shared wallet. */
      multisig_keys_pending?: boolean;
      /** The keys per chain the waiting keys were made with. */
      multisig_keys_count?: number;
      /** The recovery words of the waiting keys were never checked: they can still be shown again. */
      multisig_keys_unchecked?: boolean;
      /** The wallet service's folder, for a command to run beside it. */
      wallet_dir?: string;
    }
  | {
      loaded: true;
      network: string;
      kind: "hd" | "watchonly" | "multisig";
      /** A shared wallet's setup (`kind` "multisig"). */
      multisig?: SharedInfo | null;
      locked: boolean;
      unlocked_for: number | null;
      synced_height: number | null;
      birth_height: number;
      txcount: number;
      gap_exceeded: boolean;
      /** A wallet restored from its words that has not finished its first scan: it hands out no address yet. */
      restore_scanning?: boolean;
      /** A new shared or watch-only wallet before the end of its first scan, or a rescan: no address is handed out until it ends. */
      rescanning?: boolean;
      /** Receive addresses below this index are from before the restore (SPEC [WAL-8]). */
      pre_restore_receive_end?: number | null;
      /** A new wallet whose recovery words were never checked: the page holds on finishing that (backup.ts). */
      words_unchecked?: boolean;
      /** Unused addresses kept, and scanned, past the last used one on each chain (SPEC [WAL-5]). */
      gap_window: number;
      /** The window a rescan asked for ("Look further for payments"), kept; null if none. */
      gap_window_set: number | null;
      /** The widest window a rescan may ask for. */
      gap_window_max: number;
      node_height: number | null;
      sync_error: string | null;
      balances: Balances;
    };

export type TxStatus = "confirmed" | "pending" | "dropped";

export type HistoryTx = {
  txid: string;
  status: TxStatus;
  height?: number;
  confirmations: number;
  time: number;
  coinbase: boolean;
  fee?: string;
  fee_units?: number;
  /** It pays an address from before the restore: an ordinary receipt, never an invoice's (SPEC [WAL-8]). */
  pre_restore_address?: boolean;
  /** The label this wallet keeps for the transaction, if any. */
  label?: string;
  /** What the recovery key's claim took from a vault of this wallet, which is no part of its balance. */
  vault_claim_units?: number;
} & Amounts<"received" | "sent">;

/**
 * The chain work on top of a payment (ADR 0014, `gettransactionwork`): from the node's headers,
 * the work a rewrite of its block would have to redo, and that work as seconds of the network's
 * recent rate (the explorer's measure). An estimate; a node that lies can report any figure.
 */
export type TxWork = {
  status: TxStatus;
  available: boolean;
  reason?: string;
  height?: number;
  block?: string;
  blocks_on_top?: number;
  work_on_top?: string;
  work_on_top_hashes?: string;
  seconds_of_work?: number | null;
  rate: { blocks: number; work: string; seconds: number; hashes_per_second: string } | null;
  tip: { height: number; hash: string };
  source: "node";
  estimate: true;
  note: string;
};

export type WalletTx = HistoryTx & {
  /** `null` when the node could not answer. */
  work?: TxWork | null;
  hex: string;
  decoded: {
    vsize: number;
    vout: { n: number; value: string; value_units: number; lock: { type: string; address?: string } }[];
    vin: { txid?: string; vout?: number; coinbase?: string }[];
  };
};

export type ReceiveAddress = {
  address: string;
  index: number;
  label?: string;
  tx_count: number;
  /** From before the restore: the wallet does not hand it out again (SPEC [WAL-8]). */
  pre_restore?: boolean;
} & Amounts<"received">;

/** Where a payment request stands, from the wallet's own view (SPEC [WAL-8]). */
/** Only payments in blocks make an invoice `paid` or `overpaid`; lateness is `late`, beside it. */
export type InvoiceStatus = "unpaid" | "pending" | "paid" | "underpaid" | "overpaid" | "expired";

export type Invoice = {
  id: number;
  address: string;
  uri: string;
  label: string | null;
  message: string | null;
  created: number;
  expires: number;
  status: InvoiceStatus;
  /** Some payment arrived, and every one was first seen at or after `expires` (when it expired). */
  late: boolean;
  /** Paid or overpaid: the fewest confirmations of the deepest payments that make up the amount;
   * underpaid: the fewest of all; otherwise 0. Never "final". */
  confirmations: number;
  txids: string[];
  /** `unconfirmed`: the part of `received` not in a block yet. */
} & Amounts<"amount" | "received" | "unconfirmed">;

export interface BookEntry {
  address: string;
  label: string;
  mine: boolean;
}

export type Validation =
  | { valid: true; address: string; mine?: boolean; label?: string }
  | { valid: false; error: string };

export interface FeeChoice {
  fee_rate: number;
  blocks: number;
}

export interface FeeEstimates {
  estimated: boolean;
  fast: FeeChoice;
  normal: FeeChoice;
  slow: FeeChoice;
  /** What spending one output later costs at the normal estimate: a payment worth less is
   * uneconomic (docs/WALLET.md, "Dust warning"). */
  spend_cost: { fee_rate: number; input_weight: number } & Amounts<"amount">;
  /** The default fee cap (docs/WALLET.md, "Fee cap"). */
  fee_cap: { max_fee_rate: number } & Amounts<"max_fee">;
}

export type Created = { pslt: string; fee_rate: number } & Amounts<"fee">;

/** One unspent coin (`listunspent`). */
export type Coin = {
  txid: string;
  vout: number;
  /** `<txid>:<vout>` */
  outpoint: string;
  address: string | null;
  label: string | null;
  height: number | null;
  confirmations: number;
  coinbase: boolean;
  /** Confirmed and mature. */
  spendable: boolean;
  /** Never chosen automatically until unfrozen. */
  frozen: boolean;
  /** The lock's kind: `p2pqh` for ordinary coins; `hybrid` or `p2slh` for savings coins, which
   * have no address and are spent only when named (or with `include_savings`). */
  kind?: string;
} & Amounts<"amount">;

/** How a payment is built: chosen coins, the fee cap, a confirmed uneconomic output. */
export interface SpendChoices {
  inputs?: string[];
  add_inputs?: boolean;
  allow_uneconomic?: boolean;
  allow_high_fee?: boolean;
}

/** A label a file gives an address that is not this wallet's: an address-book contact. */
export interface ContactLabel {
  address: string;
  /** The label the file gives it; `null` clears it. */
  label: string | null;
  /** The label it has now. */
  current: string | null;
}

export interface LabelImport {
  /** Labels of this wallet's own addresses. */
  addresses: number;
  /** Labels of other addresses (contacts), applied only when asked for. */
  contacts: number;
  /** Contacts the file would add, rename or clear, not applied (not asked for). */
  held_back: ContactLabel[];
  transactions: number;
  outputs: number;
  frozen: number;
  skipped: number;
}

/** The non-secret fields of a recovery card (SPEC [WAL-9]). */
export interface RecoveryCard {
  network: string;
  words: number;
  scheme: string;
  derivation: string;
  wallet_file_version: number;
  software: string;
  created: number | null;
  birth_height: number;
  self_test_address: string | null;
  self_test_path: string;
}

export type Decoded = {
  network_matches: boolean;
  txid: string;
  complete: boolean;
  /** `mine`: the input spends this wallet's coin (absent without a wallet). `sequence`: with the transaction's
   * `version`, whether it sets a relative lock ([TX-9]). */
  inputs: ({
    address: string | null;
    signed: boolean;
    mine?: boolean;
    sequence?: number;
    /** Signatures that verify, and for a shared wallet's input who signed (places in setup order). */
    signatures?: number;
    multisig?: { threshold: number; cosigners: number; signed_by: number[] };
  } & Amounts<"amount">)[];
  /** Valid signatures still needed over every input (null: one input's need is unknown). */
  signatures_missing?: number | null;
  /** `role` is what the PSLT's maker wrote and is never trusted; `mine` is this wallet's own judgement
   * from its keys (`null`: it leaves the wallet), absent without a wallet. */
  outputs: ({
    address: string | null;
    role: "payment" | "change";
    mine?: "change" | "receive" | "vault" | null;
    /** The lock in hex, where there is no address (or a savings lock). */
    lock?: string;
    /** "p2pqh", "p2pqms", "data", "reserved", a savings lock's name or "malformed". */
    kind?: string;
    /** A data output's bytes, in hex. */
    data?: string;
    /** For an output this wallet judges its own single-key change or receive output: the key's path and its
     * index on its chain. */
    path?: string;
    key_index?: number;
  } & Amounts<"amount">)[];
  /** The transaction's version and lock time ([TX-8], [TX-9]). */
  version?: number;
  lock_time?: number;
  /** Why this wallet refuses to sign it, by name (null: it does not); absent without a wallet (signer.ts). */
  refusal?: import("./signer").Refusal | null;
  /** The fee rate, unit/vB. */
  fee_rate?: number;
  /** Own outputs were derived again from the recovery words (the wallet unlocked); false when locked. */
  verified?: boolean;
  /** Why this wallet would refuse to sign it as it is (SPEC [WAL-4]), from its own review; any warning
   * means it will refuse. */
  warnings?: string[];
  /** What to know before signing that is no refusal, by name (`notices` says the same in English): an older
   * wallet service sends none. `output` counts from 0; `known` false: a signer that follows no chain. */
  notice_items?: { kind: "savings_not_active"; output: number; from: number | null; known: boolean }[];
} & Amounts<"fee"> &
  /** With a wallet: `sent` is its own money going to others (not its change, not the fee); `leaves_wallet`
   * is its inputs less its own outputs (`sent` and the fee it pays). */
  Partial<Amounts<"sent" | "leaves_wallet">>;

/** Wallet RPC error codes (docs/WALLET.md). */
export const Code = {
  WALLET: -4,
  BAD_ADDRESS: -5,
  INSUFFICIENT_FUNDS: -6,
  BAD_PARAMETER: -8,
  UNLOCK_NEEDED: -13,
  WRONG_PASSWORD: -14,
  NO_WALLET: -18,
  /** The fee is above the wallet's fee cap. */
  FEE_CAP: -50,
  /** A payment worth less than spending it later would cost, not confirmed. */
  UNECONOMIC: -51,
} as const;

/** A failed call: `status` is the HTTP status (0: unreachable), `code` the RPC error code. */
export class ApiError extends Error {
  readonly status: number;
  readonly code: number | null;
  /** The error's `data` (docs/RPC.md, "Error reasons"): a stable `reason` and the figures of its sentence. */
  readonly data: Readonly<Record<string, unknown>> | null;
  constructor(status: number, message: string, code: number | null = null, data: unknown = null) {
    super(message);
    this.status = status;
    this.code = code;
    this.data = typeof data === "object" && data !== null && !Array.isArray(data) ? (data as Record<string, unknown>) : null;
  }

  /** What went wrong, by a stable name the service gave it (null: it gave none). */
  get reason(): string | null {
    const r = this.data?.reason;
    return typeof r === "string" ? r : null;
  }
}

// The CSRF token of this tab's session, read once when the page loads.
let csrf = storedToken();
let onSignedOut: () => void = () => {};
// Counts sign-ins. A 401 answers a request made under an earlier session (or another service's
// cookie: cookies ignore the port) and must not end the session that started since.
let generation = 0;

/** Called when the server says the session is gone (expired, signed out, service restarted). */
export function setSignedOutHandler(f: () => void) {
  onSignedOut = f;
}

async function request(path: string, init: RequestInit): Promise<unknown> {
  const sentUnder = generation;
  let r: Response;
  try {
    r = await fetch(path, {
      ...init,
      credentials: "same-origin",
      headers: { "content-type": "application/json", ...(csrf ? { "x-csrf-token": csrf } : {}), ...init.headers },
    });
  } catch {
    throw new ApiError(0, t("api.the_wallet_service_could_not_be"));
  }
  const body: unknown = await r.json().catch(() => null);
  if (!r.ok) {
    const message =
      typeof body === "object" && body !== null && "error" in body && typeof body.error === "string"
        ? body.error
        : r.statusText;
    // 401: the session is gone (expired, signed out, the service restarted). 403: this tab's token
    // is not the session's (or the request is not the page's own): either way the page can do
    // nothing more with it, so it forgets the token and asks to sign in again.
    if ((r.status === 401 || r.status === 403) && path !== "/api/session" && sentUnder === generation) {
      keepToken("");
      onSignedOut();
    }
    // 408: a call with every cosigner's key file did not arrive in time (`WEB_BUNDLE_BODY_TIME`, bins/ltr-walletd/src/web.rs).
    throw new ApiError(r.status, message, null, r.status === 408 ? { reason: "upload_too_slow" } : null);
  }
  return body;
}

/**
 * The current session, or `null` when not signed in. Without a token kept in this tab nothing is
 * asked: the cookie alone is no session. A 401 (no session, or it expired) or a 403 (the token is not
 * this session's) forgets the token, unless a sign-in has happened since the question was sent.
 */
export async function getSession(): Promise<Session | null> {
  const b = activeBackend();
  if (b) return b.session();
  if (!csrf) return null;
  const sentUnder = generation;
  try {
    const s = (await request("/api/session", { method: "GET" })) as Session;
    generation += 1;
    return { network: s.network };
  } catch (e) {
    if (e instanceof ApiError && (e.status === 401 || e.status === 403)) {
      if (sentUnder === generation) keepToken("");
      return null;
    }
    throw e;
  }
}

export async function signIn(token: string): Promise<Session> {
  const b = activeBackend();
  if (b?.signIn) return b.signIn(token);
  let s: Session & { csrf: string };
  try {
    s = (await request("/api/session", { method: "POST", body: JSON.stringify({ token }) })) as Session & { csrf: string };
  } catch (e) {
    // The sign-in's 401 says the link is used up or expired; it is not a session that ended (errorreason.ts).
    if (e instanceof ApiError && e.status === 401) throw new ApiError(401, e.message, null, { reason: "sign_in_link_refused" });
    throw e;
  }
  keepToken(s.csrf);
  generation += 1;
  return { network: s.network };
}

/** Ends the session on the service; the token is forgotten here even if the service cannot be reached. */
export async function signOut(): Promise<void> {
  const b = activeBackend();
  if (b) return b.signOut();
  try {
    await request("/api/session", { method: "DELETE" });
  } finally {
    keepToken("");
  }
}

let nextId = 1;

/** The calls that carry every cosigner's key file: each names its method in a header, and only then does the service
 * read a body past 1 MiB (`WEB_BUNDLE_METHODS` in bins/ltr-walletd/src/web.rs). */
const BUNDLE_METHODS: ReadonlySet<string> = new Set(["createmultisig", "importmultisigkeys"]);

/** Call a wallet method. */
export async function rpc<T>(method: string, params: unknown = []): Promise<T> {
  // The browser wallet's build answers from its vault's worker (src/backend/browser.ts).
  const b = activeBackend();
  if (b) return b.call<T>(method, params);
  const id = nextId++;
  const body = (await request("/api/rpc", {
    method: "POST",
    ...(BUNDLE_METHODS.has(method) ? { headers: { "x-ltr-method": method } } : {}),
    body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
  })) as { result?: T; error?: { code: number; message: string; data?: unknown } };
  if (body.error) throw new ApiError(200, body.error.message, body.error.code, body.error.data);
  return body.result as T;
}

/** The token in a login link (`…/#token=<hex>`), or in a pasted link or bare token. */
export function tokenFrom(text: string): string | null {
  const m = /(?:^|#|&)token=([0-9a-f]{64})\b/i.exec(text.trim()) ?? /^([0-9a-f]{64})$/i.exec(text.trim());
  return m?.[1]?.toLowerCase() ?? null;
}

/** One wallet event (docs/WALLET.md, "Reorganisation notices"), newest first. */
export type WalletEvent = {
  id: number;
  time: number;
  kind: "reorg";
  /** The highest block both chains share, when the wallet knew it. */
  fork_height: number | null;
  /** How many blocks were rolled back. */
  blocks: number;
  /** The wallet's transactions those blocks held, and where each stands now. */
  txs: { txid: string; height_before: number; status: TxStatus | "unknown"; confirmations?: number }[];
  summary: string;
};

/** What `getwallethealth` can check now (docs/WALLET.md, "Wallet health"); not a guarantee. */
export type WalletHealth = {
  note: string;
  checked_at: number;
  /** Plain-language findings that need attention; empty when none of the checks found any. */
  findings: string[];
  backup: {
    has_words: boolean;
    last_verified: number | null;
    days_since: number | null;
    check_due: boolean;
    reminder_days: number;
  };
  keys: { receive_left: number; change_left: number; can_derive_more: boolean; warn_below: number };
  unconfirmed: { pending: number; over_24h: { txid: string; since: number; hours: number; outgoing: boolean }[] };
  webhooks: { enabled: boolean; failed: number; pending: number; failing: boolean };
  recent_reorgs: WalletEvent[];
  node: { in_touch: boolean; last_synced: number | null; node_height: number | null; synced_height: number | null };
};

/** A savings kind (SPEC [WAL-12]): hybrid (ML-DSA and SLH-DSA) or P2SLH (SLH-DSA only). */
export type SavingsKind = "hybrid" | "p2slh";

/** A savings lock to receive into. There is no address form for it ([ADDR-1]): it is shown as
 * its version, program and encoded lock. */
export interface SavingsLock {
  kind: SavingsKind;
  version: number;
  program: string;
  lock: string;
  index: number;
  path: string;
  ml_path: string | null;
  /** The savings address (ADR 0020, lt1r / lt1y), where the service gives one: null or absent on a
   * service that has none for this kind, or where savings are inactive. */
  address?: string | null;
}

export interface MigrationSchedule {
  kind: SavingsKind;
  batches_left: number;
  spacing_blocks: number;
  next_height: number;
}

/** `getsavingsinfo` (docs/WALLET.md, "Savings"). */
export type SavingsInfo = {
  available: boolean;
  /** Why savings are refused here (devnet, main, a watch-only wallet); null when available. */
  reason: string | null;
  network: string;
  activation_height: number | null;
  recommended: SavingsKind | null;
  kinds: SavingsKind[];
  notice: string;
  coins: number;
  locks: (SavingsLock & { tx_count: number } & Amounts<"received">)[];
  migration: MigrationSchedule | null;
  balances: Balances;
} & Amounts<"standard_confirmed">;

export type MigrationBatch = {
  coins: string[];
  count: number;
  vsize: number;
  not_before: number;
  due: boolean;
  /** Why this batch's fee is above the fee cap, or null. */
  over_cap: string | null;
} & Amounts<"input" | "fee" | "output">;

/** `migrate`: the plan (a dry run), or what was sent and what is left. */
export type MigrationPlan = {
  target: SavingsKind;
  fee_rate: number;
  tip: number;
  continuing: boolean;
  spacing_blocks: number;
  batches: MigrationBatch[];
  due_now: number;
  /** Coins each worth less than the fee of moving it. */
  skipped_dust: ({ outpoint: string } & Amounts<"amount">)[];
  /** Coins that pay their own move, but whose batch together would leave less than the target's
   * dust limit (fewer batches may move them). */
  skipped_small: ({ outpoint: string } & Amounts<"amount">)[];
  skipped_frozen: number;
  skipped_waiting: number;
  notice: string;
  /** What a migration links on chain (coins spent together). */
  privacy: string;
  dry_run: boolean;
  sent?: string[];
  schedule?: MigrationSchedule | null;
} & Amounts<"total_input" | "total_fee" | "total_output">;

export interface MigrationRequest {
  fee_rate?: number;
  /** How many batches to split the coins into (the planner may make more, or fewer). */
  batches?: number;
  spacing_blocks?: number;
  /** A run: the coins (outpoints) of each batch, in order, exactly as the dry run listed them. The
   * service plans again and refuses (-8, "the plan changed…") if its plan differs. */
  expect_batches?: string[][];
}

/** `splitrecoverywords`' answer: the sheets and what they are. */
export interface SplitSheets {
  threshold: number;
  count: number;
  words_per_sheet: number;
  /** A recovery passphrase was set: it is on no sheet. */
  has_passphrase: boolean;
  sheets: string[];
}

export const wallet = {
  info: () => rpc<WalletInfo>("getwalletinfo"),
  create: (password: string) => rpc<{ mnemonic: string; birth_height: number }>("createwallet", { password }),
  restore: (password: string, mnemonic: string, passphrase: string) =>
    rpc<{ restored: true }>("createwallet", { password, mnemonic, passphrase }),
  unlock: (password: string, timeout: number) => rpc<null>("unlock", { password, timeout }),
  lock: () => rpc<null>("lock"),
  changePassword: (old: string, next: string) => rpc<null>("changepassword", { old, new: next }),
  /** Three word positions (1-based) to check a paper copy against; one answer each. */
  recoveryChallenge: () => rpc<{ positions: number[] }>("getrecoverychallenge"),
  checkRecoveryWords: (password: string, words: string[]) =>
    rpc<{ correct: boolean }>("checkrecoverywords", { password, words }),
  /**
   * The words of a wallet made from this page again, and whether a recovery passphrase was set (never the
   * passphrase): answered to a browser session only until the words are first checked (R-11).
   */
  revealMnemonic: (password: string) => rpc<{ mnemonic: string; has_passphrase: boolean }>("revealmnemonic", { password }),
  /**
   * The words as sheets (SPEC [WAL-16]): `count` sheets, each a string of 33 words, any `threshold` of which restore the
   * wallet. A browser session only for a wallet made from this page whose words are not yet checked (as `revealMnemonic`).
   */
  splitRecoveryWords: (password: string, threshold: number, count: number) =>
    rpc<SplitSheets>("splitrecoverywords", { password, threshold, count }),
  /** Whether exactly as many sheets as the set needs restore this wallet; the same rule for a browser session. */
  checkRecoverySheets: (password: string, shares: string[]) => rpc<{ correct: boolean }>("checkrecoverysheets", { password, shares }),
  /** Restore a wallet from sheets (and its recovery passphrase, if one was set): the 24 words are never typed. */
  restoreFromSheets: (password: string, shares: string[], passphrase: string) =>
    rpc<{ restored: true }>("createwallet", { password, shares, ...(passphrase ? { passphrase } : {}) }),
  receiveAddress: (label?: string) => rpc<string>("getreceiveaddress", label ? { label } : {}),
  newAddress: (label?: string) => rpc<string>("getnewaddress", label ? { label } : {}),
  receiveAddresses: () => rpc<ReceiveAddress[]>("listreceiveaddresses"),
  setLabel: (address: string, label: string) => rpc<null>("setlabel", { address, label }),
  addressBook: () => rpc<BookEntry[]>("listaddressbook"),
  validate: (address: string) => rpc<Validation>("validateaddress", { address }),
  fees: () => rpc<FeeEstimates>("estimatefees"),
  history: (count: number, skip: number) => rpc<HistoryTx[]>("listtransactions", { count, skip }),
  tx: (txid: string) => rpc<WalletTx>("gettransaction", { txid }),
  createPayment: (address: string, amount: string, feeRate: number, choices: SpendChoices = {}) =>
    rpc<Created>("createpslt", { outputs: { [address]: amount }, fee_rate: feeRate, ...choices }),
  coins: () => rpc<Coin[]>("listunspent"),
  freeze: (coins: string[]) => rpc<{ frozen: string[] }>("freezecoins", { coins }),
  unfreeze: (coins: string[]) => rpc<{ frozen: string[] }>("unfreezecoins", { coins }),
  /** Label an address, a transaction (txid) or an output (`<txid>:<vout>`); empty clears. */
  setLabelOf: (ref: string, label: string) => rpc<null>("setlabel", { ref, label }),
  exportLabels: () => rpc<string>("exportlabels"),
  /** Contacts (labels of other addresses) are applied only with `includeContacts`. */
  importLabels: (jsonl: string, includeContacts = false) =>
    rpc<LabelImport>("importlabels", { jsonl, ...(includeContacts ? { include_contacts: true } : {}) }),
  recoveryCard: () => rpc<RecoveryCard>("getrecoverycard"),
  /** This device's own cosigner keys, made before the shared wallet exists (only while no wallet is loaded). */
  createMultisigKeys: (password: string, count: number, frameBytes?: number) =>
    rpc<{ mnemonic: string; key_id: string; bundle: KeyBundle; frames?: string[] }>("createmultisigkeys", {
      password,
      count,
      ...(frameBytes === undefined ? {} : { frame_bytes: frameBytes }),
    }),
  /** This device's keys again: before the wallet exists with the password they were made with, later (unlocked) the
   * next batch from `start`. */
  exportMultisigKeys: (r: { password?: string; count?: number; start?: number; frameBytes?: number }) =>
    rpc<KeyBundle & { key_id: string }>("exportmultisigkeys", {
      ...(r.password === undefined ? {} : { password: r.password }),
      ...(r.count === undefined ? {} : { count: r.count }),
      ...(r.start === undefined ? {} : { start: r.start }),
      ...(r.frameBytes === undefined ? {} : { frame_bytes: r.frameBytes }),
    }),
  /** The setup and its fingerprint (`dryRun`: nothing is written), or the shared wallet itself (with `setupId`, the
   * fingerprint the cosigners compared), from this device's own waiting keys. `cosigners` are the key files (or their
   * frames), this device's own among them, in any order: the setup lists them by key ID. */
  createMultisig: (r: { threshold: number; cosigners: unknown[]; password: string; dryRun: boolean; setupId?: string }) =>
    rpc<SharedSetup & { birth_height?: number }>("createmultisig", {
      threshold: r.threshold,
      cosigners: r.cosigners,
      own_keys: true,
      by_key_id: true,
      password: r.password,
      ...(r.dryRun ? { dry_run: true } : {}),
      ...(r.setupId === undefined ? {} : { setup_id: r.setupId }),
    }),
  /** A cosigner's shared wallet again, from its recovery words (or the sheets of split words) and the setup file, whose
   * order of cosigners and fingerprint it keeps; `dryRun`: the setup and this cosigner's place only. */
  restoreMultisig: (r: RestoreShared & { dryRun: boolean }) =>
    rpc<SharedSetup & { birth_height?: number }>("createmultisig", {
      threshold: r.setup.threshold,
      cosigners: r.setup.cosigners,
      setup_id: r.setup.setupId,
      restore: true,
      password: r.password,
      ...("mnemonic" in r.words ? { mnemonic: r.words.mnemonic } : { shares: r.words.sheets }),
      ...(r.passphrase ? { passphrase: r.passphrase } : {}),
      ...(r.dryRun ? { dry_run: true } : {}),
    }),
  /** Set this device's waiting keys aside (sealed, under another name), so that a wallet or new keys can be made. */
  discardMultisigKeys: () => rpc<{ kept_as: string }>("discardmultisigkeys"),
  /** The person says the setup file is saved. */
  recordSetupSaved: () => rpc<null>("recordsetupsaved"),
  /** Take a shared wallet made from a wrong setup away (only one no payment ever reached): this device's keys wait again for
   * their shared wallet, and the wallet's files stay under another name. */
  discardMultisigWallet: (password: string, setupId: string) =>
    rpc<{ kept_as: string }>("discardmultisigwallet", { password, setup_id: setupId }),
  /** Later batches of every cosigner's keys, in setup order; with `dryRun` the new fingerprint only, else with `setupId`, the
   * new fingerprint the cosigners compared. */
  importMultisigKeys: (cosigners: unknown[], dryRun: boolean, setupId?: string) =>
    rpc<SharedSetup & { keys_left?: { receive: number; change: number } }>("importmultisigkeys", {
      cosigners,
      ...(dryRun ? { dry_run: true } : {}),
      ...(setupId === undefined ? {} : { setup_id: setupId }),
    }),
  /** The shared wallet's setup as a backup file (public keys only). */
  exportMultisigSetup: () => rpc<Record<string, unknown>>("exportmultisigsetup"),
  /** Copies of one payment signed by different cosigners, merged. */
  combinePslt: (pslts: string[]) => rpc<{ pslt: string; complete: boolean }>("combinepslt", { pslts }),
  /** The frames of an animated QR code for a PSLT (SPEC [WAL-10]). */
  psltFrames: (pslt: string, frameBytes?: number) =>
    rpc<{ frames: string[] }>("encodepsltframes", frameBytes === undefined ? { pslt } : { pslt, frame_bytes: frameBytes }),
  /** The PSLT that frames carry; refused unless every frame is there and the checksum matches. */
  psltFromFrames: (frames: string[]) => rpc<{ pslt: string }>("decodepsltframes", { frames }),
  /** A replacement for a pending payment at a higher fee rate (default: the node's estimate, at
   * least a quarter above the current rate). */
  createBump: (txid: string, allowHighFee = false) =>
    rpc<Created & { replaces: string }>("createbumppslt", { txid, ...(allowHighFee ? { allow_high_fee: true } : {}) }),
  /** A child that spends this wallet's output of a pending received payment with a fee that pulls
   * both into a block (CPFP), at the node's estimate. */
  createChild: (txid: string, allowHighFee = false) =>
    rpc<Created & { parent: string }>("createcpfppslt", { txid, ...(allowHighFee ? { allow_high_fee: true } : {}) }),
  decode: (pslt: string) => rpc<Decoded>("decodepslt", { pslt }),
  /** What an offline signer's watch-only export holds (its `LTRW/` frames). */
  decodeWatchFrames: (frames: string[]) => rpc<import("./signer").WatchSummary>("decodewatchframes", { frames }),
  /** A watch-only wallet of an offline signer's export (only where no wallet is loaded). */
  createWatchOnly: (frames: string[]) => rpc<{ keys: number }>("createwatchonly", { keys: frames }),
  createInvoice: (r: { amount: string; label?: string; message?: string; expires_in?: number }) =>
    rpc<Invoice>("createinvoice", r),
  invoice: (id: number) => rpc<Invoice>("getinvoice", { id }),
  invoices: () => rpc<Invoice[]>("listinvoices"),
  /** `allowHighFee`: sign although the fee is above the signer's limits (SPEC [WAL-4]), as a
   * confirmed uneconomic payment's always is. */
  sign: (pslt: string, allowHighFee = false) =>
    rpc<{ pslt: string; signed: number; complete: boolean }>("signpslt", {
      pslt,
      ...(allowHighFee ? { allow_high_fee: true } : {}),
    }),
  broadcast: (pslt: string) => rpc<{ txid: string }>("finalizepslt", { pslt, broadcast: true }),
  /** A message signature (SPEC [WAL-11]), base64; the wallet must be unlocked. */
  signMessage: (address: string, message: string) => rpc<string>("signmessage", { address, message }),
  /** True when the key of `address` signed exactly `message` on this network. */
  verifyMessage: (address: string, signature: string, message: string) =>
    rpc<boolean>("verifymessage", { address, signature, message }),
  health: () => rpc<WalletHealth>("getwallethealth"),
  /** The history as CSV text (docs/WALLET.md, "Exporting the history"). */
  exportTransactions: () => rpc<string>("exporttransactions"),
  events: (count = 100) => rpc<WalletEvent[]>("listwalletevents", { count }),
  savingsInfo: () => rpc<SavingsInfo>("getsavingsinfo"),
  /** The savings lock to receive into: the same one until something pays it, unless `fresh`. */
  savingsLock: (kind: SavingsKind, fresh = false) => rpc<SavingsLock>("getsavingslock", { kind, new: fresh }),
  /** Look further for payments (SPEC [WAL-5]): keep `gap` unused addresses past the last used one
   * and scan again from the birth height. An HD wallet must be unlocked. */
  rescan: (gap: number) =>
    rpc<{ rescanning_from: number; gap_window: number; keypool: { receive: number; change: number } }>("rescan", { gap }),
  /** The plan, changing nothing. */
  planMigration: (r: MigrationRequest) => rpc<MigrationPlan>("migrate", { ...r, dry_run: true }),
  /** Send the batches due now and keep the rest as the migration in progress (wallet unlocked). Give
   * the plan shown (savings.ts `runRequest`): the service refuses a run whose plan has changed. */
  runMigration: (r: MigrationRequest & { expect_batches: string[][] }) =>
    rpc<MigrationPlan>("migrate", { ...r, dry_run: false }),
  cancelMigration: () => rpc<{ cancelled: boolean }>("migrate", { cancel: true }),
};

// ---------------------------------------------------------------------------------------------------
// Everyday features (docs/WALLET.md, "Everyday features"). Each is a plain call of the wallet API.
// ---------------------------------------------------------------------------------------------------

/** One payment output: an address and the coins it gets, as the wallet writes them (`"1.5"`). */
export interface PaymentOutput {
  address: string;
  amount: string;
}

/** A PSLT that sends everything: `amount` is what the address gets, the fee already taken out of it. */
export type SendAllCreated = { pslt: string; fee_rate: number } & Amounts<"fee" | "amount">;

/** A payment to one or more addresses, unsigned. An address appears once. */
export function createPayments(
  outputs: PaymentOutput[],
  feeRate: number,
  choices: SpendChoices = {},
): Promise<Created> {
  const object: Record<string, string> = {};
  for (const o of outputs) object[o.address] = o.amount;
  return rpc<Created>("createpslt", { outputs: object, fee_rate: feeRate, ...choices });
}

/** Everything the wallet can spend (or the coins chosen) to one address, the fee taken from the amount. */
export function createSendAll(address: string, feeRate: number, choices: SpendChoices = {}): Promise<SendAllCreated> {
  return rpc<SendAllCreated>("createsendallpslt", { address, fee_rate: feeRate, ...choices });
}

/** A replacement for a pending payment that pays only this wallet, at a higher fee rate (default: the
 * node's estimate, at least a quarter above the current rate): the same coins come back to it. */
export function createCancel(txid: string, allowHighFee = false): Promise<Created & { replaces: string }> {
  return rpc<Created & { replaces: string }>("createcancelpslt", { txid, ...(allowHighFee ? { allow_high_fee: true } : {}) });
}

/** What History can search for: all that are given must hold. Dates are Unix seconds, amounts decimal LTR. */
export interface HistoryFilter {
  /** Text in the transaction id, its label, an address it pays or that address's label. */
  query?: string;
  direction?: "in" | "out";
  since?: number;
  until?: number;
  min_amount?: string;
  max_amount?: string;
}

/** A page of the history that meets `filter`, newest first. */
export function searchHistory(count: number, skip: number, filter: HistoryFilter = {}): Promise<HistoryTx[]> {
  return rpc<HistoryTx[]>("listtransactions", { count, skip, ...filter });
}

/** The addresses this wallet has paid, newest first. */
export function pastRecipients(): Promise<string[]> {
  return rpc<string[]>("listrecipients");
}

/** Make a wallet with an optional recovery passphrase: the words alone then open a different, empty wallet. */
export function createWalletWith(password: string, passphrase: string) {
  return rpc<{ mnemonic: string; birth_height: number }>("createwallet", { password, ...(passphrase ? { passphrase } : {}) });
}
