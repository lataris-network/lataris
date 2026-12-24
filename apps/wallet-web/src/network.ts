// Which network the Android app is on, and Settings' switch of it (docs/ANDROID.md, "Networks"). The app's window
// script defines `__LATARIS_NETWORK__`; anywhere else (a browser, the desktop app, the browser wallet) it is absent
// and nothing of this is shown: those builds' networks are fixed or chosen elsewhere. The page asks; the app stops its
// wallet service and light client and starts them on the other network, and the page reloads, for its session is the
// other network's (its badge, its "Get test coins", its wallet).
import { formatNumber } from "@ltr/ui-kit";
import { t } from "./i18n/t";

/** The networks the app offers: main (a new install's) and the public test network, whose identifier is devnet. */
export type NetworkId = "main" | "devnet";

/** How many blocks a mined coin waits before it can be spent (SPEC §6.1): 1,000 on main, 100 on the test networks. */
export function minedCoinsWait(network: string): string {
  return formatNumber(network === "main" ? 1_000 : 100);
}

/** The network the app is on and the ones it offers (none: it cannot switch). */
export interface NetworkState {
  network: string;
  choices: NetworkId[];
  /** Why the wallet is not running, if it is not. */
  error: string | null;
}

export type SwitchOutcome = "done" | "unchanged" | "unavailable" | "swaps_open" | "failed";

/** A switch's answer: how it ended, the state now, and what failed (the app's own words). */
export interface SwitchAnswer {
  outcome: SwitchOutcome;
  state: NetworkState;
  error: string | null;
}

/** One node the app's light client is connected to. */
export interface ConnectionPeer {
  address: string;
  /** It proved the identity this app pins for its address (a seed node). */
  authenticated: boolean;
  /** Its network group (an IPv4 /16, an IPv6 /32), as the filter cross-check counts them. */
  group: string;
}

/** How the light client decides which blocks concern the wallet. */
export type ScanMode = "filters" | "blocks" | "waiting_for_filter_peers" | "waiting_for_checkpoint";

/**
 * The light client's connection (docs/LIGHT.md, "Who it trusts"): `verified` while a seed node that proved its
 * identity follows the chain the app follows, up to `verified_height`; otherwise `unverified`; `not_running` when the
 * wallet's light client did not start.
 */
export interface Connection {
  peers: ConnectionPeer[];
  scan: ScanMode;
  state: "verified" | "unverified" | "not_running";
  verified_height: number | null;
  tip: number | null;
  /** Seed servers this version of the app can verify on its network (0: none). */
  pinned_seeds: number;
  /** The wallet's last block is on the light client's chain: a payment on a branch it has left proves nothing. */
  wallet_on_chain: boolean;
  error: string | null;
}

/** The app's calls (apps/mobile/src-tauri/src/shim.js). */
export interface NetworkBridge {
  status(): Promise<NetworkState>;
  choose(network: NetworkId): Promise<SwitchAnswer>;
  /** Absent in an app older than the page. */
  connection?(): Promise<Connection>;
}

/**
 * Whether the page runs in the Android app: its window script defines these calls, and nothing else does (the
 * desktop app and the browser wallet define none).
 */
export function inAndroidApp(): boolean {
  const g = globalThis as { __LATARIS_NETWORK__?: unknown; __LATARIS_SCREEN__?: unknown; __LATARIS_BIOMETRIC__?: unknown };
  return g.__LATARIS_NETWORK__ != null || g.__LATARIS_SCREEN__ != null || g.__LATARIS_BIOMETRIC__ != null;
}

/** The app's calls, or null outside the Android app. */
export function networkBridge(): NetworkBridge | null {
  return (globalThis as { __LATARIS_NETWORK__?: NetworkBridge }).__LATARIS_NETWORK__ ?? null;
}

/** Whether Settings shows the section: the app offers a choice of networks. */
export function offersSwitch(s: NetworkState | null | undefined): s is NetworkState {
  return s != null && s.choices.length > 1;
}

/** A network's name as people see it: Main, or Testnet for the identifier devnet. */
export function choiceName(id: NetworkId): string {
  return id === "main" ? t("network.main") : t("network.testnet");
}

/** What a network is, in a sentence. */
export function choiceDetail(id: NetworkId): string {
  return id === "main" ? t("network.main_detail") : t("network.testnet_detail");
}

/** What to tell the reader after a switch (null: nothing, it went as asked or nothing changed). */
export function answerText(a: SwitchAnswer): string | null {
  switch (a.outcome) {
    case "done":
    case "unchanged":
      return null;
    case "swaps_open":
      return t("network.swaps_open");
    case "unavailable":
      return t("network.unavailable");
    case "failed":
      return t("network.failed", { detail: a.error ?? "" });
  }
}

/** The scan mode in words. */
export function scanText(m: ScanMode): string {
  switch (m) {
    case "filters":
      return t("network.scan_filters");
    case "blocks":
      return t("network.scan_blocks");
    case "waiting_for_filter_peers":
      return t("network.scan_waiting_for_filter_nodes");
    case "waiting_for_checkpoint":
      return t("network.scan_waiting_for_checkpoint");
  }
}

/** What the connection's state means, in a sentence. */
export function stateDetail(c: Connection): string {
  if (c.state === "verified") return t("network.verified_detail", { height: formatNumber(c.verified_height ?? 0) });
  if (c.state === "not_running") return t("network.not_running_detail");
  return c.pinned_seeds === 0 ? t("network.unverified_no_seed_detail") : t("network.unverified_detail");
}

/**
 * Whether a received payment in the block at `height` is verified: the app reports a seed node that proved its
 * identity, that seed has shown a block at or above it on the app's chain, and the wallet is on that chain (a payment
 * on a branch the chain has left, before the wallet rolls back, proves nothing by its height). Outside the Android app (`null`)
 * there is nothing to qualify: the wallet's node is the user's own or the wallet service. In the app, without an answer
 * (`undefined`: none yet, no call to ask, or the last one failed), nothing is verified.
 */
export function paymentVerified(c: Connection | null | undefined, height: number | undefined): boolean {
  if (c === null) return true;
  if (c === undefined) return false;
  return (
    c.state === "verified" &&
    c.wallet_on_chain &&
    c.verified_height !== null &&
    height !== undefined &&
    height <= c.verified_height
  );
}
