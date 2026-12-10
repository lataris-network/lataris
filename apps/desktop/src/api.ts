// The app's commands (src-tauri/src/lib.rs). This screen talks to nothing else: the node's height
// and peers come from the app, which asks the node over its RPC.

import { invoke } from "@tauri-apps/api/core";

export type Network = "main" | "devnet" | "regtest";
export type Phase = "setup" | "starting" | "running" | "offline" | "stopping" | "stopped" | "failed";
/** The app's own node and wallet service; the wallet service against someone else's node; or an
 * offline signer that runs nothing and connects nowhere. */
export type Mode = "local" | "remote" | "cold";
export type ProblemKind = "settings" | "port_in_use" | "program_missing" | "start_failed" | "exited";

export interface Settings {
  network: Network;
  datadir: string;
  prune_mib: number;
  peers?: string[];
  bin_dir?: string;
  web_dir?: string;
  mode?: Mode;
  remote?: RemoteNode;
  watch_only?: boolean;
}

/** A node on another computer. The saved password never reaches this screen. */
export interface RemoteNode {
  host: string;
  rpc_port: number;
  cookie_file?: string;
  rpc_user?: string;
}

/** `getwalletinfo`, as the app reads it. */
export interface WalletSummary {
  loaded: boolean;
  kind: "hd" | "watchonly" | "multisig" | null;
  synced_height: number | null;
  node_height: number | null;
  sync_error: string | null;
}

/** `getwallethealth`'s `backup`. */
export interface Backup {
  has_words: boolean;
  last_verified: number | null;
  days_since: number | null;
  check_due: boolean;
  reminder_days: number;
}

export interface Problem {
  kind: ProblemKind;
  message: string;
  log_tail: string[];
}

export interface ChildView {
  pid: number | null;
  running: boolean;
  port: number;
  program: string | null;
}

export interface Chain {
  chain: string;
  blocks: number;
  headers: number;
  peers: number;
  /** The highest chain a peer past its handshake has shown; null until one has. */
  peer_height: number | null;
  pruned: boolean;
}

export interface Defaults {
  datadir: string;
  prune_mib: number;
  min_prune_mib_devnet: number;
  min_prune_mib_regtest: number;
  settings_file: string;
}

export interface Status {
  phase: Phase;
  step: string;
  settings: Settings | null;
  node: ChildView;
  wallet: ChildView;
  chain: Chain | null;
  problem: Problem | null;
  prune_supported: boolean | null;
  wallet_window: boolean;
  wallet_info: WalletSummary | null;
  backup: Backup | null;
  /** Why the backup's state is unknown (an older ltr-walletd), when that is worth saying. */
  health_note: string | null;
  /** The offline signer's ltr-wallet-cli. */
  cli: string | null;
  /** Whether the offline signer's wallet directory holds a wallet. */
  cold_wallet: boolean;
  defaults: Defaults;
  remote_password_saved: boolean;
  /** When the backup reminder was last put off (Unix seconds). */
  backup_reminder_dismissed_at: number | null;
}

export interface LogLine {
  seq: number;
  at_ms: number;
  source: "app" | "node" | "wallet";
  text: string;
}

export interface Choice {
  network: Network;
  datadir: string;
  prune_mib: number;
  peers: string[];
  mode: Mode;
  watch_only: boolean;
  /** In the remote mode. An empty password keeps the saved one (same host, port and user only). */
  remote?: {
    host: string;
    rpc_port: number;
    cookie_file?: string;
    rpc_user?: string;
    rpc_password?: string;
  };
}

/** An PSLT read in, with the signer's own review (`ltr-wallet-cli decode`). */
export interface Imported {
  pslt: string;
  review: PsltReview;
}

export interface PsltInput {
  txid: string;
  vout: number;
  address: string | null;
  amount?: string;
  /** The same amount in units (the CLI's `amount_units`), for the kit's formatting. */
  amount_units?: number;
  signed: boolean;
}

export interface PsltOutput {
  address: string | null;
  role: "payment" | "change";
  /** This wallet's own judgement: `receive` or `change` when the output pays it, null when not. */
  mine?: "receive" | "change" | null;
  amount?: string;
  /** The same amount in units (the CLI's `amount_units`), for the kit's formatting. */
  amount_units?: number;
}

export interface PsltReview {
  network_matches: boolean;
  txid: string;
  inputs: PsltInput[];
  outputs: PsltOutput[];
  complete: boolean;
  fee?: string;
  fee_units?: number;
  /** What leaves this wallet (payments out, not change), by the signer's own keys. */
  sent?: string;
  sent_units?: number;
  fee_rate?: number;
  /** Why the signer would refuse to sign (empty: it would sign). */
  warnings?: string[];
  [k: string]: unknown;
}

export interface Signed {
  pslt: string;
  note: string;
}

export const desktop = {
  status: () => invoke<Status>("status"),
  logs: (after: number) => invoke<LogLine[]>("logs", { after }),
  configure: (choice: Choice) => invoke<null>("configure", { choice }),
  restart: () => invoke<null>("restart"),
  /** Open the wallet window, or bring it forward; with `signIn`, sign the open window in again. */
  openWallet: (signIn = false) => invoke<null>("open_wallet", { signIn }),
  quit: () => invoke<null>("quit"),
  createWatchOnly: (bundle: string, birthHeight: number | null) =>
    invoke<unknown>("create_watch_only", { bundle, birthHeight }),
  importWatchKeys: (bundle: string) => invoke<unknown>("import_watch_keys", { bundle }),
  coldImport: (text: string) => invoke<Imported>("cold_import", { text }),
  coldSign: (pslt: string, password: string) => invoke<Signed>("cold_sign", { pslt, password }),
  coldFrames: (pslt: string) => invoke<string[]>("cold_frames", { pslt }),
  coldSave: (pslt: string) => invoke<string>("cold_save", { pslt }),
  dismissBackupReminder: () => invoke<null>("dismiss_backup_reminder"),
};

/** The message of a rejected command (Rust returns strings). */
export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return String(e);
}
