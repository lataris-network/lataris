// The wallet behind the pages (docs/WALLET.md, "The browser wallet"): `walletd`, a wallet service reached
// over JSON-RPC with a signed-in session (the desktop app, a local walletd), or `browser`, the wallet core
// running in this tab's worker over a vault in IndexedDB (wallet.lataris.com). The build chooses one:
// VITE_WALLET_BACKEND=browser builds dist-browser/. The pages call `wallet.*` (api.ts) and never know which.

import type { Session } from "../api";

/** Screens and controls only one backend has. The browser wallet keeps to the everyday ones. */
export type Capability =
  | "invoices"
  | "savings"
  | "transfer"
  | "messages"
  | "coins"
  | "connect"
  | "choose_coins"
  | "cpfp"
  | "work"
  | "db_encryption"
  | "webhooks"
  | "rescan"
  | "restore_test"
  | "multisig"
  | "watchonly"
  | "signin";

export interface WalletBackend {
  readonly kind: "walletd" | "browser";
  /** Whether this backend has `c` (screens and controls without it are not shown). */
  can(c: Capability): boolean;
  /** Call a wallet method (walletd's names and JSON). */
  call<T>(method: string, params?: unknown): Promise<T>;
  /** The current session (`null`: not signed in). The browser backend is always "signed in". */
  session(): Promise<Session | null>;
  /** Sign in with a login link's token (walletd only). */
  signIn?(token: string): Promise<Session>;
  signOut(): Promise<void>;
}

/** True in the browser wallet's build (dist-browser/). */
export const BROWSER = import.meta.env.VITE_WALLET_BACKEND === "browser";

/** What the browser backend lacks: the desktop-only screens (invoices, multisig, watch-only, savings). */
const BROWSER_LACKS: ReadonlySet<Capability> = new Set<Capability>([
  "invoices",
  "savings",
  "transfer",
  "messages",
  "coins",
  "connect",
  "choose_coins",
  "cpfp",
  "work",
  "db_encryption",
  "webhooks",
  "rescan",
  "restore_test",
  "multisig",
  "watchonly",
  "signin",
]);

/** Whether the backend of this build has `c`. */
export function can(c: Capability): boolean {
  return BROWSER ? !BROWSER_LACKS.has(c) : true;
}

let active: WalletBackend | null = null;

/** Use `b` for every wallet call from now on (main.tsx, before the first render; the browser build only). */
export function setBackend(b: WalletBackend): void {
  active = b;
}

/** The backend set by {@link setBackend}; `null` means walletd over this origin's API (api.ts). */
export function activeBackend(): WalletBackend | null {
  return active;
}
