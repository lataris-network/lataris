// Every error the SDK throws is an `LtrError`, one subclass per kind of failure, so callers can
// tell a typo in an amount from a refused link, a wallet that needs unlocking, or a service that
// cannot be reached, without reading message text.

import type { Network } from "./network.js";

/** The base class of every error the SDK throws. */
export class LtrError extends Error {
  override name = "LtrError";
}

/** Why an amount was refused. */
export type AmountErrorReason = "syntax" | "precision" | "range" | "zero" | "type";

/** An amount that is not a valid number of LTR (or of units). */
export class AmountError extends LtrError {
  override name = "AmountError";
  readonly reason: AmountErrorReason;
  constructor(reason: AmountErrorReason, message: string) {
    super(message);
    this.reason = reason;
  }
}

/** Why an address was refused ([ADDR-1]). */
export type AddressErrorReason =
  | "encoding"
  | "case"
  | "checksum"
  | "variant"
  | "prefix"
  | "network"
  | "version"
  | "inactive"
  | "length"
  | "padding";

/** A string that is not a valid Lataris address, or not one for the expected network. */
export class AddressError extends LtrError {
  override name = "AddressError";
  readonly reason: AddressErrorReason;
  /** For `network`: the network the caller expected. */
  readonly expected: Network | undefined;
  /** For `network`: the network the address is for. */
  readonly found: Network | undefined;
  constructor(reason: AddressErrorReason, message: string, networks?: { expected: Network; found: Network }) {
    super(message);
    this.reason = reason;
    this.expected = networks?.expected;
    this.found = networks?.found;
  }
}

/** Why a label or message was refused. */
export type TextErrorReason = "length" | "characters";

/** A label or message longer than 256 characters, or with control or text-direction characters. */
export class TextError extends LtrError {
  override name = "TextError";
  readonly reason: TextErrorReason;
  /** `label`, `message`, or the caller's own name for the field. */
  readonly field: string;
  constructor(reason: TextErrorReason, field: string, message: string) {
    super(message);
    this.reason = reason;
    this.field = field;
  }
}

/** Why a payment link was refused ([WAL-8]). */
export type PaymentUriErrorReason =
  | "scheme"
  | "length"
  | "address"
  | "parameter"
  | "duplicate"
  | "required"
  | "encoding"
  | "amount"
  | "text";

/** A `lataris:` payment link that cannot be used. `cause` holds the underlying error, if any. */
export class PaymentUriError extends LtrError {
  override name = "PaymentUriError";
  readonly reason: PaymentUriErrorReason;
  /** The parameter concerned, when there is one. */
  readonly key: string | undefined;
  constructor(reason: PaymentUriErrorReason, message: string, options?: { key?: string; cause?: unknown }) {
    super(`payment URI: ${message}`, options?.cause === undefined ? undefined : { cause: options.cause });
    this.reason = reason;
    this.key = options?.key;
  }
}

/** The request never got an HTTP answer: the service is down, unreachable, or too slow. */
export class TransportError extends LtrError {
  override name = "TransportError";
  readonly url: string;
  /** True when the request was given up after the timeout. */
  readonly timedOut: boolean;
  constructor(url: string, message: string, options: { timedOut: boolean; cause?: unknown }) {
    super(message, options.cause === undefined ? undefined : { cause: options.cause });
    this.url = url;
    this.timedOut = options.timedOut;
  }
}

/** An HTTP answer other than 200. */
export class HttpError extends LtrError {
  override name = "HttpError";
  readonly status: number;
  /** The start of the response body (at most 500 characters), for diagnosis. */
  readonly body: string;
  constructor(status: number, message: string, body: string) {
    super(message);
    this.status = status;
    this.body = body;
  }
}

/** HTTP 401: the credentials (or the browser session) were refused. */
export class AuthError extends HttpError {
  override name = "AuthError";
}

/** The answer was not what the API documents (not JSON, a missing field, two amounts that disagree). */
export class ResponseError extends LtrError {
  override name = "ResponseError";
}

/**
 * The wallet service does not keep `requestId` (its `getwalletinfo` has no `request_ids`: an older
 * release, which would ignore the id and pay at every repeat). Nothing was sent.
 */
export class RequestIdUnsupportedError extends LtrError {
  override name = "RequestIdUnsupportedError";
}

/** Which field of a pay link was refused. */
export type PayLinkErrorReason = "key" | "amount" | "reference" | "expires" | "text" | "baseUrl";

/** A pay link field the pay listener would refuse (docs/PAY.md). */
export class PayLinkError extends LtrError {
  override name = "PayLinkError";
  readonly reason: PayLinkErrorReason;
  constructor(reason: PayLinkErrorReason, message: string) {
    super(message);
    this.reason = reason;
  }
}

/** Credentials could not be read (a missing or malformed cookie file). */
export class CredentialsError extends LtrError {
  override name = "CredentialsError";
}

/**
 * Node or wallet credentials were given to a client running in a browser. They hold the keys to the
 * whole API (the wallet's can spend), so they stay on a server; a page talks to its own server, or to
 * `ltr-walletd`'s browser session API through `WalletSession`.
 */
export class BrowserCredentialsError extends LtrError {
  override name = "BrowserCredentialsError";
}

/** JSON-RPC error codes the services use (docs/RPC.md, docs/WALLET.md). */
export const RpcCode = {
  PARSE_ERROR: -32700,
  INVALID_REQUEST: -32600,
  METHOD_NOT_FOUND: -32601,
  INVALID_PARAMS: -32602,
  INTERNAL_ERROR: -32603,
  MISC_ERROR: -1,
  WALLET_ERROR: -4,
  INVALID_ADDRESS_OR_KEY: -5,
  WALLET_INSUFFICIENT_FUNDS: -6,
  INVALID_PARAMETER: -8,
  P2P_DISABLED: -9,
  WALLET_UNLOCK_NEEDED: -13,
  WALLET_PASSPHRASE_INCORRECT: -14,
  WALLET_NOT_FOUND: -18,
  DESERIALIZATION_ERROR: -22,
  VERIFY_ERROR: -25,
  VERIFY_REJECTED: -26,
  VERIFY_ALREADY_IN_CHAIN: -27,
} as const;

/** The service answered the call with a JSON-RPC error. */
export class RpcError extends LtrError {
  override name = "RpcError";
  /** The JSON-RPC error code (see `RpcCode`). */
  readonly code: number;
  /** The method that failed. */
  readonly method: string;
  /** The service's own message. */
  readonly rpcMessage: string;
  constructor(code: number, rpcMessage: string, method: string) {
    super(`${method}: ${rpcMessage} (${code})`);
    this.code = code;
    this.method = method;
    this.rpcMessage = rpcMessage;
  }
}

/** -6: the wallet does not hold enough to pay this. */
export class InsufficientFundsError extends RpcError {
  override name = "InsufficientFundsError";
}

/** -13: the wallet must be unlocked first. */
export class WalletLockedError extends RpcError {
  override name = "WalletLockedError";
}

/** -14: wrong wallet password. */
export class WrongPasswordError extends RpcError {
  override name = "WrongPasswordError";
}

/** -18: the wallet service has no wallet loaded. */
export class NoWalletError extends RpcError {
  override name = "NoWalletError";
}

/** The `RpcError` (or subclass) for a JSON-RPC error. */
export function rpcError(code: number, message: string, method: string): RpcError {
  switch (code) {
    case RpcCode.WALLET_INSUFFICIENT_FUNDS:
      return new InsufficientFundsError(code, message, method);
    case RpcCode.WALLET_UNLOCK_NEEDED:
      return new WalletLockedError(code, message, method);
    case RpcCode.WALLET_PASSPHRASE_INCORRECT:
      return new WrongPasswordError(code, message, method);
    case RpcCode.WALLET_NOT_FOUND:
      return new NoWalletError(code, message, method);
    default:
      return new RpcError(code, message, method);
  }
}
