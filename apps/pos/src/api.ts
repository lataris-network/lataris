// The till's connection: a browser session with the local POS server (apps/pos/server), which holds
// the wallet service's credentials and passes on only `createinvoice` and `getinvoice`. The SDK's
// `WalletSession` speaks its protocol; `WalletClient` checks every answer, the payment link included.

import { AuthError, HttpError, type Invoice, RpcCode, RpcError, TransportError, WalletClient, WalletSession } from "@ltr/sdk";
import { hasTokenParam, tokenFromInput, tokenFromLink } from "./token";

export interface Till {
  client: WalletClient;
  session: WalletSession;
}

/**
 * Connect: sign in with the access token in the page address (`#token=…`, see ./token.ts), or
 * resume the session this browser has. `null` when the server wants a token. A `token=` hash is
 * removed from the address bar and history first, whether or not it holds a usable token.
 */
export async function connect(location: Location = window.location, history: History = window.history): Promise<Till | null> {
  const hash = location.hash;
  const token = tokenFromLink(hash);
  if (hasTokenParam(hash)) history.replaceState(null, "", `${location.pathname}${location.search}`);
  let session: WalletSession | null;
  if (token !== null) {
    session = await WalletSession.signIn(token);
  } else {
    session = await WalletSession.resume();
  }
  if (session === null) return null;
  return { session, client: new WalletClient(session, session.network) };
}

/** Sign in with a token typed or pasted on the sign-in screen. */
export async function signIn(text: string): Promise<Till> {
  const session = await WalletSession.signIn(tokenFromInput(text));
  return { session, client: new WalletClient(session, session.network) };
}

/**
 * Why the till cannot reach its server, as one plain sentence for the cashier: the server's own reason
 * when it gave one ("The wallet service could not be reached."), never the SDK's "session: HTTP 502:"
 * prefix.
 */
export function unreachable(e: unknown): string {
  if (e instanceof TransportError) {
    return e.timedOut ? "The point-of-sale server did not answer in time." : "The point-of-sale server did not answer.";
  }
  if (e instanceof HttpError) {
    let said = "";
    try {
      const b = JSON.parse(e.body) as { error?: unknown } | null;
      if (b !== null && typeof b === "object" && typeof b.error === "string") said = b.error.trim();
    } catch {
      // Not JSON: no reason of its own to show.
    }
    return said ? sentence(said) : `The point-of-sale server answered with an error (HTTP ${e.status}).`;
  }
  return "The point-of-sale server sent an answer that could not be read.";
}

/** `"the wallet service could not be reached"` → `"The wallet service could not be reached."` */
function sentence(text: string): string {
  const t = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?…]$/.test(t) ? t : `${t}.`;
}

/** True when the server no longer knows this browser's session (it restarted, or it expired). */
export function sessionLost(e: unknown): boolean {
  return e instanceof AuthError;
}

/**
 * True when the till can no longer follow an invoice: `getinvoice` was refused as an unknown
 * invoice (-8). The POS server follows only invoices it made since it started, so after a restart
 * it refuses the ones before; the wallet refuses an id it does not have. The till only ever asks for
 * ids it was given, so this is never a typing mistake.
 */
export function invoiceLost(e: unknown): boolean {
  return e instanceof RpcError && e.method === "getinvoice" && e.code === RpcCode.INVALID_PARAMETER;
}

const OPEN_KEY = "ltr-pos-open-invoice";

/**
 * The invoice this tab is showing, kept in `sessionStorage` so a page reload reopens it rather than
 * dropping a sale that may still be paid. `null` to forget it.
 */
export function rememberOpenInvoice(id: number | null, storage?: Pick<Storage, "setItem" | "removeItem">): void {
  try {
    // Reading `sessionStorage` itself throws where storage is disabled.
    const s = storage ?? globalThis.sessionStorage;
    if (id === null) s.removeItem(OPEN_KEY);
    else s.setItem(OPEN_KEY, String(id));
  } catch {
    // Storage may be unavailable (private modes, quotas): the till then works without it.
  }
}

/** The invoice this tab was showing before a reload, if any. */
export function openInvoice(storage?: Pick<Storage, "getItem">): number | null {
  try {
    const text = (storage ?? globalThis.sessionStorage).getItem(OPEN_KEY);
    if (text === null || !/^[1-9][0-9]{0,15}$/.test(text)) return null;
    const id = Number(text);
    return Number.isSafeInteger(id) ? id : null;
  } catch {
    return null;
  }
}

export async function charge(till: Till, units: bigint, note: string): Promise<Invoice> {
  return till.client.createInvoice({ amount: units, ...(note.trim() ? { label: note.trim() } : {}) });
}

export async function refresh(till: Till, id: number, signal?: AbortSignal): Promise<Invoice> {
  return till.client.getInvoice(id, signal ? { signal } : undefined);
}
