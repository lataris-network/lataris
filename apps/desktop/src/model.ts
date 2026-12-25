// What the screens show, computed from the app's status: kept apart from React so it is tested.

import { LOCALE_INFO, type Tone } from "@ltr/ui-kit";
import type {
  Backup,
  Chain,
  Defaults,
  LinkProblem,
  LogLine,
  MinerFile,
  Mining,
  Mode,
  NativeText,
  Network,
  Payment,
  Peer,
  PeerClass,
  Phase,
  ProblemKind,
  PsltOutput,
  PsltReview,
  RemoteNode,
  Settings,
  UpdateView,
  WalletSummary,
  TorState,
} from "./api";
import { ago, decimal, language, num, span, spanRange, t } from "./i18n/t";

export interface NetworkOption {
  /** The identifier the programs and folders use (the public test network's is devnet). */
  id: Network;
  /** The name people see (Testnet for devnet). */
  name: string;
  detail: string;
  enabled: boolean;
  /** Offered under "Developer" on the first-run screen, not among the networks people join. */
  developer: boolean;
}

/** The networks in the order the first-run screen offers them: main first (a new install's), then Testnet,
 * then regtest under "Developer". */
export const networks = (): NetworkOption[] => [
  { id: "main", name: t("model.main"), detail: t("model.the_main_network_its_coins"), enabled: true, developer: false },
  {
    id: "devnet",
    name: t("model.testnet"),
    detail: t("model.the_public_test_network_its_coins"),
    enabled: true,
    developer: false,
  },
  {
    id: "regtest",
    name: t("model.regtest"),
    detail: t("model.a_private_test_network_on_this"),
    enabled: true,
    developer: true,
  },
];

/** A network's name as people see it: Testnet for the identifier devnet. */
export function networkName(id: Network): string {
  return networks().find((n) => n.id === id)?.name ?? id;
}

/** The most peers the app passes to the node (`MAX_PEERS` in src-tauri/src/config.rs). */
export const MAX_PEERS = 8;

/** Where a test network started by devnet/up.sh on this computer takes connections (its node 1): the
 * example address of the peers field. */
export const LOCAL_DEVNET_PEER = "127.0.0.1:47433";

/** The example address of the peers field on main: an address of the documentation range (RFC 5737) on main's
 * P2P port. */
export const MAIN_PEER_EXAMPLE = "203.0.113.5:47333";

/** Where Tor usually listens (`default_tor_socks` in src-tauri/src/config.rs). */
export const TOR_ADDRESS = "127.0.0.1:9050";
/** Where Tor Browser's own Tor listens while it is open. */
export const TOR_BROWSER_ADDRESS = "127.0.0.1:9150";

/** The peers typed into the form, separated by spaces or commas. */
export function parsePeers(text: string): string[] {
  return text.split(/[\s,]+/).filter(Boolean);
}

/** The fewest and most Bitcoin servers swaps read (`MAX_SWAP_ESPLORA` in src-tauri/src/config.rs). */
export const MIN_SWAP_ESPLORA = 2;
export const MAX_SWAP_ESPLORA = 8;

/** The Bitcoin servers typed into the form, separated by spaces or commas. */
export function parseSwapServers(text: string): string[] {
  return text.split(/[\s,]+/).filter(Boolean);
}

/** The servers a network starts with: three main-network servers on main, the signet pair on the testnet, none
 * on regtest. */
export function defaultSwapServers(network: Network, d: Defaults): string[] {
  if (network === "main") return d.swap_esplora_main;
  return network === "devnet" ? d.swap_esplora_devnet : [];
}

/** The servers the form shows: what was typed, or else the network's defaults. */
export function swapServersText(f: Pick<SetupForm, "network" | "swapEsplora">, d: Defaults): string {
  return f.swapEsplora ?? defaultSwapServers(f.network, d).join(" ");
}

/** The Ethereum servers a network starts with: two main-network servers on main, the Sepolia pair on the
 * testnet, none on regtest. */
export function defaultSwapEthServers(network: Network, d: Defaults): string[] {
  if (network === "main") return d.swap_eth_rpc_main;
  return network === "devnet" ? d.swap_eth_rpc_devnet : [];
}

/** The Ethereum servers the form shows: what was typed, or else the network's defaults. */
export function swapEthServersText(f: Pick<SetupForm, "network" | "swapEthRpc">, d: Defaults): string {
  return f.swapEthRpc ?? defaultSwapEthServers(f.network, d).join(" ");
}

/** An `https://` address, or `http://` for this computer only (as the app checks it). */
export function swapServerOk(u: string): boolean {
  const host = (rest: string) => rest.split(/[/:?#]/)[0] ?? "";
  if (u.startsWith("https://")) return host(u.slice(8)) !== "";
  if (!u.startsWith("http://")) return false;
  const rest = u.slice(7);
  return rest.startsWith("[::1]") || ["127.0.0.1", "localhost"].includes(host(rest));
}

function portOk(p: string | undefined): boolean {
  return p === undefined || (/^\d{1,5}$/.test(p) && Number(p) >= 1 && Number(p) <= 65_535);
}

/** `ip` or `ip:port`, as latarisd's --addnode takes it here (`[v6]:port` for IPv6). The app checks again. */
export function peerOk(p: string): boolean {
  const v4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})(?::(\d+))?$/.exec(p);
  if (v4) return v4.slice(1, 5).every((o) => Number(o) <= 255) && portOk(v4[5]);
  const v6 = /^\[([0-9a-f:.]+)\]:(\d+)$/i.exec(p);
  if (v6) return (v6[1] ?? "").includes(":") && portOk(v6[2]);
  return /^[0-9a-f:.]+$/i.test(p) && (p.match(/:/g)?.length ?? 0) >= 2;
}

/** An onion service's name, with or without a port (`is_onion_peer` in src-tauri/src/config.rs): a peer only Tor reaches. */
export function onionPeerOk(p: string): boolean {
  const m = /^[a-z2-7]{56}\.onion(?::(\d+))?$/i.exec(p);
  return m !== null && portOk(m[1]);
}

/** Tor's address as the app takes it: an IP address and a port (`[v6]:port` for IPv6), not a name. */
export function torAddressOk(a: string): boolean {
  return peerOk(a) && /^(?:[\d.]+|\[.+\]):\d+$/.test(a) && !/^(?:0\.0\.0\.0|\[[0:]+\]):/.test(a);
}

/** The smallest prune target on `network`: main's and the testnet's are the same (SPEC [CHAIN-5]). */
export function minPruneMib(network: Network, d: Defaults): number {
  return network === "regtest" ? d.min_prune_mib_regtest : d.min_prune_mib_devnet;
}

export interface ModeOption {
  id: Mode;
  name: string;
  detail: string;
}

export const modes = (): ModeOption[] => [
  {
    id: "local",
    name: t("model.node_and_wallet_on_this_computer"),
    detail: t("model.the_app_runs_its_own_node"),
  },
  {
    id: "remote",
    name: t("model.wallet_here_node_on_another_computer"),
    detail: t("model.only_the_wallet_service_runs_here"),
  },
  {
    id: "cold",
    name: t("model.offline_signer"),
    detail:
      t("model.no_node_no_wallet_service_no"),
  },
];

/**
 * What a remote node learns and could do. Shown before the operator saves a remote node, and on the
 * status screen while one is used. It says what the wallet checks (ltr-walletd: the node's network at
 * start; each block's hash and that it follows the last one) and what it does not (proof of work).
 */
export const remoteWarning = (): string[] => [
  t("model.that_node_learns_your_wallet_s"),
  t("model.it_could_lie_about_the_chain"),
  t("model.the_connection_is_plain_http_the"),
  t("model.your_keys_stay_on_this_computer"),
];

/** A host name or IP address, as the app accepts it (`check_host` in src-tauri/src/config.rs). */
export function hostOk(h: string): boolean {
  if (h.includes(":")) return /^[0-9a-f:.]+$/i.test(h) && (h.match(/:/g)?.length ?? 0) >= 2;
  if (h.length === 0 || h.length > 253) return false;
  return h
    .split(".")
    .every((l) => l.length > 0 && l.length <= 63 && /^[a-z0-9-]+$/i.test(l) && !l.startsWith("-") && !l.endsWith("-"));
}

/** An IPv6 address's eight groups, or null when `h` is not one written in hex groups. */
function ipv6Groups(h: string): number[] | null {
  const halves = h.split("::");
  if (halves.length > 2) return null;
  const groups = (s: string | undefined) => (s ? s.split(":") : []);
  const head = groups(halves[0]);
  const tail = groups(halves[1]);
  if (![...head, ...tail].every((g) => /^[0-9a-f]{1,4}$/i.test(g))) return null;
  const missing = 8 - head.length - tail.length;
  if (halves.length === 1 ? missing !== 0 : missing < 1) return null;
  return [...head, ...Array<string>(halves.length === 1 ? 0 : missing).fill("0"), ...tail].map((g) => parseInt(g, 16));
}

/**
 * Whether `host` is this computer: `localhost`, an IPv4 address in 127.0.0.0/8, or the IPv6 loopback `::1`
 * (`RemoteNode::is_loopback` in src-tauri/src/config.rs). An SSH tunnel's local end is one.
 */
export function isLoopbackHost(host: string): boolean {
  const h = host.trim().toLowerCase();
  if (h === "localhost") return true;
  const v4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(h);
  if (v4) return v4[1] === "127" && v4.slice(2).every((o) => Number(o) <= 255);
  const v6 = ipv6Groups(h);
  return v6 !== null && v6.every((g, i) => g === (i === 7 ? 1 : 0));
}

/**
 * Whether `host` is this computer or an address of a private network (`RemoteNode::is_near` in
 * src-tauri/src/config.rs). With Tor on, a remote node must be: the wallet service does not reach it through
 * Tor. A name would have to be looked up, so only `localhost` counts.
 */
export function isNearHost(host: string): boolean {
  if (isLoopbackHost(host)) return true;
  const h = host.trim();
  const v4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(h);
  if (v4) {
    const [a = 0, b = 0, c = 0, d = 0] = v4.slice(1).map(Number);
    return [a, b, c, d].every((o) => o <= 255) && (a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 169 && b === 254));
  }
  const first = ipv6Groups(h)?.[0];
  return first !== undefined && ((first & 0xfe00) === 0xfc00 || (first & 0xffc0) === 0xfe80);
}

/**
 * Whether the wallet would reach a remote node across the network unencrypted: ltr-walletd's node client
 * speaks plain HTTP only (`RemoteNode::url` in src-tauri/src/config.rs), so that is every node not on this
 * computer. The node's RPC password or cookie and the wallet's addresses then travel as plain text, and
 * another machine on the way can pretend to be the node. A host not (yet) valid names no node.
 */
export function plainHttpOverNetwork(host: string): boolean {
  return hostOk(host.trim()) && !isLoopbackHost(host);
}

export interface SetupForm {
  network: Network;
  datadir: string;
  pruned: boolean;
  pruneMib: string;
  /** Peers, separated by spaces or commas. */
  peers: string;
  mode: Mode;
  /** Run a watch-only wallet (its own directory) instead of the spending one. */
  watchOnly: boolean;
  remoteHost: string;
  remotePort: string;
  remoteAuth: "cookie" | "password";
  remoteCookie: string;
  remoteUser: string;
  /** Empty keeps the saved password, for the same host, port and user. */
  remotePassword: string;
  /** The operator has read the remote-node warning (for the node now in the form). */
  remoteUnderstood: boolean;
  /** Accept incoming connections from other nodes. */
  acceptIncoming: boolean;
  /** The Bitcoin servers for swaps, separated by spaces or commas; null keeps the network's defaults. */
  swapEsplora: string | null;
  /** The Ethereum servers for the Ethereum pairs, the same way. */
  swapEthRpc: string | null;
  /** Use Tor, at `torAddress`. */
  tor: boolean;
  torAddress: string;
}

/** The form for the current settings (or the defaults). */
export function initialForm(current: Settings | null, d: Defaults): SetupForm {
  const r = current?.remote;
  return {
    // A saved choice wins (an existing testnet install stays there); a new install starts on main.
    network: current?.network ?? "main",
    datadir: current?.datadir ?? d.datadir,
    pruned: (current?.prune_mib ?? 0) > 0,
    pruneMib: String(current?.prune_mib || d.prune_mib),
    peers: current?.peers?.join(" ") ?? "",
    mode: current?.mode ?? "local",
    watchOnly: current?.watch_only ?? false,
    remoteHost: r?.host ?? "",
    remotePort: r ? String(r.rpc_port) : "",
    remoteAuth: r?.cookie_file ? "cookie" : "password",
    remoteCookie: r?.cookie_file ?? "",
    remoteUser: r?.rpc_user ?? "",
    remotePassword: "",
    remoteUnderstood: current?.mode === "remote",
    acceptIncoming: current?.accept_incoming ?? false,
    swapEsplora: current?.swap_esplora ? current.swap_esplora.join(" ") : null,
    swapEthRpc: current?.swap_eth_rpc ? current.swap_eth_rpc.join(" ") : null,
    tor: current?.tor !== undefined,
    torAddress: current?.tor?.socks ?? TOR_ADDRESS,
  };
}

/** Whether the form names the saved remote node (same host and port). */
function isSavedNode(f: SetupForm, saved: RemoteNode | undefined): boolean {
  return saved !== undefined && saved.host === f.remoteHost.trim() && String(saved.rpc_port) === f.remotePort.trim();
}

/**
 * The form after a change. The remote-node warning was read for one node: a host or port that no
 * longer names the saved node unticks it, so another node is never saved on the old acknowledgement.
 */
export function updateForm(f: SetupForm, patch: Partial<SetupForm>, saved: RemoteNode | undefined): SetupForm {
  const next = { ...f, ...patch };
  // Another network's servers would serve another chain: a new network starts from its defaults.
  if ("network" in patch && patch.network !== f.network && !("swapEsplora" in patch)) next.swapEsplora = null;
  if ("network" in patch && patch.network !== f.network && !("swapEthRpc" in patch)) next.swapEthRpc = null;
  const nodeChanged = "remoteHost" in patch || "remotePort" in patch;
  if (nodeChanged && !("remoteUnderstood" in patch) && !isSavedNode(next, saved)) next.remoteUnderstood = false;
  return next;
}

/** Whether saving keeps the saved password: same host, port and user, and nothing new typed. */
export function keepsSavedPassword(f: SetupForm, saved: RemoteNode | undefined, passwordSaved: boolean): boolean {
  return (
    passwordSaved &&
    f.remotePassword === "" &&
    saved !== undefined &&
    saved.host === f.remoteHost.trim() &&
    String(saved.rpc_port) === f.remotePort.trim() &&
    (saved.rpc_user ?? "") === f.remoteUser.trim()
  );
}

export interface SetupErrors {
  network?: string;
  datadir?: string;
  prune?: string;
  peers?: string;
  swap?: string;
  swapEth?: string;
  tor?: string;
  mode?: string;
  remoteHost?: string;
  remotePort?: string;
  remoteCookie?: string;
  remoteUser?: string;
  remotePassword?: string;
  remoteUnderstood?: string;
}

/** What the saved settings already hold that the form cannot show (the password). */
export interface SavedRemote {
  remote?: RemoteNode;
  passwordSaved: boolean;
}

/** How this system writes a path: Windows (`C:\\Users\\you`, `\\\\server\\share`) or macOS and Linux (`/home/you`). */
export type PathStyle = "windows" | "unix";

/** The style of the system `AppInfo.os` names ("windows x86_64", "linux x86_64", "macos aarch64"). */
export function pathStyleOf(os: string): PathStyle {
  return /^windows/i.test(os.trim()) ? "windows" : "unix";
}

export type PathProblem = "relative" | "parent" | "root" | "device" | "name";

/** What follows the root of a full path (`/`; `C:\` or `C:/`; `\\server\share\`), or null when there is no such root. */
function afterRoot(p: string, style: PathStyle): string | null {
  if (style === "unix") return p.startsWith("/") ? p.slice(1) : null;
  const drive = (t: string) => (/^[A-Za-z]:[\\/]/.test(t) ? t.slice(3) : null);
  const unc = (t: string) => {
    const m = /^([^\\/?.][^\\/]*|\.[^\\/]+)[\\/]([^\\/]+)(?:[\\/]|$)/.exec(t);
    return m ? t.slice(m[0].length) : null;
  };
  if (p.startsWith("\\\\") || p.startsWith("//")) return unc(p.slice(2));
  return drive(p);
}

const RESERVED_NAMES = /^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9\u00b9\u00b2\u00b3])$/i;

/** Whether Windows refuses this as a file or folder name: a trailing dot or space, a reserved device name, or a character it bars. */
function isBadStep(step: string): boolean {
  if (step === "" || step === "." || step === "..") return false;
  const stem = (step.split(".")[0] ?? "").replace(/ +$/, "");
  // eslint-disable-next-line no-control-regex
  return /[. ]$/.test(step) || RESERVED_NAMES.test(stem) || /[\u0000-\u001f<>:"|?*]/.test(step);
}

/** The first name in the path that Windows does not allow (the drive and the share are not names); undefined on other systems and when all are fine. */
export function badName(text: string, style: PathStyle): string | undefined {
  if (style !== "windows") return undefined;
  const rest = text.startsWith("~/") || text.startsWith("~\\") ? text.slice(2) : afterRoot(text, style);
  return rest?.split(/[\\/]/).find(isBadStep);
}

/**
 * What is wrong with `text` as the full path of a folder (or file), judged as this system writes
 * paths; undefined when it is fine. `~` and `~/…` (on Windows also `~\…`) start in the home folder.
 * The app checks the same rules again (`path_problem` in src-tauri/src/config.rs).
 */
export function pathProblem(text: string, style: PathStyle): PathProblem | undefined {
  const sep = style === "windows" ? /[\\/]/ : /\//;
  let rest: string | null;
  if (text === "~") return undefined;
  if (style === "windows" && /^[\\/]{2}[?.][\\/]/.test(text)) return "device";
  if (text.startsWith("~/") || (style === "windows" && text.startsWith("~\\"))) rest = text.slice(2);
  else rest = afterRoot(text, style);
  if (rest === null) return "relative";
  const steps = rest.split(sep);
  if (steps.includes("..")) return "parent";
  if (!text.startsWith("~") && steps.every((s) => s === "" || s === ".")) return "root";
  if (badName(text, style) !== undefined) return "name";
  return undefined;
}

/**
 * The folder the app uses after the system's folder dialog returned `chosen`: always a folder named
 * Lataris, so a broad folder (Documents, the profile, a drive) is never the data folder itself; one
 * already named Lataris is taken as it is.
 */
export function pickedFolder(style: PathStyle, chosen: string): string {
  const trimmed = chosen.trim().replace(style === "windows" ? /[\\/]+$/ : /\/+$/, "");
  const last = trimmed.split(style === "windows" ? /[\\/]/ : /\//).pop() ?? "";
  const named = style === "windows" ? last.toLowerCase() === "lataris" : last === "Lataris";
  return named ? trimmed : joinPath(style, chosen, "Lataris");
}

/** A folder under another, written with this system's separator (the shown form of a typed path keeps the typed separators). */
export function joinPath(style: PathStyle, base: string, ...parts: string[]): string {
  const sep = style === "windows" ? "\\" : "/";
  let out = base.trim();
  for (const part of parts) out = out.endsWith("/") || (style === "windows" && out.endsWith("\\")) ? out + part : `${out}${sep}${part}`;
  return out;
}

/** The sentence for a path that is not a full path, with an example the person recognises. */
export function fullPathText(style: PathStyle, what: "folder" | "file"): string {
  if (style === "unix") return t("model.enter_a_full_path_starting_with");
  return t("model.enter_a_full_path_such_as", { example: what === "folder" ? "C:\\Users\\you\\Lataris" : "C:\\Users\\you\\node.cookie" });
}

function pathText(problem: PathProblem, style: PathStyle, what: "folder" | "file", text: string): string {
  if (problem === "relative") return fullPathText(style, what);
  if (problem === "parent") return t("model.the_path_may_not_contain");
  if (problem === "device") return t("model.device_paths_are_not_accepted", { example: what === "folder" ? "C:\\Users\\you\\Lataris" : "C:\\Users\\you\\node.cookie" });
  if (problem === "name") return t("model.name_is_not_allowed_in_a_path", { name: badName(text, style) ?? "" });
  return t("model.choose_a_folder_not_the_root");
}

function checkPath(p: string, style: PathStyle): string | undefined {
  if (!p) return t("model.enter_a_file");
  if (p === "~") return fullPathText(style, "file");
  const problem = pathProblem(p, style);
  // A file: the root of a disk is no file name either, but "choose a folder" would mislead, so it reads as not a full path.
  if (problem === "root") return fullPathText(style, "file");
  return problem && pathText(problem, style, "file", p);
}

function checkRemote(f: SetupForm, saved: SavedRemote, errors: SetupErrors, style: PathStyle): void {
  const host = f.remoteHost.trim();
  if (!host) errors.remoteHost = t("model.enter_the_node_s_address");
  else if (!hostOk(host)) errors.remoteHost = t("model.host_is_not_a_host_name", { host });
  else if (f.tor && !isNearHost(host)) errors.remoteHost = t("model.with_tor_the_node_must_be_near");
  const port = f.remotePort.trim();
  if (!portOk(port) || port === "") errors.remotePort = t("model.enter_the_node_s_rpc_port");
  if (f.remoteAuth === "cookie") {
    const e = checkPath(f.remoteCookie.trim(), style);
    if (e) errors.remoteCookie = e;
  } else {
    const user = f.remoteUser.trim();
    if (!user) errors.remoteUser = t("model.enter_the_node_s_rpc_user");
    else if (user.includes(":")) errors.remoteUser = t("model.the_rpc_user_may_not_contain");
    if (f.remotePassword === "" && !keepsSavedPassword(f, saved.remote, saved.passwordSaved))
      errors.remotePassword = t("model.enter_the_node_s_rpc_password");
    else if (/[\u0000-\u001f\u007f]/.test(f.remotePassword)) errors.remotePassword = t("model.the_password_may_not_contain_control");
  }
  if (!f.remoteUnderstood) errors.remoteUnderstood = t("model.read_the_warning_above_and_tick");
}

/** Check the first-run form; the app checks again. */
export function checkSetup(
  f: SetupForm,
  d: Defaults,
  pruneSupported: boolean | null,
  saved: SavedRemote = { passwordSaved: false },
  style: PathStyle = "unix",
): SetupErrors {
  const errors: SetupErrors = {};
  // A watch-only box ticked in another mode does not stop an offline signer: the box is hidden in
  // that mode and `choiceFromForm` sends watch_only false for it.
  if (f.mode === "remote") checkRemote(f, saved, errors, style);
  const dir = f.datadir.trim();
  if (!dir) errors.datadir = t("model.enter_a_folder");
  else {
    const problem = pathProblem(dir, style);
    if (problem) errors.datadir = pathText(problem, style, "folder", dir);
  }
  const tor = f.torAddress.trim();
  if (f.tor && !torAddressOk(tor)) errors.tor = t("model.bad_is_not_an_ip_address", { bad: tor, LOCAL_DEVNET_PEER: TOR_ADDRESS });
  // The wallet service reads Bitcoin for swaps in the local and remote modes; the offline signer runs none.
  if (f.mode !== "cold") {
    const servers = parseSwapServers(swapServersText(f, d));
    const badServer = servers.find((u) => !swapServerOk(u));
    if (badServer !== undefined) errors.swap = t("model.swap_servers_bad_address", { bad: badServer });
    else if (servers.length === 1 || servers.length > MAX_SWAP_ESPLORA || new Set(servers).size !== servers.length)
      errors.swap = t("model.swap_servers_count", { min: MIN_SWAP_ESPLORA, max: MAX_SWAP_ESPLORA });
    const eth = parseSwapServers(swapEthServersText(f, d));
    const badEth = eth.find((u) => !swapServerOk(u));
    if (badEth !== undefined) errors.swapEth = t("model.swap_servers_bad_address", { bad: badEth });
    else if (eth.length === 1 || eth.length > MAX_SWAP_ESPLORA || new Set(eth).size !== eth.length)
      errors.swapEth = t("model.swap_servers_count", { min: MIN_SWAP_ESPLORA, max: MAX_SWAP_ESPLORA });
  }
  // Peers and pruning belong to the app's own node; the other modes run none.
  if (f.mode !== "local") return errors;
  const peers = parsePeers(f.peers);
  const bad = peers.find((p) => !peerOk(p) && !(f.tor && onionPeerOk(p)));
  if (bad !== undefined) errors.peers = t("model.bad_is_not_an_ip_address", { bad, LOCAL_DEVNET_PEER });
  else if (peers.length > MAX_PEERS) errors.peers = t("model.at_most_max_peers_peers", { MAX_PEERS, count: MAX_PEERS });
  if (f.pruned) {
    const min = minPruneMib(f.network, d);
    const n = Number(f.pruneMib);
    if (pruneSupported === false) errors.prune = t("model.this_latarisd_cannot_prune_choose_a");
    else if (!/^\d+$/.test(f.pruneMib.trim()) || !Number.isSafeInteger(n))
      errors.prune = t("model.enter_a_whole_number_of_mib");
    else if (n < min) errors.prune = t("model.at_least_v0_mib_on_network", { v0: num(min), network: networkName(f.network) });
  }
  return errors;
}

export function hasErrors(e: SetupErrors): boolean {
  return Object.values(e).some(Boolean);
}

/** What the screen says of Tor (`TorView`). */
export function torText(state: TorState): { label: string; tone: Tone } {
  switch (state) {
    case "checking":
      return { label: t("model.tor_checking"), tone: "muted" };
    case "not_found":
      return { label: t("model.tor_not_found"), tone: "danger" };
    case "found":
      return { label: t("model.tor_found"), tone: "info" };
    case "connected":
      return { label: t("model.tor_connected"), tone: "ok" };
  }
}

export const phases = (): Record<Phase, { label: string; tone: Tone }> => ({
  setup: { label: t("model.not_set_up"), tone: "muted" },
  starting: { label: t("model.starting"), tone: "info" },
  running: { label: t("model.running"), tone: "ok" },
  offline: { label: t("model.offline_signer"), tone: "ok" },
  stopping: { label: t("model.stopping"), tone: "info" },
  stopped: { label: t("model.stopped"), tone: "muted" },
  failed: { label: t("model.stopped_by_a_problem"), tone: "danger" },
});

/**
 * The node's sync state in words. "Up to date" needs a peer past its handshake whose chain is no
 * longer than ours: right after a peer connects, the node's best header still equals its own height.
 */
export function syncState(
  chain: Chain | null,
  settings: Pick<Settings, "network" | "peers"> | null | undefined,
  nodeRunning = true,
): { label: string; tone: Tone } {
  if (!nodeRunning) return { label: t("model.the_node_is_not_running"), tone: "muted" };
  if (!chain) return { label: t("model.waiting_for_the_node"), tone: "muted" };
  const target = Math.max(chain.headers, chain.peer_height ?? 0);
  if (target > chain.blocks)
    return {
      label: t("model.syncing_block_v0_of_v1", { v0: num(chain.blocks), v1: num(target) }),
      tone: "info",
    };
  const added = settings?.peers?.length ?? 0;
  if (chain.peers === 0) {
    if (added > 0) return { label: t("model.no_peers_yet_trying_the_peers"), tone: "warn" };
    if (settings?.network === "regtest") return { label: t("model.up_to_date_regtest_has_no"), tone: "ok" };
    return settings?.network === "main"
      ? { label: t("model.no_peers_yet_looking_for_main"), tone: "warn" }
      : { label: t("model.no_peers_yet_looking_for_testnet"), tone: "warn" };
  }
  if (chain.peer_height === null) return { label: t("model.connected_waiting_to_learn_the_peers"), tone: "info" };
  return { label: t("model.up_to_date_with_its_peers"), tone: "ok" };
}

/** The headline of a problem: its message, or for a folder that is not the app's, the sentence in the person's language. */
export function problemTitle(kind: ProblemKind, message: string): string {
  return kind === "folder_not_ours" ? t("model.already_holds_other_files", { path: message }) : message;
}

/** Whether a problem is mended in Settings (no Restart beside it). */
export function problemIsSettings(kind: ProblemKind): boolean {
  return kind === "settings" || kind === "folder_not_ours";
}

/** What the operator can do about a problem. */
export function advice(kind: ProblemKind): string {
  switch (kind) {
    case "settings":
      return t("model.change_the_settings_and_start_again");
    case "folder_not_ours":
      return t("model.choose_an_empty_or_new_folder");
    case "port_in_use":
      return t("model.stop_the_other_program_that_uses");
    case "program_missing":
      return t("model.an_installed_app_runs_only_the");
    case "blocked":
      return t("model.antivirus_blocked_a_program");
    case "start_failed":
      return t("model.check_that_the_data_directory_can");
    case "exited":
      return t("model.the_program_s_last_lines_are");
  }
}

/** Add new log lines, keeping the newest `max`. */
export function appendLogs(lines: LogLine[], incoming: LogLine[], max: number): LogLine[] {
  if (incoming.length === 0) return lines;
  const last = lines.at(-1)?.seq ?? 0;
  const merged = lines.concat(incoming.filter((l) => l.seq > last));
  return merged.length > max ? merged.slice(merged.length - max) : merged;
}

export type LogFilter = "all" | LogLine["source"];

export const sourceNames = (): Record<LogLine["source"], string> => ({
  app: t("model.source_app"),
  node: t("model.source_node"),
  wallet: t("model.source_wallet"),
  miner: t("model.source_miner"),
});

/** The command's choice from the form. */
export function choiceFromForm(f: SetupForm): import("./api").Choice {
  const base = {
    network: f.network,
    datadir: f.datadir.trim(),
    mode: f.mode,
    watch_only: f.mode !== "cold" && f.watchOnly,
    // The user's own list (also an empty one), or null for the network's defaults.
    swap_esplora: f.swapEsplora === null ? null : parseSwapServers(f.swapEsplora),
    swap_eth_rpc: f.swapEthRpc === null ? null : parseSwapServers(f.swapEthRpc),
    tor: f.tor ? f.torAddress.trim() : null,
  };
  if (f.mode === "local")
    return {
      ...base,
      prune_mib: f.pruned ? Number(f.pruneMib) : 0,
      peers: parsePeers(f.peers),
      accept_incoming: f.acceptIncoming,
    };
  const choice = { ...base, prune_mib: 0, peers: [], accept_incoming: false };
  if (f.mode === "cold") return choice;
  return {
    ...choice,
    remote:
      f.remoteAuth === "cookie"
        ? { host: f.remoteHost.trim(), rpc_port: Number(f.remotePort.trim()), cookie_file: f.remoteCookie.trim() }
        : {
            host: f.remoteHost.trim(),
            rpc_port: Number(f.remotePort.trim()),
            rpc_user: f.remoteUser.trim(),
            rpc_password: f.remotePassword,
          },
  };
}

// ---- Sync time estimate ----

/** A height seen at a time: the node's blocks, or (with a remote node) the wallet's synced height. */
export interface Sample {
  atMs: number;
  height: number;
}

/** How far back the recent rate looks. */
export const SAMPLE_WINDOW_MS = 10 * 60_000;
/** The shortest span of samples an estimate is made from. */
export const MIN_SPAN_MS = 30_000;

/**
 * Add a sample, dropping those older than the window. A height that went down (a restart, a reorg)
 * or a clock that went back starts the samples again.
 */
export function addSample(samples: Sample[], s: Sample, windowMs = SAMPLE_WINDOW_MS): Sample[] {
  const last = samples.at(-1);
  if (last && (s.height < last.height || s.atMs < last.atMs)) return [s];
  if (last && s.atMs === last.atMs) return samples;
  return [...samples.filter((x) => s.atMs - x.atMs <= windowMs), s];
}

export interface SyncEstimate {
  /** Height over target, 0 to 1. */
  progress: number;
  /** Blocks still to go. */
  remaining: number;
  /** Blocks a minute over the whole window. */
  perMinute: number;
  /** The quicker end of the range, in seconds. */
  lowSecs: number;
  /** The slower end, or null when some recent stretch made no progress (no upper bound). */
  highSecs: number | null;
}

/**
 * Time left at the recent rate, as a range: the rates of the whole window and of its older and
 * newer halves, the fastest made 25 % faster and the slowest 25 % slower. Null when there is
 * nothing to estimate (no target ahead, less than `MIN_SPAN_MS` of samples, or no progress).
 */
export function syncEstimate(samples: Sample[], target: number): SyncEstimate | null {
  const first = samples[0];
  const last = samples.at(-1);
  if (!first || !last || target <= last.height) return null;
  const span = last.atMs - first.atMs;
  if (span < MIN_SPAN_MS || last.height <= first.height) return null;
  const rate = (a: Sample, b: Sample) => (b.height - a.height) / ((b.atMs - a.atMs) / 1000);
  const whole = rate(first, last);
  const rates = [whole];
  const mid = first.atMs + span / 2;
  const split = samples.filter((x) => x.atMs <= mid).at(-1);
  if (split && split !== first && split !== last) rates.push(rate(first, split), rate(split, last));
  const fast = Math.max(...rates) * 1.25;
  const slow = Math.min(...rates) * 0.75;
  const remaining = target - last.height;
  return {
    progress: last.height / target,
    remaining,
    perMinute: whole * 60,
    lowSecs: remaining / fast,
    highSecs: slow > 0 ? remaining / slow : null,
  };
}

function unit(secs: number): [number, "minute" | "hour" | "day"] {
  if (secs < 90 * 60) return [Math.max(1, Math.round(secs / 60)), "minute"];
  if (secs < 48 * 3600) return [Math.round(secs / 3600), "hour"];
  return [Math.round(secs / 86_400), "day"];
}

/** A range of time in words: "4–9 minutes", "50 minutes to 2 hours", "at least 3 hours", in the language. */
export function durationRange(lowSecs: number, highSecs: number | null): string {
  const [lo, lu] = unit(lowSecs);
  if (highSecs === null) return t("duration.at_least", { time: span(lo, lu) });
  const [hi, hu] = unit(highSecs);
  if (lu === hu) return lo === hi ? t("duration.about", { time: span(lo, lu) }) : spanRange(lo, hi, lu);
  return t("duration.range", { low: span(lo, lu), high: span(hi, hu) });
}

/** Progress as a percentage that never shows 100 % before the end. */
export function percent(progress: number): string {
  const tenths = Math.floor(Math.min(1, Math.max(0, progress)) * 1000);
  return `${decimal(tenths / 10, 1)} %`;
}

/** "100 blocks a minute", in the language's plural. */
export function blocksPerMinute(rate: number): string {
  return t("app.blocks_per_minute", { count: rate, shown: num(rate) });
}

/** The estimate in words. It is an estimate with a range, never a promise. */
export function estimateText(e: SyncEstimate): string {
  const rate = Math.round(e.perMinute);
  return t("model.estimate_v0_left_at_the_recent", { v0: durationRange(e.lowSecs, e.highSecs), rate: blocksPerMinute(rate) });
}

/** The height that is being synced towards, and the height reached: the node's (local mode) or the wallet's (remote). */
export function syncTarget(
  mode: Mode,
  chain: Chain | null,
  wallet: { synced_height: number | null; node_height: number | null } | null,
): { height: number; target: number } | null {
  if (mode === "local") {
    if (!chain) return null;
    return { height: chain.blocks, target: Math.max(chain.headers, chain.peer_height ?? 0) };
  }
  if (mode === "remote" && wallet?.synced_height != null && wallet.node_height != null)
    return { height: wallet.synced_height, target: wallet.node_height };
  return null;
}

// ---- Watch-only wallet ----

/**
 * What a watch-only app has loaded: nothing yet, the watch-only wallet, or a wallet of another kind
 * (a spending wallet restored or copied into `watch-only/`). Only the first two are called a wallet
 * that cannot spend, and only a watch-only one gets a wallet window (the app checks again).
 */
export function watchOnlyWallet(info: Pick<WalletSummary, "loaded" | "kind"> | null | undefined): "none" | "watchonly" | "other" {
  if (!info?.loaded) return "none";
  return info.kind === "watchonly" ? "watchonly" : "other";
}

// ---- Backup reminder ----

/** How long "Remind me later" puts the reminder off. */
export const REMINDER_SNOOZE_SECS = 7 * 86_400;

/**
 * The backup reminder's text, or null when none is due: ltr-walletd says a check is due (never
 * checked, or more than `reminder_days`, 90, ago) for a wallet with recovery words, and it was not
 * put off in the last 7 days. No `backup` (an older ltr-walletd, no wallet yet) means no reminder.
 */
export function backupReminder(backup: Backup | null, dismissedAt: number | null, nowSecs: number): string | null {
  if (!backup || !backup.has_words || !backup.check_due) return null;
  if (dismissedAt !== null && nowSecs >= dismissedAt && nowSecs - dismissedAt < REMINDER_SNOOZE_SECS) return null;
  if (backup.last_verified === null || backup.days_since === null)
    return t("model.your_recovery_words_have_never_been");
  return t("model.your_recovery_words_were_last_checked", {
    when: ago(nowSecs - backup.days_since * 86_400, nowSecs),
    count: backup.reminder_days,
  });
}

// ---- Offline signer: the signer's own review of an PSLT ----

/** One output, judged by the signing wallet's keys. */
export function outputVerdict(o: PsltOutput): { label: string; tone: Tone } {
  if (o.mine === undefined) return { label: t("model.not_judged_no_wallet_here"), tone: "warn" };
  if (o.mine === "change") return { label: t("model.back_to_this_wallet_change"), tone: "ok" };
  if (o.mine === "receive") return { label: t("model.to_this_wallet_a_receive_address"), tone: "ok" };
  if (o.role === "change") return { label: t("model.called_change_but_does_not_pay"), tone: "danger" };
  return { label: t("model.pays_out_of_this_wallet"), tone: "info" };
}

/** Why this PSLT should not be signed here, as the signer judged it (empty: nothing found). */
export function reviewProblems(r: PsltReview): string[] {
  const out: string[] = [];
  if (!r.network_matches) out.push(t("model.this_pslt_is_for_another_network"));
  if (r.outputs.some((o) => o.mine === undefined))
    out.push(t("model.this_computer_has_no_wallet_to"));
  out.push(...(r.warnings ?? []));
  return out;
}

// ---- Peers ----

const PEER_CLASSES: Record<PeerClass, () => string> = {
  ipv4: () => t("model.peer_ipv4"),
  ipv6: () => t("model.peer_ipv6"),
  onion: () => t("model.peer_onion"),
  i2p: () => t("model.peer_i2p"),
  other: () => t("model.peer_other"),
};

/** The kind of address, as people say it. */
export function peerClassName(c: PeerClass): string {
  return (PEER_CLASSES[c] ?? PEER_CLASSES.other)();
}

/** Which way a connection was made, and how it came about when that is worth saying. */
export function peerDirection(p: Pick<Peer, "inbound" | "connection">): string {
  const way = p.inbound ? t("model.peer_incoming") : t("model.peer_outgoing");
  switch (p.connection) {
    case "manual":
      return `${way} · ${t("model.peer_added_by_you")}`;
    case "block-relay-only":
      return `${way} · ${t("model.peer_blocks_only")}`;
    case "feeler":
      return `${way} · ${t("model.peer_test")}`;
    default:
      return way;
  }
}

/** How a connection is protected. */
export function peerTransport(tr: Peer["transport"]): string {
  if (tr === "v2") return t("model.peer_encrypted");
  if (tr === "v1") return t("model.peer_plain");
  return t("model.peer_unknown");
}

/** A ping in milliseconds, or a dash before the first one is measured. */
export function pingText(ms: number | null): string {
  return ms === null ? "—" : t("model.ping_ms", { ms: num(ms) });
}

/** How many peers connected to the node and how many the node connected to. */
export function peerCounts(peers: readonly Peer[]): { incoming: number; outgoing: number } {
  const incoming = peers.filter((p) => p.inbound).length;
  return { incoming, outgoing: peers.length - incoming };
}

/** The steps to let other nodes connect from outside a home network, for the P2P `port`. */
export function forwardingSteps(port: number): string[] {
  return [
    t("model.forward_step_router"),
    t("model.forward_step_find"),
    t("model.forward_step_forward", { port }),
    t("model.forward_step_save"),
    t("model.forward_step_firewall"),
  ];
}

/** The P2P port the app's node listens on: the network's default plus 40 (`src-tauri/src/config.rs`:
 * main 47373, Testnet 47473, regtest 47573). */
export function p2pPort(network: Network): number {
  if (network === "main") return 47_373;
  return network === "regtest" ? 47_573 : 47_473;
}

// ---- Payments, mining, updates, links ----

/** Whether the faucet is offered: on the public test network only. */
export function testnetServices(network: Network | undefined): boolean {
  return network === "devnet";
}

/** Whether a public explorer is linked: main's and the testnet's each have one; regtest has none. */
export function explorerOffered(network: Network | undefined): boolean {
  return network === "main" || network === "devnet";
}

/** A payment's standing in words. */
export function standingText(p: Pick<Payment, "standing" | "confirmations">): string {
  if (p.standing === "pending") return t("model.payment_waiting");
  return p.confirmations > 1 ? t("model.payment_confirmations", { count: p.confirmations }) : t("model.payment_confirmed_once");
}

/** What the mining plate says. */
export function miningText(m: Pick<Mining, "state">): string {
  if (m.state === "running") return t("model.mining_running");
  if (m.state === "paused_on_battery") return t("model.mining_paused");
  if (m.state === "waiting") return t("model.mining_waiting");
  return t("model.mining_off");
}

const HASHRATE_UNITS = ["H/s", "kH/s", "MH/s", "GH/s", "TH/s", "PH/s", "EH/s"] as const;

/** A hash rate in the unit that keeps it short: "263 H/s", "1.25 kH/s". */
export function hashrateText(hashesPerSecond: number): string {
  let v = Math.max(0, hashesPerSecond);
  let i = 0;
  // A value that rounds to 1000 in its unit is shown in the next one: 999.999 kH/s is 1.00 MH/s.
  while (i < HASHRATE_UNITS.length - 1 && (i === 0 ? v >= 1000 : Math.round(v * 100) >= 100_000)) {
    v /= 1000;
    i += 1;
  }
  return `${i === 0 ? num(Math.round(v)) : decimal(v, 2)}\u00a0${HASHRATE_UNITS[i]}`;
}

/** How long a miner at `hashrate` takes to find a block on average: the hashes a block takes over the rate. Null when either is not known. */
export function expectedBlockSeconds(m: Pick<Mining, "hashrate" | "block_hashes">): number | null {
  if (m.hashrate === null || m.block_hashes === null || m.hashrate <= 0 || m.block_hashes <= 0) return null;
  return m.block_hashes / m.hashrate;
}

/** The expected time to a block in words: "about 3 hours". */
export function expectedBlockText(secs: number): string {
  return durationRange(secs, secs);
}

/** The notice while the next block is one of the first blocks that pay no reward; null once it is not (and on a network without them). */
export function launchNotice(m: Pick<Mining, "launch" | "height">): string | null {
  const l = m.launch;
  if (l === null || m.height === null || m.height >= l.last_free_height) return null;
  return t("model.mining_launch", {
    last: num(l.last_free_height),
    first: num(l.first_paid_height),
    time: durationRange(l.seconds_left, l.seconds_left),
  });
}

/** When a block's reward can be spent, in words. */
export function maturityText(m: Pick<Mining, "maturity">): string | null {
  if (m.maturity <= 0) return null;
  return t("model.mining_maturity", { count: m.maturity, shown: num(m.maturity) });
}

/** What the card says when the miner's file is not ready (Windows: it is not in the installer); null when it is. */
export function minerFileText(file: MinerFile): string | null {
  switch (file) {
    case "ready":
      return null;
    case "missing":
      return t("model.mining_miner_missing");
    case "not_available":
      return t("model.mining_miner_unavailable");
    case "wrong_file":
      return t("model.mining_miner_wrong");
    case "changed":
      return t("model.mining_miner_changed");
    case "blocked":
      return t("model.mining_miner_blocked");
    case "copy_failed":
      return t("model.mining_miner_copy_failed");
    case "unreadable":
      return t("model.mining_miner_unreadable");
  }
}

/** Whether the person can choose the miner's file (not where the build cannot check one). */
export function minerFileChoosable(file: MinerFile): boolean {
  return file !== "ready" && file !== "not_available";
}

/** The shares of the processor mining may use. */
export const MINE_SHARES = [25, 50, 75, 100] as const;

/** The notice about the update: a newer version, or a corrected build of this one. */
export function availableText(version: string, corrected: boolean): string {
  return corrected ? t("panels.corrected_build_available", { version }) : t("panels.version_available", { version });
}

/** The notice about the update. */
export type UpdateLine =
  | { kind: "available"; version: string; corrected: boolean }
  | { kind: "no_keys" }
  | { kind: "off" }
  | { kind: "error"; error: string }
  | { kind: "current"; checkedAt: number }
  | { kind: "never" };

/** What the About box says about updates: a newer version beats everything, then why there is no answer. */
export function updateLine(u: UpdateView): UpdateLine {
  if (u.available) return { kind: "available", version: u.available, corrected: u.corrected };
  if (!u.keys_built_in) return { kind: "no_keys" };
  if (!u.enabled) return { kind: "off" };
  if (u.error) return { kind: "error", error: u.error };
  if (u.checked_at !== null) return { kind: "current", checkedAt: u.checked_at };
  return { kind: "never" };
}

/** Why a payment link was not opened, in a sentence. */
export function linkProblemText(p: LinkProblem): string {
  switch (p) {
    case "not_a_link":
      return t("model.link_not_a_link");
    case "too_long":
      return t("model.link_too_long");
    case "bad_address":
      return t("model.link_bad_address");
    case "wrong_network":
      return t("model.link_wrong_network");
    case "bad_amount":
      return t("model.link_bad_amount");
    case "bad_text":
      return t("model.link_bad_text");
    case "bad_parameter":
      return t("model.link_bad_parameter");
  }
}

/** The texts of the tray menu and the notifications, in the screen's language (sent to the app). */
export function nativeText(): NativeText {
  return {
    tray_show: t("native.tray_show"),
    tray_wallet: t("native.tray_wallet"),
    tray_quit: t("native.tray_quit"),
    tray_tooltip: t("native.tray_tooltip"),
    notify_title: t("native.notify_title"),
    payment_received: t("native.payment_received", { amount: "{amount}" }),
    payment_confirmed: t("native.payment_confirmed", { amount: "{amount}" }),
    payments_several: t("native.payments_several", { count: "{count}" }),
    wallet_window: t("native.wallet_window"),
    dialog_save_diagnostics: t("native.dialog_save_diagnostics"),
    dialog_text_files: t("native.dialog_text_files"),
    decimal_mark: LOCALE_INFO[language()].decimal,
    link_replace_send: t("native.link_replace_send"),
    link_open: t("native.link_open"),
    link_keep: t("native.link_keep"),
    start_failed: t("native.start_failed"),
    app_stopped: t("native.app_stopped"),
    webview_stuck: t("native.webview_stuck"),
    error_log: t("native.error_log", { path: "{path}" }),
    file_not_saved: t("native.file_not_saved"),
  };
}
