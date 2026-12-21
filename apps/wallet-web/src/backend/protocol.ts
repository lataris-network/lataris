// The message API between the page and the vault's worker (src/vault/worker.ts). The page never holds the
// seed, a key, the rows' key or a decrypted row: it sends operations and wallet calls, and gets results that
// hold none of them. Passwords and words go in as UTF-8 bytes in transferred buffers, which the worker wipes
// once the core has copied them; the words come out only while a wallet is being created.

/** Where the vault stands in the worker. */
export type WorkerState = "none" | "closed" | "view" | "unlocked";

/** Bytes the page transfers (and so no longer holds) and the worker wipes after use. */
export type Secret = Uint8Array;

export type Op =
  /**
   * Claim the vault's store for this tab (`owner.token`; `steal`: "Use it here", or the tab holds the Web Lock),
   * load the core and open the stored vault (sealed). Refused with code -68 when another tab holds the store.
   * `timeScale`: the end-to-end tests' fast clock (regtest only).
   */
  | { op: "start"; owner: { token: string; steal: boolean }; timeScale?: number }
  /** A wallet method (walletd's names and JSON); `unlock`, `lock` and `changepassword` map to the vault's own. */
  | { op: "call"; method: string; params: unknown }
  | { op: "newwords" }
  | { op: "showwords" }
  | { op: "quiz" }
  | { op: "confirmwords"; words: Secret }
  /** The words being created as sheets (docs/WALLET.md, "Split recovery words"): only before the vault is sealed. */
  | { op: "newsheets"; threshold: number; count: number }
  | { op: "confirmsheets"; sheets: Secret }
  /** Null, or why the sheets (one per line) do not restore a wallet: the reason and figures, as JSON. */
  | { op: "sheetsproblem"; sheets: Secret }
  | { op: "create"; password: Secret; passphrase: Secret }
  | { op: "restoresheets"; sheets: Secret; passphrase: Secret; password: Secret; replace: boolean }
  | { op: "restore"; words: Secret; passphrase: Secret; password: Secret; replace: boolean; failAt?: number }
  | { op: "import"; file: Uint8Array; password: Secret; newPassword: Secret; replace: boolean }
  | { op: "unlock"; password: Secret }
  | { op: "changepassword"; old: Secret; next: Secret }
  | { op: "lock" }
  | { op: "close" }
  | { op: "export" }
  | { op: "forget" }
  | { op: "activity" }
  | { op: "visibility"; hidden: boolean }
  | { op: "status" }
  | { op: "setautolock"; minutes: number }
  | { op: "setpersisted"; persisted: boolean | null }
  | { op: "keepdata" };

export type Request = { id: number } & Op;

/** A refusal: `code` is a vault code (src/browser/vault.tsx, `VaultCode`) or a wallet RPC code. */
export interface WireError {
  code: number;
  message: string;
  wait_secs?: number;
  /** The wallet error's `data` (docs/RPC.md, "Error reasons"). */
  data?: unknown;
}

export type Reply = { id: number; result: unknown } | { id: number; error: WireError };

/** `status`'s answer. */
export interface Status {
  state: WorkerState;
  network: string;
  autolockMinutes: number;
  persisted: boolean | null;
  signingLeftSecs: number | null;
  epoch: number | null;
  /** The persist notice is owed (a wallet made here while storage is not persisted, not yet answered). */
  keepData: boolean;
}

export type Event =
  | { event: "state"; status: Status }
  /** The vault cannot go on: `testnet_reset`, `inconsistent`, `wasm`, `integrity`, `elsewhere` (another tab took it). */
  | { event: "fatal"; code: string }
  /** A restore's scan: addresses asked about, transactions found. */
  | { event: "progress"; keys: number; found: number }
  /** The wallet changed (a sync found something, a payment was sent): views refresh. */
  | { event: "changed" };

export function isReply(m: unknown): m is Reply {
  return typeof m === "object" && m !== null && "id" in m && typeof (m as { id: unknown }).id === "number";
}

export function isEvent(m: unknown): m is Event {
  return typeof m === "object" && m !== null && "event" in m;
}

/** UTF-8 bytes of `s`, to transfer. */
export function secret(s: string): Secret {
  return new TextEncoder().encode(s);
}
