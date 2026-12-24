// A typed client for ltr-walletd's JSON-RPC API (docs/WALLET.md, "API"): balances, addresses,
// sending, and invoices ([WAL-8]). Amounts go in as bigint units or decimal strings of LTR and come
// out as bigint units; nothing passes through a floating-point number. Inputs are checked here
// first, with the service's own rules, so a typo fails before anything is sent; the service checks
// them again.

import { parseAddress } from "./address.js";
import { type AmountInput, DUST_LIMIT, formatLtr, toPositiveUnits } from "./amount.js";
import { AmountError, LtrError, RequestIdUnsupportedError, ResponseError } from "./errors.js";
import { type Invoice, readInvoice } from "./invoice.js";
import { arr, bool, hash, int, type JsonObject, obj, optBool, optInt, optStr, str, units } from "./json.js";
import { isNetwork, type Network } from "./network.js";
import { type CallOptions, type RpcClientOptions, type RpcParams, type RpcTransport, transportOf } from "./rpc.js";
import { checkText, formatPaymentUri } from "./uri.js";

/** The longest an invoice may wait for payment: one year, in seconds. */
export const MAX_INVOICE_EXPIRY = 31_536_000;
/** How long an invoice waits by default: one day, in seconds. */
export const DEFAULT_INVOICE_EXPIRY = 86_400;
/** The highest fee rate the service accepts, in units per virtual byte. */
export const MAX_FEE_RATE = 1_000;
/** The longest `requestId` (docs/WALLET.md, "Paying once"). */
export const MAX_REQUEST_ID = 64;
/**
 * How long a payment may take to answer (ms): longer than the wallet service's own wait for its node
 * (60 s), so a slow broadcast is answered rather than cut off here. A payment that still times out may
 * or may not have been sent: repeat it with the same `requestId`.
 */
export const SEND_TIMEOUT_MS = 90_000;

/** A payment's `requestId` as the service checks it: 1 to 64 characters of `A-Z a-z 0-9 . _ : -`. */
export function checkRequestId(id: string): string {
  if (!/^[A-Za-z0-9._:-]{1,64}$/.test(id)) {
    throw new LtrError(`requestId must be 1 to ${MAX_REQUEST_ID} characters of A-Z, a-z, 0-9, '.', '_', ':' and '-'`);
  }
  return id;
}

export interface Balances {
  /** Spendable now. */
  confirmed: bigint;
  /** Not in a block yet. */
  unconfirmed: bigint;
  /** Mining rewards with fewer than 100 confirmations. */
  immature: bigint;
  total: bigint;
}

/** `getwalletinfo`, the fields every caller needs; the rest are in `raw`. */
export type WalletInfo =
  | { loaded: false; network: Network; nodeHeight: number | null; syncError: string | null; raw: JsonObject }
  | {
      loaded: true;
      network: Network;
      kind: "hd" | "watchonly" | "multisig";
      locked: boolean;
      /** Seconds until it locks again, when unlocked. */
      unlockedFor: number | null;
      syncedHeight: number | null;
      birthHeight: number;
      txCount: number;
      gapExceeded: boolean;
      nodeHeight: number | null;
      /**
       * The node stood at the network's tip when the last successful sync began. `false`: the wallet may not see
       * the newest payments. `null`: not known (no sync yet, or a service that does not say).
       */
      atNetworkTip: boolean | null;
      syncError: string | null;
      balances: Balances;
      raw: JsonObject;
    };

export type AddressCheck =
  | { valid: true; address: string; mine: boolean | null; label: string | null }
  | { valid: false; error: string };

export interface SendResult {
  txid: string;
  fee: bigint;
  vsize: number;
  /** Units per virtual byte. */
  feeRate: number;
  /** Present and true for a repeat of a payment already made under its `requestId`: nothing new was sent. */
  repeated?: true;
}

export interface FeeChoice {
  /** Units per virtual byte. */
  feeRate: number;
  /** The confirmation target it is for, in blocks. */
  blocks: number;
}

export interface FeeEstimates {
  /** False while the node has no fee history: the rates are then the mempool's or the minimum. */
  estimated: boolean;
  fast: FeeChoice;
  normal: FeeChoice;
  slow: FeeChoice;
}

export type TxStatus = "confirmed" | "pending" | "dropped";

export interface WalletTransaction {
  txid: string;
  status: TxStatus;
  height: number | null;
  confirmations: number;
  /** Unix seconds: the block's time, or when the wallet first saw it. */
  time: number;
  coinbase: boolean;
  received: bigint;
  sent: bigint;
  fee: bigint | null;
}

export interface InvoiceRequest {
  /** At least the dust limit (5,000 units, 0.00005 LTR). */
  amount: AmountInput;
  label?: string;
  message?: string;
  /** Seconds, 1 to 31,536,000 (default 86,400). */
  expiresIn?: number;
}

export interface SendRequest {
  address: string;
  amount: AmountInput;
  /** Units per virtual byte, 1 to 1,000. Default: the node's estimate for 6 blocks. */
  feeRate?: number;
  /**
   * Your name for this one payment: a repeat with the same id and parameters answers the first payment
   * (`repeated: true`) and pays nothing new. Repeat a payment that timed out with the same id, never a new one.
   */
  requestId?: string;
}

function readBalances(value: unknown): Balances {
  const o = obj(value, "balances");
  return {
    confirmed: units(o, "confirmed", "balances"),
    unconfirmed: units(o, "unconfirmed", "balances"),
    immature: units(o, "immature", "balances"),
    total: units(o, "total", "balances"),
  };
}

function readNetwork(o: JsonObject, what: string): Network {
  const n = str(o, "network", what);
  if (!isNetwork(n)) throw new ResponseError(`${what}: unknown network ${JSON.stringify(n)}`);
  return n;
}

function feeChoice(value: unknown, what: string): FeeChoice {
  const o = obj(value, what);
  return { feeRate: int(o, "fee_rate", what), blocks: int(o, "blocks", what) };
}

function checkFeeRate(rate: number | undefined): number | undefined {
  if (rate === undefined) return undefined;
  if (!Number.isSafeInteger(rate) || rate < 1 || rate > MAX_FEE_RATE) {
    throw new LtrError(`the fee rate must be a whole number of units per vbyte from 1 to ${MAX_FEE_RATE}`);
  }
  return rate;
}

/**
 * The parameters `createinvoice` takes, checked as the service checks them: an amount of at least
 * the dust limit and at most 21,000,000 LTR, a label and message within 256 characters without
 * control or text-direction characters, an expiry of 1 to 31,536,000 seconds and, with `network`,
 * a payment link no longer than 4,096 bytes. Throws `AmountError`, `TextError`, `PaymentUriError`
 * (reason `length`) or `LtrError`.
 */
export function invoiceParams(request: InvoiceRequest, network?: Network): Record<string, string | number> {
  const amount = toPositiveUnits(request.amount);
  if (amount < DUST_LIMIT) {
    throw new AmountError("range", `an invoice asks for at least ${formatLtr(DUST_LIMIT)} LTR (the dust limit)`);
  }
  const params: Record<string, string | number> = { amount: formatLtr(amount) };
  const label = request.label === undefined ? undefined : checkText("label", request.label);
  const message = request.message === undefined ? undefined : checkText("message", request.message);
  if (label !== undefined) params.label = label;
  if (message !== undefined) params.message = message;
  if (request.expiresIn !== undefined) {
    const e = request.expiresIn;
    if (!Number.isSafeInteger(e) || e < 1 || e > MAX_INVOICE_EXPIRY) {
      throw new LtrError(`expiresIn must be a whole number of seconds from 1 to ${MAX_INVOICE_EXPIRY}`);
    }
    params.expires_in = e;
  }
  if (network !== undefined) {
    // Every address of a network has the same length, so any one shows how long the link will be.
    const sample = parseAddress(SAMPLE[network]).address;
    formatPaymentUri({ address: sample, amount, ...(label ? { label } : {}), ...(message ? { message } : {}) });
  }
  return params;
}

/** One valid address per network (program 7 × 32): only its length is used. */
const SAMPLE: Readonly<Record<Network, string>> = {
  main: "lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursfy7nn6",
  devnet: "tlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursgav5z4",
  regtest: "rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz",
};

export interface WalletClientOptions extends RpcClientOptions {
  /** The wallet's network: addresses and links for another are refused before any call. */
  network?: Network;
}

/**
 * A client for `ltr-walletd`. On a server: `new WalletClient({ url, auth: cookieAuth(path) })`
 * (`cookieAuth` from `@ltr/sdk/node`). In a page `ltr-walletd` serves: `new WalletClient(session)`
 * with a signed-in `WalletSession`.
 */
export class WalletClient {
  readonly #rpc: RpcTransport;
  /** The service said it keeps request ids. */
  #requestIds = false;
  /** The network, when given or once `getWalletInfo` has reported it. */
  network: Network | undefined;

  constructor(transport: RpcTransport | WalletClientOptions, network?: Network) {
    this.#rpc = transportOf(transport);
    this.network = network ?? ("network" in transport && isNetwork(transport.network) ? transport.network : undefined);
  }

  /** Any method, unchecked: the raw JSON result. */
  call(method: string, params?: RpcParams, options?: CallOptions): Promise<unknown> {
    return this.#rpc.call(method, params, options);
  }

  async getWalletInfo(options?: CallOptions): Promise<WalletInfo> {
    const what = "getwalletinfo";
    const o = obj(await this.call("getwalletinfo", [], options), what);
    const network = readNetwork(o, what);
    this.network ??= network;
    const nodeHeight = optInt(o, "node_height", what);
    const syncError = optStr(o, "sync_error", what);
    if (!bool(o, "loaded", what)) return { loaded: false, network, nodeHeight, syncError, raw: o };
    const kind = str(o, "kind", what);
    if (kind !== "hd" && kind !== "watchonly" && kind !== "multisig") {
      throw new ResponseError(`${what}: unknown wallet kind ${JSON.stringify(kind)}`);
    }
    return {
      loaded: true,
      network,
      kind,
      locked: bool(o, "locked", what),
      unlockedFor: optInt(o, "unlocked_for", what),
      syncedHeight: optInt(o, "synced_height", what),
      birthHeight: int(o, "birth_height", what),
      txCount: int(o, "txcount", what),
      gapExceeded: bool(o, "gap_exceeded", what),
      nodeHeight,
      atNetworkTip: optBool(o, "at_network_tip", what),
      syncError,
      balances: readBalances(o.balances),
      raw: o,
    };
  }

  async getBalances(options?: CallOptions): Promise<Balances> {
    return readBalances(await this.call("getbalances", [], options));
  }

  #address(value: unknown, what: string): string {
    if (typeof value !== "string") throw new ResponseError(`${what}: the address is not text`);
    try {
      return parseAddress(value, this.network).address;
    } catch (cause) {
      throw new ResponseError(`${what}: the service returned an invalid address`, { cause });
    }
  }

  /** A new receive address, optionally labelled. */
  async getNewAddress(label?: string, options?: CallOptions): Promise<string> {
    const l = label === undefined ? undefined : checkText("label", label);
    return this.#address(await this.call("getnewaddress", l === undefined ? {} : { label: l }, options), "getnewaddress");
  }

  /** The address to show for receiving: the newest one until something pays it ([WAL-5]). */
  async getReceiveAddress(label?: string, options?: CallOptions): Promise<string> {
    const l = label === undefined ? undefined : checkText("label", label);
    return this.#address(
      await this.call("getreceiveaddress", l === undefined ? {} : { label: l }, options),
      "getreceiveaddress",
    );
  }

  /** The service's verdict on an address: valid for its network, and whether it is the wallet's own. */
  async validateAddress(address: string, options?: CallOptions): Promise<AddressCheck> {
    const what = "validateaddress";
    const o = obj(await this.call("validateaddress", { address }, options), what);
    if (!bool(o, "valid", what)) return { valid: false, error: str(o, "error", what) };
    const mine = o.mine;
    return {
      valid: true,
      address: str(o, "address", what),
      mine: typeof mine === "boolean" ? mine : null,
      label: optStr(o, "label", what),
    };
  }

  /**
   * Pay `amount` to `address`. The address is checked (for the wallet's network, when known) and the
   * amount must be more than zero, before anything is sent. The wallet must be unlocked
   * (`WalletLockedError` otherwise); `InsufficientFundsError` when it cannot pay.
   */
  async send(request: SendRequest, options?: CallOptions): Promise<SendResult> {
    const what = "send";
    const address = parseAddress(request.address, this.network).address;
    const amount = formatLtr(toPositiveUnits(request.amount));
    const feeRate = checkFeeRate(request.feeRate);
    const params: Record<string, string | number> = { address, amount };
    if (feeRate !== undefined) params.fee_rate = feeRate;
    if (request.requestId !== undefined) {
      params.request_id = checkRequestId(request.requestId);
      await this.#requireRequestIds(options);
    }
    const o = obj(await this.call("send", params, { timeoutMs: SEND_TIMEOUT_MS, ...options }), what);
    const r: SendResult = {
      txid: hash(o.txid, `${what}: txid`),
      fee: units(o, "fee", what),
      vsize: int(o, "vsize", what),
      feeRate: int(o, "fee_rate", what),
    };
    if (o.repeated === true) r.repeated = true;
    return r;
  }

  /**
   * Before the first payment with a `requestId`: refuse, sending nothing, unless the service says it
   * keeps them (`getwalletinfo`'s `request_ids`). An older service ignores the id and would pay at
   * every repeat.
   */
  async #requireRequestIds(options?: CallOptions): Promise<void> {
    if (this.#requestIds) return;
    const info = obj(await this.call("getwalletinfo", [], options), "getwalletinfo");
    if (info.request_ids !== true) {
      throw new RequestIdUnsupportedError(
        "this wallet service does not keep request_id (an older release): nothing was sent; update ltr-walletd before paying with a request id",
      );
    }
    this.#requestIds = true;
  }

  async estimateFees(options?: CallOptions): Promise<FeeEstimates> {
    const what = "estimatefees";
    const o = obj(await this.call("estimatefees", [], options), what);
    return {
      estimated: bool(o, "estimated", what),
      fast: feeChoice(o.fast, `${what}: fast`),
      normal: feeChoice(o.normal, `${what}: normal`),
      slow: feeChoice(o.slow, `${what}: slow`),
    };
  }

  /** Newest first. */
  async listTransactions(count = 100, skip = 0, options?: CallOptions): Promise<WalletTransaction[]> {
    const what = "listtransactions";
    return arr(await this.call("listtransactions", { count, skip }, options), what).map((v) => {
      const o = obj(v, what);
      const status = str(o, "status", what);
      if (status !== "confirmed" && status !== "pending" && status !== "dropped") {
        throw new ResponseError(`${what}: unknown status ${JSON.stringify(status)}`);
      }
      return {
        txid: hash(o.txid, `${what}: txid`),
        status,
        height: optInt(o, "height", what),
        confirmations: int(o, "confirmations", what),
        time: int(o, "time", what),
        coinbase: bool(o, "coinbase", what),
        received: units(o, "received", what),
        sent: units(o, "sent", what),
        fee: o.fee_units === undefined ? null : units(o, "fee", what),
      };
    });
  }

  /**
   * A payment request on a fresh receive address ([WAL-8]). The parameters are checked first
   * (`invoiceParams`); the answer is checked by `readInvoice`, its link included.
   */
  async createInvoice(request: InvoiceRequest, options?: CallOptions): Promise<Invoice> {
    const params = invoiceParams(request, this.network);
    return readInvoice(await this.call("createinvoice", params, options), this.network);
  }

  /** An invoice and its status now, as the wallet computes it from the chain. */
  async getInvoice(id: number, options?: CallOptions): Promise<Invoice> {
    if (!Number.isSafeInteger(id) || id < 1) throw new LtrError("an invoice id is a whole number from 1");
    return readInvoice(await this.call("getinvoice", { id }, options), this.network);
  }

  /** Every invoice, newest first. */
  async listInvoices(options?: CallOptions): Promise<Invoice[]> {
    return arr(await this.call("listinvoices", [], options), "listinvoices").map((v) => readInvoice(v, this.network));
  }
}
