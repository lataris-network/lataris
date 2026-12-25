// Statuses the screens are shown with in the render tests (src/i18n/render.test.tsx) and in the browser harness
// that makes the screenshots (scripts/shots.mjs): a node syncing with a backup reminder, a first run, a remote
// node, an offline signer reviewing a transaction. No wallet, no address of anyone.
import type { Imported, LogLine, Status, TorState } from "./api";

const NOW = 1_796_000_000;

export const base: Status = {
  phase: "running",
  step: "node and wallet are up",
  settings: { network: "devnet", datadir: "/home/ada/.lataris", prune_mib: 0, peers: [], mode: "local", accept_incoming: false },
  node: { pid: 4121, running: true, port: 47432, program: "latarisd" },
  wallet: { pid: 4130, running: true, port: 47434, program: "ltr-walletd" },
  chain: { chain: "devnet", blocks: 18_420, headers: 21_975, peers: 3, peer_height: 21_975, pruned: false },
  problem: null,
  prune_supported: true,
  wallet_window: true,
  wallet_info: { loaded: true, kind: "hd", synced_height: 18_420, node_height: 21_975, sync_error: null, scanning: false },
  backup: { has_words: true, last_verified: null, days_since: null, check_due: true, reminder_days: 90 },
  health_note: null,
  cli: "/opt/lataris/bin/ltr-wallet-cli",
  cold_wallet: true,
  peers: [
    { class: "ipv4", inbound: false, connection: "outbound", transport: "v2", ping_ms: 48, height: 21_975 },
    { class: "onion", inbound: true, connection: "inbound", transport: "v2", ping_ms: 312, height: 21_970 },
    { class: "ipv6", inbound: false, connection: "manual", transport: "v1", ping_ms: null, height: null },
  ],
  tor: null,
  payments: [
    { txid: "9f3c5a7e1b2d4c6e8a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5", net_units: 125_000_000, standing: "confirmed", confirmations: 12, time: NOW - 3 * 3600, coinbase: false },
    { txid: "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f809", net_units: -2_500_050_000, standing: "pending", confirmations: 0, time: NOW - 120, coinbase: false },
  ],
  mining: {
    offered: true,
    state: "paused_on_battery",
    threads: 2,
    note: null,
    hashrate: null,
    found: [],
    height: 12,
    network_hashrate: null,
    block_hashes: null,
    launch: null,
    block_seconds: 30,
    maturity: 100,
    miner_file: "ready",
    refused: null,
  },
  link_problem: "wrong_network",
  versions: { node: "0.1.0", wallet: "0.1.0" },
  preferences: { keep_running: true, start_at_login: false, payment_notifications: true, update_check: true, mine_percent: 25, keep_mining: true, login_for_mining: false, background_for_mining: false },
  app: { version: "0.1.0", os: "Linux 6.8", log_dir: "/home/ada/.local/share/lataris/logs", tray: true },
  update: { keys_built_in: true, enabled: true, available: "0.2.0", corrected: false, download_url: "https://lataris.com/download", checked_at: NOW - 86_400 * 2, error: null, checking: false },
  defaults: { datadir: "/home/ada/.lataris", prune_mib: 2_048, min_prune_mib_devnet: 1_024, min_prune_mib_regtest: 550, settings_file: "/home/ada/.config/org.lataris.desktop/settings.json", swap_esplora_devnet: ["https://mempool.space/signet/api", "https://blockstream.info/signet/api"], swap_eth_rpc_devnet: ["https://ethereum-sepolia-rpc.publicnode.com", "https://sepolia.gateway.tenderly.co", "https://1rpc.io/sepolia"], swap_esplora_main: ["https://mempool.space/api", "https://blockstream.info/api", "https://mempool.emzy.de/api"], swap_eth_rpc_main: ["https://ethereum-rpc.publicnode.com", "https://mainnet.gateway.tenderly.co", "https://eth.drpc.org"] },
  remote_password_saved: true,
  backup_reminder_dismissed_at: null,
};

export const firstRun: Status = { ...base, phase: "setup", step: "no settings yet", settings: null, node: { ...base.node, running: false, pid: null }, wallet: { ...base.wallet, running: false, pid: null }, chain: null, wallet_info: null, backup: null, peers: [], payments: [], mining: { ...base.mining, offered: false }, link_problem: null, update: { ...base.update, available: null }, wallet_window: false };

export const remote: Status = {
  ...base,
  settings: { network: "devnet", datadir: "/home/ada/.lataris", prune_mib: 0, mode: "remote", remote: { host: "192.168.1.20", rpc_port: 47432, rpc_user: "ada" } },
  node: { ...base.node, running: false, pid: null },
  peers: [],
  mining: { ...base.mining, offered: false },
  link_problem: null,
};

export const watchOnly: Status = {
  ...base,
  settings: { ...base.settings!, watch_only: true },
  wallet_info: { ...base.wallet_info!, kind: "watchonly" },
  backup: null,
  link_problem: null,
};

export const cold: Status = {
  ...base,
  phase: "offline",
  step: "no connection is open",
  settings: { network: "devnet", datadir: "/home/ada/.lataris", prune_mib: 0, mode: "cold" },
  node: { ...base.node, running: false, pid: null },
  wallet: { ...base.wallet, running: false, pid: null },
  chain: null,
  wallet_info: null,
  peers: [],
  payments: [],
  mining: { ...base.mining, offered: false },
  link_problem: null,
  update: { ...base.update, available: null },
};

export const failed: Status = {
  ...base,
  phase: "failed",
  step: "port 47432 is taken",
  problem: { kind: "port_in_use", message: "port 47432 is in use", log_tail: ["2026-12-11T09:14:02Z error: cannot bind 127.0.0.1:47432"] },
  link_problem: null,
};

export const imported: Imported = {
  pslt: "cHNsdAA=",
  review: {
    network_matches: true,
    txid: "c0ffee5a7e1b2d4c6e8a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4",
    inputs: [{ txid: "11".repeat(32), vout: 0, address: null, amount_units: 3_000_000_000, signed: false }],
    outputs: [
      { address: "ltr1qexampleexampleexampleexampleexampleexample0", role: "payment", mine: null, amount_units: 2_500_000_000 },
      { address: "ltr1qchangechangechangechangechangechangechange0", role: "change", mine: "change", amount_units: 499_990_000 },
    ],
    complete: false,
    fee_units: 10_000,
    sent_units: 2_500_010_000,
    fee_rate: 12,
  },
};

export const logLines: LogLine[] = [
  { seq: 1, at_ms: 1, source: "app", text: "starting latarisd" },
  { seq: 2, at_ms: 2, source: "node", text: "UpdateTip: new best=00000000 height=18420" },
  { seq: 3, at_ms: 3, source: "wallet", text: "wallet synced to 18420" },
];

export const coldNoWallet: Status = { ...cold, cold_wallet: false };

/** With Tor on: its settings, and what the app sees of it. */
export const throughTor = (state: TorState): Status => ({
  ...base,
  settings: { network: "main", datadir: "/home/ada/.lataris", prune_mib: 0, peers: [], mode: "local", accept_incoming: true, tor: { socks: "127.0.0.1:9050" } },
  tor: { address: "127.0.0.1:9050", state },
});
