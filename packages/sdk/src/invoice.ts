// Invoices ([WAL-8]) as the wallet service reports them, and their status in words. The status
// is computed by the service from its own view of the chain every time it is asked for; this module
// only describes it. Never "final", and never "paid" for a payment that is not in a block yet.

import { parseAddress } from "./address.js";
import { confirmationsText } from "./confirm.js";
import { ResponseError } from "./errors.js";
import { bool, int, obj, optStr, str, strings, units } from "./json.js";
import type { Network } from "./network.js";
import { parsePaymentUri } from "./uri.js";

/** Where an invoice stands (docs/WALLET.md, "Payment requests"). */
export type InvoiceState = "unpaid" | "pending" | "paid" | "underpaid" | "overpaid" | "expired";

/** Every state. */
export const INVOICE_STATES: readonly InvoiceState[] = ["unpaid", "pending", "paid", "underpaid", "overpaid", "expired"];

/** An invoice and its status now. Amounts are bigint units. */
export interface Invoice {
  /** Its number in this wallet (from 1). */
  id: number;
  /** A receive address handed out for this invoice alone. */
  address: string;
  /** Its canonical `lataris:` payment link. */
  uri: string;
  /** The amount asked for. */
  amount: bigint;
  label: string | null;
  message: string | null;
  /** Unix seconds. */
  created: number;
  /** Unix seconds: when it stops waiting for payment. */
  expires: number;
  status: InvoiceState;
  /** Some payment arrived, and the wallet first saw every one at or after `expires` (when it expired). */
  late: boolean;
  /**
   * For `paid` and `overpaid`: the fewest confirmations among the deepest payments that make up the
   * amount; for `underpaid`: the fewest of all payments; otherwise 0. Never final.
   */
  confirmations: number;
  /** Everything paid to the address by transactions in the active chain or the mempool. */
  received: bigint;
  /** The part of `received` not in a block yet. */
  unconfirmed: bigint;
  txids: string[];
}

/** True when payments in blocks make up the amount (`paid` or `overpaid`). */
export function isSettled(invoice: Pick<Invoice, "status">): boolean {
  return invoice.status === "paid" || invoice.status === "overpaid";
}

/** A tone for showing a status: matches `@ltr/ui-kit`'s badge tones. */
export type StatusTone = "ok" | "warn" | "info" | "muted";

/**
 * The status in words, as the web wallet shows it. A late payment keeps its amount state:
 * "Underpaid, after it expired".
 */
export function invoiceStatusText(
  invoice: Pick<Invoice, "status" | "confirmations" | "late">,
): { tone: StatusTone; text: string } {
  const confirmations = confirmationsText(invoice.confirmations);
  const after = invoice.late ? ", after it expired" : "";
  switch (invoice.status) {
    case "unpaid":
      return { tone: "info", text: "Waiting for payment" };
    case "pending":
      return {
        tone: "warn",
        text: invoice.late ? "Payment seen after it expired, not in a block yet" : "Payment seen, not in a block yet",
      };
    case "paid":
      return { tone: invoice.late ? "warn" : "ok", text: `Paid${after} · ${confirmations}` };
    case "underpaid":
      return { tone: "warn", text: `Underpaid${after} · ${confirmations}` };
    case "overpaid":
      return { tone: invoice.late ? "warn" : "ok", text: `Overpaid${after} · ${confirmations}` };
    case "expired":
      return { tone: "muted", text: "Expired unpaid" };
  }
}

function isState(s: string): s is InvoiceState {
  return (INVOICE_STATES as readonly string[]).includes(s);
}

/**
 * An invoice from `createinvoice`, `getinvoice` or `listinvoices`, checked: every field as
 * documented, each amount's two forms agreeing, and its `uri` a valid payment link (for `network`,
 * when given) that pays exactly this invoice's address and amount, so the link a payer is shown
 * cannot ask for something else. Throws `ResponseError`.
 */
export function readInvoice(value: unknown, network?: Network): Invoice {
  const what = "invoice";
  const o = obj(value, what);
  const status = str(o, "status", what);
  if (!isState(status)) throw new ResponseError(`${what}: unknown status ${JSON.stringify(status)}`);
  const invoice: Invoice = {
    id: int(o, "id", what),
    address: str(o, "address", what),
    uri: str(o, "uri", what),
    amount: units(o, "amount", what),
    label: optStr(o, "label", what),
    message: optStr(o, "message", what),
    created: int(o, "created", what),
    expires: int(o, "expires", what),
    status,
    late: bool(o, "late", what),
    confirmations: int(o, "confirmations", what),
    received: units(o, "received", what),
    unconfirmed: units(o, "unconfirmed", what),
    txids: strings(o, "txids", what),
  };
  let net: Network;
  try {
    net = parseAddress(invoice.address, network).network;
  } catch (cause) {
    throw new ResponseError(`${what} ${invoice.id}: its address is not valid${network ? ` for ${network}` : ""}`, { cause });
  }
  let request;
  try {
    request = parsePaymentUri(invoice.uri, net);
  } catch (cause) {
    throw new ResponseError(`${what} ${invoice.id}: its payment link is not valid`, { cause });
  }
  if (request.address !== invoice.address || request.amount !== invoice.amount) {
    throw new ResponseError(`${what} ${invoice.id}: its payment link does not ask for its address and amount`);
  }
  if (invoice.unconfirmed > invoice.received) {
    throw new ResponseError(`${what} ${invoice.id}: more unconfirmed than received`);
  }
  return invoice;
}
