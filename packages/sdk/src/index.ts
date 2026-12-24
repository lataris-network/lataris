// @ltr/sdk: a typed, dependency-free client for the Lataris node RPC and ltr-walletd. Runs in Node 22
// and later and in browsers (credentials are refused in a browser: see `BrowserCredentialsError`).
// Server-only helpers (cookie files) are in `@ltr/sdk/node`.

export {
  type AddressKind,
  type AddressOptions,
  encodeAddress,
  isValidAddress,
  type ParsedAddress,
  parseAddress,
} from "./address.js";
export {
  type AmountInput,
  DUST_LIMIT,
  formatLtr,
  formatLtrFixed,
  MAX_MONEY,
  parseLtr,
  toPositiveUnits,
  toUnits,
  UNITS_PER_LTR,
} from "./amount.js";
export {
  BLOCK_SECONDS,
  CONFIRMATION_CAVEAT,
  confirmationMeter,
  confirmationsText,
  meterSteps,
  type Meter,
  type MeterStage,
  type MeterStep,
} from "./confirm.js";
export * from "./errors.js";
export {
  type Invoice,
  INVOICE_STATES,
  type InvoiceState,
  invoiceStatusText,
  isSettled,
  readInvoice,
  type StatusTone,
} from "./invoice.js";
export type { JsonObject } from "./json.js";
export { DEFAULT_RPC_PORT, DEFAULT_WALLET_PORT, HRP, isNetwork, type Network, NETWORKS } from "./network.js";
export {
  type BlockchainInfo,
  type FeeEstimate,
  type MempoolInfo,
  type NodeAddressCheck,
  NodeClient,
  type TxOut,
} from "./node-rpc.js";
export {
  type BatchCall,
  type BatchResult,
  type CallOptions,
  type CredentialSource,
  type Credentials,
  inBrowser,
  JsonRpcClient,
  type RpcClientOptions,
  type RpcParams,
  type RpcTransport,
} from "./rpc.js";
export {
  MAX_PAY_LINK_SECONDS,
  MAX_PAY_REFERENCE,
  MAX_PAY_TEXT_CHARS,
  PAY_LINK_DOMAIN,
  payLinkMessage,
  type PayLinkRequest,
  signPayLink,
} from "./paylink.js";
export { type SessionOptions, tokenFromLink, WalletSession } from "./session.js";
export {
  checkText,
  formatPaymentUri,
  isPaymentUri,
  MAX_TEXT_CHARS,
  MAX_URI_LEN,
  parsePaymentUri,
  type PaymentRequest,
  URI_SCHEME,
} from "./uri.js";
export {
  type AddressCheck,
  type Balances,
  checkRequestId,
  DEFAULT_INVOICE_EXPIRY,
  type FeeChoice,
  type FeeEstimates,
  invoiceParams,
  type InvoiceRequest,
  MAX_FEE_RATE,
  MAX_INVOICE_EXPIRY,
  MAX_REQUEST_ID,
  SEND_TIMEOUT_MS,
  type SendRequest,
  type SendResult,
  type TxStatus,
  WalletClient,
  type WalletClientOptions,
  type WalletInfo,
  type WalletTransaction,
} from "./wallet.js";
