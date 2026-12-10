// A typed client for `latarisd`'s JSON-RPC API (docs/RPC.md). Server-side only: the node's
// credentials never belong in a browser. Typed methods cover what applications usually need; any
// other method is reachable through `call`.

import { parseAddress } from "./address.js";
import { LtrError, ResponseError } from "./errors.js";
import { bool, hash, int, type JsonObject, obj, optInt, str, units } from "./json.js";
import { isNetwork, type Network } from "./network.js";
import {
  type BatchCall,
  type BatchResult,
  type CallOptions,
  JsonRpcClient,
  type RpcClientOptions,
  type RpcParams,
  type RpcTransport,
} from "./rpc.js";

export interface BlockchainInfo {
  chain: Network;
  /** Height of the active chain's tip. */
  blocks: number;
  /** Height of the best header known. */
  headers: number;
  bestBlockHash: string;
  /** Unix seconds: the tip's time. */
  time: number;
  medianTime: number;
  pruned: boolean;
  /** The lowest height whose block is stored, when pruned. */
  pruneHeight: number | null;
  raw: JsonObject;
}

export interface MempoolInfo {
  /** Transactions. */
  size: number;
  /** Total virtual size. */
  bytes: number;
  totalFee: bigint;
  /** Units per virtual byte. */
  minRelayFeeRate: number;
  raw: JsonObject;
}

export interface FeeEstimate {
  /** Units per virtual byte. */
  feeRate: number;
  blocks: number;
  /** `history`: from how fast transactions confirmed ([POL-12]); `mempool` while there is too little. */
  source: string;
}

export type NodeAddressCheck =
  | { valid: true; address: string; network: Network; type: string }
  | { valid: false; error: string };

export interface TxOut {
  value: bigint;
  confirmations: number;
  coinbase: boolean;
  address: string | null;
  raw: JsonObject;
}

function hex(value: string, what: string): string {
  if (!/^(?:[0-9a-fA-F]{2})+$/.test(value)) throw new LtrError(`${what} must be hex`);
  return value.toLowerCase();
}

function checkHash(value: string, what: string): string {
  if (!/^[0-9a-fA-F]{64}$/.test(value)) throw new LtrError(`${what} must be 64 hex digits`);
  return value.toLowerCase();
}

/** A client for `latarisd`: `new NodeClient({ url, auth: cookieAuth(path) })`. */
export class NodeClient {
  readonly #rpc: RpcTransport & { batch?: JsonRpcClient["batch"] };

  constructor(transport: RpcTransport | RpcClientOptions) {
    this.#rpc = "call" in transport && typeof transport.call === "function" ? transport : new JsonRpcClient(transport as RpcClientOptions);
  }

  /** Any method, unchecked: the raw JSON result. The node takes positional parameters. */
  call(method: string, params: RpcParams = [], options?: CallOptions): Promise<unknown> {
    return this.#rpc.call(method, params, options);
  }

  /** Several calls in one request (only with a `JsonRpcClient` transport). */
  batch(calls: readonly BatchCall[], options?: CallOptions): Promise<BatchResult[]> {
    if (this.#rpc.batch === undefined) throw new LtrError("this transport does not batch");
    return this.#rpc.batch(calls, options);
  }

  async getBlockchainInfo(options?: CallOptions): Promise<BlockchainInfo> {
    const what = "getblockchaininfo";
    const o = obj(await this.call(what, [], options), what);
    const chain = str(o, "chain", what);
    if (!isNetwork(chain)) throw new ResponseError(`${what}: unknown chain ${JSON.stringify(chain)}`);
    return {
      chain,
      blocks: int(o, "blocks", what),
      headers: int(o, "headers", what),
      bestBlockHash: hash(o.bestblockhash, `${what}: bestblockhash`),
      time: int(o, "time", what),
      medianTime: int(o, "mediantime", what),
      pruned: o.pruned === undefined ? false : bool(o, "pruned", what),
      pruneHeight: optInt(o, "pruneheight", what),
      raw: o,
    };
  }

  async getBlockCount(options?: CallOptions): Promise<number> {
    const n = await this.call("getblockcount", [], options);
    if (typeof n !== "number" || !Number.isSafeInteger(n) || n < 0) throw new ResponseError("getblockcount: not a height");
    return n;
  }

  async getBestBlockHash(options?: CallOptions): Promise<string> {
    return hash(await this.call("getbestblockhash", [], options), "getbestblockhash");
  }

  async getBlockHash(height: number, options?: CallOptions): Promise<string> {
    if (!Number.isSafeInteger(height) || height < 0) throw new LtrError("a height is a whole number from 0");
    return hash(await this.call("getblockhash", [height], options), "getblockhash");
  }

  /** The header as JSON (`confirmations` is -1 off the active chain). */
  async getBlockHeader(blockHash: string, options?: CallOptions): Promise<JsonObject> {
    return obj(await this.call("getblockheader", [checkHash(blockHash, "the block hash"), true], options), "getblockheader");
  }

  /** The block as JSON: verbosity 1 lists txids, 2 whole transactions. */
  async getBlock(blockHash: string, verbosity: 1 | 2 = 1, options?: CallOptions): Promise<JsonObject> {
    return obj(await this.call("getblock", [checkHash(blockHash, "the block hash"), verbosity], options), "getblock");
  }

  /** A transaction as JSON (from the mempool, the given block, or the transaction index). */
  async getRawTransaction(txid: string, blockHash?: string, options?: CallOptions): Promise<JsonObject> {
    const params: unknown[] = [checkHash(txid, "the txid"), true];
    if (blockHash !== undefined) params.push(checkHash(blockHash, "the block hash"));
    return obj(await this.call("getrawtransaction", params, options), "getrawtransaction");
  }

  /** Broadcast a signed transaction; resolves to its txid. A rejection is an `RpcError` (-26 names the rule). */
  async sendRawTransaction(txHex: string, options?: CallOptions): Promise<string> {
    return hash(await this.call("sendrawtransaction", [hex(txHex, "the transaction")], options), "sendrawtransaction");
  }

  /** An unspent output, or `null` when spent or unknown. */
  async getTxOut(txid: string, vout: number, includeMempool = true, options?: CallOptions): Promise<TxOut | null> {
    if (!Number.isSafeInteger(vout) || vout < 0) throw new LtrError("an output index is a whole number from 0");
    const v = await this.call("gettxout", [checkHash(txid, "the txid"), vout, includeMempool], options);
    if (v === null) return null;
    const what = "gettxout";
    const o = obj(v, what);
    const lock = o.lock;
    const address =
      typeof lock === "object" && lock !== null && typeof (lock as { address?: unknown }).address === "string"
        ? (lock as { address: string }).address
        : null;
    return {
      value: units(o, "value", what),
      confirmations: int(o, "confirmations", what),
      coinbase: bool(o, "coinbase", what),
      address,
      raw: o,
    };
  }

  async getMempoolInfo(options?: CallOptions): Promise<MempoolInfo> {
    const what = "getmempoolinfo";
    const o = obj(await this.call(what, [], options), what);
    const fee = o.total_fee_units;
    if (typeof fee !== "number" || !Number.isSafeInteger(fee) || fee < 0) {
      throw new ResponseError(`${what}: total_fee_units is not a whole number`);
    }
    return {
      size: int(o, "size", what),
      bytes: int(o, "bytes", what),
      totalFee: BigInt(fee),
      minRelayFeeRate: int(o, "minrelayfeerate", what),
      raw: o,
    };
  }

  /** The fee rate to confirm within `confTarget` blocks (1 to 1,008). */
  async estimateSmartFee(confTarget: number, options?: CallOptions): Promise<FeeEstimate> {
    if (!Number.isSafeInteger(confTarget) || confTarget < 1 || confTarget > 1_008) {
      throw new LtrError("the confirmation target is 1 to 1,008 blocks");
    }
    const what = "estimatesmartfee";
    const o = obj(await this.call(what, [confTarget], options), what);
    return { feeRate: int(o, "feerate", what), blocks: int(o, "blocks", what), source: str(o, "source", what) };
  }

  /** The node's verdict on an address for its network. */
  async validateAddress(address: string, options?: CallOptions): Promise<NodeAddressCheck> {
    const what = "validateaddress";
    const o = obj(await this.call(what, [address], options), what);
    if (!bool(o, "isvalid", what)) return { valid: false, error: str(o, "error", what) };
    const network = str(o, "network", what);
    if (!isNetwork(network)) throw new ResponseError(`${what}: unknown network`);
    const a = str(o, "address", what);
    const lock = obj(o.lock, `${what}: lock`);
    // The node's verdict must agree with the local parser's.
    parseAddress(a, network);
    return { valid: true, address: a, network, type: str(lock, "type", `${what}: lock`) };
  }

  async getConnectionCount(options?: CallOptions): Promise<number> {
    const n = await this.call("getconnectioncount", [], options);
    if (typeof n !== "number" || !Number.isSafeInteger(n) || n < 0) throw new ResponseError("getconnectioncount: not a count");
    return n;
  }
}
