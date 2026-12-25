// The app's commands (src-tauri/src/lib.rs). This screen talks to nothing else: the node's height
// and peers come from the app, which asks the node over its RPC.

import { invoke } from "@tauri-apps/api/core";

export type Network = "main" | "devnet" | "regtest";
export type Phase = "setup" | "starting" | "running" | "offline" | "stopping" | "stopped" | "failed";
/** The app's own node and wallet service; the wallet service against someone else's node; or an
 * offline signer that runs nothing and connects nowhere. */
export type Mode = "local" | "remote" | "cold";
export type ProblemKind = "settings" | "folder_not_ours" | "port_in_use" | "program_missing" | "blocked" | "start_failed" | "exited";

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
  /** Accept incoming connections from other nodes (opens the node's P2P port to the network). */
  accept_incoming?: boolean;
  /** The Bitcoin servers swaps read, when the user chose them; absent means the network's defaults. */
  swap_esplora?: string[];
  /** The Ethereum servers the Ethereum pairs read, when the user chose them; absent: the defaults. */
  swap_eth_rpc?: string[];
  /** The Tor everything goes through; absent: Tor is off. `only` and `control` are set in the file. */
  tor?: { socks: string; only?: boolean; control?: string };
}

/** What the app sees of the Tor in the settings (`tor::State` in src-tauri/src/tor.rs). */
export type TorState = "checking" | "not_found" | "found" | "connected";

export interface TorView {
  /** Its address and port, as in the settings. */
  address: string;
  state: TorState;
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
  /** Still reading old blocks (a restore or a rescan). */
  scanning: boolean;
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

/** The kind of address a peer has. */
export type PeerClass = "ipv4" | "ipv6" | "onion" | "i2p" | "other";
export type PeerConnection = "inbound" | "outbound" | "manual" | "block-relay-only" | "feeler";

/** A connected peer: the app never sends its address to this screen. */
export interface Peer {
  class: PeerClass;
  inbound: boolean;
  connection: string;
  transport: "v2" | "v1" | "unknown";
  ping_ms: number | null;
  height: number | null;
}

/** One transaction of the wallet. */
export interface Payment {
  txid: string;
  /** What the wallet gained (positive) or lost (negative), in units. */
  net_units: number;
  standing: "pending" | "confirmed" | "dropped";
  confirmations: number;
  time: number | null;
  coinbase: boolean;
}

export type MiningState = "off" | "running" | "paused_on_battery" | "waiting";

/**
 * The miner's file. Windows has none in the installer: the person chooses the downloaded one and the app
 * accepts only the one it expects. Elsewhere it is always "ready".
 */
export type MinerFile = "ready" | "missing" | "not_available" | "wrong_file" | "changed" | "blocked" | "copy_failed" | "unreadable";

/** "Mine testnet coins". */
export interface Mining {
  /** Whether it can be offered now (this build, the miner installed, Testnet, the app's own node). */
  offered: boolean;
  state: MiningState;
  threads: number;
  note: string | null;
  /** The miner's hash rate in hashes a second, from its last report (null before the first, and while off). */
  hashrate: number | null;
  /** The blocks it found this session that the node accepted, newest first, at most 20. */
  found: FoundBlock[];
  /** The app's own node's height. */
  height: number | null;
  /** The network's hash rate in hashes a second, once the node has caught up. */
  network_hashrate: number | null;
  /** The hashes a block takes on average at the network's recent rate. */
  block_hashes: number | null;
  /** The launch period, on a network that has one. */
  launch: Launch | null;
  /** The target time between blocks, in seconds. */
  block_seconds: number;
  /** Blocks after which a block's reward can be spent. */
  maturity: number;
  miner_file: MinerFile;
  /** Why the file the person chose last was not taken (null: nothing was refused). */
  refused: MinerFile | null;
}

export interface FoundBlock {
  height: number;
  /** 64 hexadecimal digits. */
  hash: string;
}

/** The blocks that pay no reward at the start of a network. */
export interface Launch {
  last_free_height: number;
  first_paid_height: number;
  /** Blocks with no reward still to be made (0 once the next block pays). */
  blocks_left: number;
  /** About how long until the first block with a reward, at the target block time. */
  seconds_left: number;
}

/** Why a `lataris:` link was not opened. */
export type LinkProblem = "not_a_link" | "too_long" | "bad_address" | "wrong_network" | "bad_amount" | "bad_text" | "bad_parameter";

export interface Versions {
  node: string | null;
  wallet: string | null;
}

/** The app's own switches (preferences.json); they apply at once and restart nothing. */
export interface Preferences {
  keep_running: boolean;
  start_at_login: boolean;
  payment_notifications: boolean;
  /** Unset: on only when this build has release keys. */
  update_check?: boolean;
  /** The share of the cores mining uses, 1 to 100. */
  mine_percent: number;
  /** Mining the person started goes on after a restart, until they stop it. */
  keep_mining: boolean;
  /** Whether mining is remembered, and which switches it turned on: the app's to say (what the screen sends is not used). */
  mining_on?: Network;
  login_for_mining: boolean;
  background_for_mining: boolean;
}

/** The switches a person can change. */
export type PreferencesChange = Partial<
  Pick<Preferences, "keep_running" | "start_at_login" | "payment_notifications" | "update_check" | "mine_percent" | "keep_mining">
>;

export interface AppInfo {
  version: string;
  os: string;
  log_dir: string;
  tray: boolean;
}

export interface UpdateView {
  keys_built_in: boolean;
  enabled: boolean;
  /** A newer version, `1.2.3`; this version itself when a corrected build of it exists (`corrected`). */
  available: string | null;
  /** `available` is a corrected build of this version: the same number, signed with a later date. */
  corrected: boolean;
  download_url: string;
  checked_at: number | null;
  error: string | null;
  checking: boolean;
}

/** The links the app opens in the browser: it makes each address itself. */
export type LinkRequest =
  | { kind: "faq" | "discussions" | "download" | "report_bug" | "faucet" | "explorer_address" }
  | { kind: "explorer_tx"; txid: string }
  | { kind: "explorer_block"; hash: string }
  | { kind: "miner_download" };

/** The texts of the tray menu and the notifications (`src-tauri/src/native.rs`). */
export interface NativeText {
  tray_show: string;
  tray_wallet: string;
  tray_quit: string;
  tray_tooltip: string;
  notify_title: string;
  payment_received: string;
  payment_confirmed: string;
  payments_several: string;
  wallet_window: string;
  dialog_save_diagnostics: string;
  dialog_text_files: string;
  decimal_mark: "." | ",";
  link_replace_send: string;
  link_open: string;
  link_keep: string;
  start_failed: string;
  app_stopped: string;
  webview_stuck: string;
  error_log: string;
  file_not_saved: string;
}

export interface Defaults {
  datadir: string;
  prune_mib: number;
  min_prune_mib_devnet: number;
  min_prune_mib_regtest: number;
  settings_file: string;
  /** The Bitcoin (signet) servers the testnet's swaps start with; regtest has none. */
  swap_esplora_devnet: string[];
  /** The Ethereum (Sepolia) servers the testnet's Ethereum pairs start with; regtest has none. */
  swap_eth_rpc_devnet: string[];
  /** The Bitcoin main-network servers main's swaps start with. */
  swap_esplora_main: string[];
  /** The Ethereum main-network servers main's Ethereum pairs start with. */
  swap_eth_rpc_main: string[];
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
  peers: Peer[];
  /** The Tor of the settings, and whether it answers; null when Tor is off. */
  tor: TorView | null;
  payments: Payment[];
  mining: Mining;
  link_problem: LinkProblem | null;
  versions: Versions;
  preferences: Preferences;
  app: AppInfo;
  update: UpdateView;
  defaults: Defaults;
  remote_password_saved: boolean;
  /** When the backup reminder was last put off (Unix seconds). */
  backup_reminder_dismissed_at: number | null;
}

export interface LogLine {
  seq: number;
  at_ms: number;
  source: "app" | "node" | "wallet" | "miner";
  text: string;
}

export interface Choice {
  network: Network;
  datadir: string;
  prune_mib: number;
  peers: string[];
  mode: Mode;
  watch_only: boolean;
  accept_incoming: boolean;
  /** The Bitcoin servers for swaps; null for the network's defaults, [] to turn swaps off. */
  swap_esplora: string[] | null;
  /** The Ethereum servers for the Ethereum pairs; null for the network's defaults, [] to turn them off. */
  swap_eth_rpc: string[] | null;
  /** Tor's address and port; null for no Tor. */
  tor: string | null;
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
  /** The log of earlier runs, read from the files on disk (oldest first). */
  logHistory: (max: number) => invoke<LogLine[]>("log_history", { max }),
  /** Only what changed: a copy that is a second old must not undo what the app changed since. */
  setPreferences: (change: PreferencesChange) => invoke<Preferences>("set_preferences", { change }),
  setNativeText: (text: NativeText) => invoke<null>("set_native_text", { text }),
  setMining: (on: boolean) => invoke<null>("set_mining", { on }),
  /** Windows: a file dialog for the downloaded ltr-miner.exe; the app takes it only if it is the expected one. Null: the dialog was closed. */
  chooseMiner: () => invoke<MinerFile | null>("choose_miner"),
  /** The system's folder dialog: the folder picked, or null when it was closed. */
  chooseDataFolder: () => invoke<string | null>("choose_data_folder"),
  openLink: (link: LinkRequest) => invoke<null>("open_link", { link }),
  /** Ask where to save, then write the redacted diagnostics there; the path, or null if cancelled. */
  saveDiagnostics: () => invoke<string | null>("save_diagnostics"),
  checkUpdatesNow: () => invoke<UpdateView>("check_updates_now"),
  dismissLinkNotice: () => invoke<null>("dismiss_link_notice"),
};

/** The message of a rejected command (Rust returns strings). */
export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return String(e);
}
