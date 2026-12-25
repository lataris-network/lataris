import { describe, expect, it } from "vitest";
import { formatNumber } from "@ltr/ui-kit";
import type { Defaults, LogLine, Mining, Peer, UpdateView } from "./api";
import {
  addSample,
  advice,
  badName,
  appendLogs,
  backupReminder,
  checkSetup,
  joinPath,
  pathStyleOf,
  pickedFolder,
  problemIsSettings,
  problemTitle,
  choiceFromForm,
  durationRange,
  estimateText,
  hasErrors,
  hostOk,
  forwardingSteps,
  defaultSwapServers,
  initialForm,
  swapEthServersText,
  defaultSwapEthServers,
  swapServersText,
  isLoopbackHost,
  linkProblemText,
  minerFileChoosable,
  minerFileText,
  MINE_SHARES,
  miningText,
  nativeText,
  p2pPort,
  peerClassName,
  peerCounts,
  peerDirection,
  peerTransport,
  pingText,
  standingText,
  testnetServices,
  explorerOffered,
  expectedBlockSeconds,
  expectedBlockText,
  hashrateText,
  launchNotice,
  maturityText,
  availableText,
  updateLine,
  MAX_PEERS,
  MIN_SPAN_MS,
  minPruneMib,
  networks,
  networkName,
  outputVerdict,
  parsePeers,
  peerOk,
  onionPeerOk,
  isNearHost,
  torAddressOk,
  torText,
  TOR_ADDRESS,
  TOR_BROWSER_ADDRESS,
  percent,
  plainHttpOverNetwork,
  REMINDER_SNOOZE_SECS,
  remoteWarning,
  reviewProblems,
  type Sample,
  SAMPLE_WINDOW_MS,
  type SetupForm,
  syncEstimate,
  syncState,
  syncTarget,
  updateForm,
  watchOnlyWallet,
} from "./model";
import { t } from "./i18n/t";

const d: Defaults = {
  datadir: "/home/u/.lataris-desktop",
  prune_mib: 3072,
  min_prune_mib_devnet: 3072,
  min_prune_mib_regtest: 1,
  settings_file: "/home/u/.config/org.lataris.desktop/settings.json",
  swap_esplora_devnet: ["https://mempool.space/signet/api", "https://blockstream.info/signet/api"],
  swap_eth_rpc_devnet: ["https://ethereum-sepolia-rpc.publicnode.com", "https://sepolia.gateway.tenderly.co", "https://1rpc.io/sepolia"],
  swap_esplora_main: ["https://mempool.space/api", "https://blockstream.info/api", "https://mempool.emzy.de/api"],
  swap_eth_rpc_main: ["https://ethereum-rpc.publicnode.com", "https://mainnet.gateway.tenderly.co", "https://eth.drpc.org"],
};

const form: SetupForm = { ...initialForm(null, d), datadir: "~/.lataris-desktop" };

describe("first-run form", () => {
  it("accepts the defaults", () => {
    expect(hasErrors(checkSetup(form, d, true))).toBe(false);
    expect(hasErrors(checkSetup({ ...form, datadir: "/data/ltr" }, d, null))).toBe(false);
  });

  it("runs the main network", () => {
    expect(checkSetup({ ...form, network: "main" }, d, true).network).toBeUndefined();
    expect(networks().find((n) => n.id === "main")?.enabled).toBe(true);
  });

  it("offers main first and to a new install, Testnet second, and regtest only under Developer", () => {
    expect(networks()[0]).toMatchObject({ id: "main", name: "Main", enabled: true, developer: false });
    expect(initialForm(null, d).network).toBe("main");
    // The public test network's identifier is devnet; people see it as Testnet.
    expect(networks()[1]).toMatchObject({ id: "devnet", name: "Testnet", enabled: true, developer: false });
    expect(networks().filter((n) => !n.developer).map((n) => n.id)).toEqual(["main", "devnet"]);
    // A saved testnet setup stays on the testnet.
    expect(initialForm({ network: "devnet", datadir: "/data/ltr", prune_mib: 0 }, d).network).toBe("devnet");
    expect(networks().filter((n) => n.developer).map((n) => n.id)).toEqual(["regtest"]);
    expect(networkName("devnet")).toBe("Testnet");
    expect(networkName("regtest")).toBe("Regtest");
    // A saved regtest setup keeps its network.
    expect(initialForm({ network: "regtest", datadir: "/data/ltr", prune_mib: 0 }, d).network).toBe("regtest");
    // No name a person sees says devnet.
    for (const n of networks()) expect(`${n.name} ${n.detail}`, n.id).not.toMatch(/devnet/i);
  });

  it("wants a full, plain path", () => {
    for (const bad of ["", "  ", "data", "./x", "/a/../b", "/"]) {
      expect(checkSetup({ ...form, datadir: bad }, d, true).datadir, bad).toBeTruthy();
    }
    for (const good of ["/data/ltr", "~", "~/Lataris", "  /data/ltr  "]) {
      expect(checkSetup({ ...form, datadir: good }, d, true).datadir, good).toBeUndefined();
    }
  });

  it("knows each system's way of writing a path", () => {
    expect(pathStyleOf("windows x86_64")).toBe("windows");
    expect(pathStyleOf("Windows 11")).toBe("windows");
    expect(pathStyleOf("linux x86_64")).toBe("unix");
    expect(pathStyleOf("macos aarch64")).toBe("unix");
    expect(pathStyleOf("Linux 6.8")).toBe("unix");
  });

  it("takes every way a Windows user writes a folder, the default first", () => {
    const win = (datadir: string) => checkSetup({ ...form, datadir }, d, true, { passwordSaved: false }, "windows").datadir;
    for (const good of [
      "C:\\Users\\you\\AppData\\Local\\Lataris Desktop",
      "c:\\Lataris",
      "C:/Users/you/Lataris",
      "D:\\Lataris\\",
      "  D:\\Lataris  ",
      "C:\\Program Files\\Lataris",
      "\\\\server\\share\\Lataris",
      "//server/share/Lataris",
      "C:\\Users\\you\\.lataris-desktop",
      "C:\\console\\comfort\\Lataris.v2\\lpt10",
      "~",
      "~\\Lataris",
      "~/Lataris",
    ]) {
      expect(win(good), good).toBeUndefined();
    }
  });

  it("refuses what is not a full Windows folder, each with its own words", () => {
    const win = (datadir: string) => checkSetup({ ...form, datadir }, d, true, { passwordSaved: false }, "windows").datadir;
    const full = "Enter a full path, such as C:\\Users\\you\\Lataris.";
    for (const relative of ["Lataris", ".\\Lataris", "C:Lataris", "C:", "\\Lataris", "/home/you", "\\\\server", "\\\\server\\", "~you\\x"]) {
      expect(win(relative), relative).toBe(full);
    }
    for (const parent of ["C:\\a\\..\\b", "C:/a/../b", "C:\\a/..\\b", "~\\..\\x", "~/../x", "C:\\.."]) {
      expect(win(parent), parent).toBe("The path may not contain “..”.");
    }
    for (const root of ["C:\\", "c:/", "C:\\.", "\\\\server\\share", "\\\\server\\share\\"]) {
      expect(win(root), root).toBe("Choose a folder, not the root of the disk.");
    }
    expect(win("")).toBe("Enter a folder.");
  });

  it("refuses the names and device paths Windows does not take, saying which name", () => {
    const win = (datadir: string) => checkSetup({ ...form, datadir }, d, true, { passwordSaved: false }, "windows").datadir;
    const name = (n: string) =>
      `“${n}” cannot be used in a Windows path. A name may not end with a dot or a space, may not be a reserved name (CON, PRN, AUX, NUL, COM1 to COM9, LPT1 to LPT9), and may not contain : < > " | ? *.`;
    for (const [bad, n] of [
      ["C:\\Users\\you\\Lataris.", "Lataris."],
      ["C:\\a \\b", "a "],
      ["C:\\a\\b.\\c", "b."],
      ["C:\\CON", "CON"],
      ["C:\\x\\nul.txt", "nul.txt"],
      ["D:\\x\\Aux", "Aux"],
      ["C:\\x\\prn", "prn"],
      ["C:\\x\\COM1", "COM1"],
      ["C:\\x\\lpt9.log", "lpt9.log"],
      ["C:\\x\\COM\u00b9", "COM\u00b9"],
      ["C:\\a\\b:c", "b:c"],
      ["C:\\a:b", "a:b"],
      ["C:\\a\\b?", "b?"],
      ["C:\\a\\<b>", "<b>"],
      ["\\\\server\\share\\a:b", "a:b"],
      ["~\\con", "con"],
      ["~/x:y", "x:y"],
    ] as const) {
      expect(win(bad), bad).toBe(name(n));
    }
    const device = "Paths that start with \\\\?\\ or \\\\.\\ are not accepted. Enter a full path, such as C:\\Users\\you\\Lataris.";
    for (const bad of ["\\\\?\\C:\\Lataris", "\\\\.\\C:\\Lataris", "\\\\?\\UNC\\server\\share\\x", "//?/C:/Lataris", "\\\\.\\PhysicalDrive0"]) {
      expect(win(bad), bad).toBe(device);
    }
    // The cookie file is judged the same way.
    const remote = { ...form, mode: "remote" as const, remoteHost: "192.168.1.20", remotePort: "47432", remoteAuth: "cookie" as const, remoteUnderstood: true };
    expect(checkSetup({ ...remote, remoteCookie: "C:\\keys\\nul" }, d, true, { passwordSaved: false }, "windows").remoteCookie).toBe(name("nul"));
    expect(badName("C:\\Lataris", "windows")).toBeUndefined();
    expect(badName("\\\\server\\share\\Lataris", "windows")).toBeUndefined();
    // None of this is a Unix rule.
    const unix = (datadir: string) => checkSetup({ ...form, datadir }, d, true, { passwordSaved: false }, "unix").datadir;
    for (const fine of ["/data/Lataris.", "/data/con", "/Volumes/a:b/x", "/data/a b "]) expect(unix(fine), fine).toBeUndefined();
  });

  it("keeps the Unix rules on macOS and Linux, and a backslash path is not a Unix path", () => {
    const unix = (datadir: string) => checkSetup({ ...form, datadir }, d, true, { passwordSaved: false }, "unix").datadir;
    expect(unix("C:\\Lataris")).toBe("Enter a full path, starting with / or ~/.");
    expect(unix("~\\Lataris")).toBe("Enter a full path, starting with / or ~/.");
    expect(unix("/a/../b")).toBe("The path may not contain “..”.");
    expect(unix("/")).toBe("Choose a folder, not the root of the disk.");
    // A backslash is a letter in a Unix file name.
    expect(unix("/data/a\\..\\b")).toBeUndefined();
    expect(unix("/Users/you/Library/Application Support/Lataris Desktop")).toBeUndefined();
  });

  it("names the node cookie's path as the system writes it", () => {
    const remote = { ...form, mode: "remote" as const, remoteHost: "192.168.1.20", remotePort: "47432", remoteAuth: "cookie" as const, remoteUnderstood: true };
    const win = (remoteCookie: string) => checkSetup({ ...remote, remoteCookie }, d, true, { passwordSaved: false }, "windows").remoteCookie;
    expect(win("C:\\Users\\you\\node.cookie")).toBeUndefined();
    expect(win("node.cookie")).toBe("Enter a full path, such as C:\\Users\\you\\node.cookie.");
    expect(win("C:\\")).toBe("Enter a full path, such as C:\\Users\\you\\node.cookie.");
    expect(win("C:\\a\\..\\.cookie")).toBe("The path may not contain “..”.");
  });

  it("shows the folders the node and the wallet will really use", () => {
    expect(joinPath("windows", "C:\\Users\\you\\Lataris", "main", "wallet")).toBe("C:\\Users\\you\\Lataris\\main\\wallet");
    expect(joinPath("windows", "D:\\", "main")).toBe("D:\\main");
    expect(joinPath("windows", "D:/Lataris/", "main")).toBe("D:/Lataris/main");
    expect(joinPath("unix", "/home/you/.lataris-desktop", "main")).toBe("/home/you/.lataris-desktop/main");
    expect(joinPath("unix", "~/x/", "devnet", "watch-only")).toBe("~/x/devnet/watch-only");
  });

  it("tells a file that could not be read from a wrong one", () => {
    expect(minerFileText("unreadable")).toBe("This file could not be read. Choose ltr-miner.exe on this computer.");
    expect(minerFileText("unreadable")).not.toBe(minerFileText("wrong_file"));
    expect(minerFileText("ready")).toBeNull();
    expect(minerFileChoosable("unreadable")).toBe(true);
    expect(minerFileChoosable("blocked")).toBe(true);
    expect(minerFileChoosable("not_available")).toBe(false);
  });

  it("puts a folder picked in the dialog into a folder named Lataris", () => {
    expect(pickedFolder("windows", "C:\\Users\\you\\Documents")).toBe("C:\\Users\\you\\Documents\\Lataris");
    expect(pickedFolder("windows", "C:\\Users\\you")).toBe("C:\\Users\\you\\Lataris");
    expect(pickedFolder("windows", "D:\\")).toBe("D:\\Lataris");
    expect(pickedFolder("windows", "D:\\Lataris")).toBe("D:\\Lataris");
    expect(pickedFolder("windows", "D:\\Data\\lataris\\")).toBe("D:\\Data\\lataris");
    expect(pickedFolder("windows", "\\\\server\\share")).toBe("\\\\server\\share\\Lataris");
    expect(pickedFolder("unix", "/home/you")).toBe("/home/you/Lataris");
    expect(pickedFolder("unix", "/")).toBe("/Lataris");
    expect(pickedFolder("unix", "/home/you/Lataris/")).toBe("/home/you/Lataris");
    expect(pickedFolder("unix", "/home/you/lataris")).toBe("/home/you/lataris/Lataris");
  });

  it("says in words that a folder with other files in it is not taken over", () => {
    expect(problemTitle("folder_not_ours", "C:\\Users\\you\\Documents")).toBe(
      "C:\\Users\\you\\Documents already holds other files, so the app will not take it over. Taking it over would change who can open everything in it.",
    );
    expect(problemTitle("settings", "x")).toBe("x");
    expect(advice("folder_not_ours")).toBe("Choose an empty folder or a new one, such as a folder named Lataris, in Settings, then start the app again.");
    expect(problemIsSettings("folder_not_ours")).toBe(true);
    expect(problemIsSettings("settings")).toBe(true);
    expect(problemIsSettings("exited")).toBe(false);
  });

  it("checks the prune target per network", () => {
    expect(minPruneMib("devnet", d)).toBe(3072);
    expect(minPruneMib("regtest", d)).toBe(1);
    expect(minPruneMib("main", d)).toBe(3072);
    expect(checkSetup({ ...form, pruned: true, pruneMib: "3071" }, d, true).prune).toBe(`At least ${formatNumber(3072)} MiB on Main.`);
    expect(checkSetup({ ...form, network: "devnet", pruned: true, pruneMib: "3071" }, d, true).prune).toBe(
      `At least ${formatNumber(3072)} MiB on Testnet.`,
    );
    expect(checkSetup({ ...form, pruned: true, pruneMib: "3072" }, d, true).prune).toBeUndefined();
    expect(checkSetup({ ...form, network: "regtest", pruned: true, pruneMib: "5" }, d, true).prune).toBeUndefined();
    expect(checkSetup({ ...form, pruned: true, pruneMib: "4.5" }, d, true).prune).toMatch(/whole number/);
    expect(checkSetup({ ...form, pruned: true, pruneMib: "4000" }, d, false).prune).toMatch(/cannot prune/);
    expect(checkSetup({ ...form, pruned: false }, d, false).prune).toBeUndefined();
  });
});

describe("peers", () => {
  it("takes IP addresses with or without a port", () => {
    expect(parsePeers(" 127.0.0.1:47433, 10.0.0.2\n[::1]:47433 ")).toEqual(["127.0.0.1:47433", "10.0.0.2", "[::1]:47433"]);
    for (const ok of ["127.0.0.1:47433", "10.0.0.2", "[::1]:47433", "::1", "fe80::1"]) expect(peerOk(ok), ok).toBe(true);
    for (const bad of ["seed.example:47433", "127.0.0.1:", "127.0.0.1:0", "127.0.0.1:70000", "256.0.0.1", "--connect", "[::1]"])
      expect(peerOk(bad), bad).toBe(false);
  });

  it("checks them in the form", () => {
    expect(checkSetup({ ...form, peers: "127.0.0.1:47433" }, d, true).peers).toBeUndefined();
    expect(checkSetup({ ...form, peers: "127.0.0.1:47433 seed.example" }, d, true).peers).toMatch(/seed\.example/);
    expect(checkSetup({ ...form, peers: Array(MAX_PEERS + 1).fill("10.0.0.1").join(" ") }, d, true).peers).toMatch(/At most/);
  });

  it("says plainly that a testnet node finds other nodes by itself", () => {
    expect(networks().find((n) => n.id === "devnet")?.detail).toMatch(/public test network.*finds other testnet nodes by itself/);
    expect(networks().some((n) => /shared/i.test(n.detail))).toBe(false);
  });
});

describe("sync state", () => {
  const devnet = { network: "devnet" as const, peers: [] };
  const chain = { chain: "devnet", blocks: 10, headers: 10, peers: 3, peer_height: 10, pruned: false };
  it("says what the node is doing", () => {
    expect(syncState(null, devnet).label).toMatch(/Waiting/);
    expect(syncState(null, devnet, false).label).toMatch(/not running/);
    expect(syncState({ ...chain, headers: 2500 }, devnet).label).toBe(`Syncing block 10 of ${formatNumber(2500)}`);
    expect(syncState(chain, devnet)).toEqual({ label: "Up to date with its peers", tone: "ok" });
    expect(syncState({ ...chain, peers: 0, peer_height: null }, { network: "regtest" }).tone).toBe("ok");
  });

  it("does not call a node up to date before it knows its peers' chain", () => {
    // Just connected: no peer past its handshake yet, and the best header is still our own tip.
    expect(syncState({ ...chain, peer_height: null }, devnet).tone).toBe("info");
    // The peer is 10,000 blocks ahead, before any header has arrived.
    expect(syncState({ ...chain, peer_height: 10_010 }, devnet)).toEqual({
      label: `Syncing block 10 of ${formatNumber(10_010)}`,
      tone: "info",
    });
    // A peer behind us does not make us behind.
    expect(syncState({ ...chain, peer_height: 4 }, devnet).tone).toBe("ok");
  });

  it("explains a testnet node with no peers", () => {
    const lonely = { ...chain, peers: 0, peer_height: null };
    expect(syncState(lonely, devnet)).toEqual({
      label: "No peers yet. Looking for other testnet nodes. You can also add a peer in Settings.",
      tone: "warn",
    });
    expect(syncState(lonely, { network: "devnet", peers: ["127.0.0.1:47433"] }).label).toMatch(/peers you added/);
  });

  it("explains a main-network node with no peers without calling it a testnet node", () => {
    const lonely = { ...chain, chain: "main", peers: 0, peer_height: null };
    expect(syncState(lonely, { network: "main", peers: [] })).toEqual({
      label: "No peers yet. Looking for other nodes. You can also add a peer in Settings.",
      tone: "warn",
    });
  });
});

describe("logs", () => {
  const line = (seq: number): LogLine => ({ seq, at_ms: 0, source: "node", text: `l${seq}` });
  it("appends only new lines and keeps the newest", () => {
    let lines = appendLogs([], [line(1), line(2)], 3);
    lines = appendLogs(lines, [line(2), line(3), line(4)], 3);
    expect(lines.map((l) => l.seq)).toEqual([2, 3, 4]);
    expect(appendLogs(lines, [], 3)).toBe(lines);
  });
});

describe("advice", () => {
  it("names a way forward for every problem", () => {
    for (const k of ["settings", "port_in_use", "program_missing", "blocked", "start_failed", "exited"] as const) {
      expect(advice(k).length).toBeGreaterThan(10);
    }
    expect(advice("port_in_use")).toMatch(/another/i);
    // An installed app has no override to point at: the advice says to reinstall first.
    expect(advice("program_missing")).toMatch(/^A program the app needs is missing\. Reinstall the app\. In a development build/);
    // Reinstalling alone would give antivirus software the same file to remove again: allowing it comes first.
    expect(advice("blocked")).toMatch(/Protection history.*allow.*Restart.*install the app again/);
  });
});

describe("modes in the form", () => {
  const remote: SetupForm = {
    ...form,
    mode: "remote",
    remoteHost: "192.168.1.20",
    remotePort: "47432",
    remoteAuth: "password",
    remoteUser: "alice",
    remotePassword: "pw",
    remoteUnderstood: true,
  };

  it("starts from the defaults, or from the saved settings without the password", () => {
    expect(initialForm(null, d)).toMatchObject({ mode: "local", watchOnly: false, remotePassword: "", remoteUnderstood: false });
    const f = initialForm(
      {
        network: "devnet",
        datadir: "/d",
        prune_mib: 0,
        mode: "remote",
        remote: { host: "10.0.0.2", rpc_port: 47432, rpc_user: "alice" },
        watch_only: true,
      },
      d,
    );
    expect(f).toMatchObject({ mode: "remote", remoteHost: "10.0.0.2", remotePort: "47432", remoteAuth: "password", watchOnly: true });
    expect(f.remotePassword).toBe("");
  });

  it("checks a remote node's address, port and credentials, and wants the warning read", () => {
    expect(hasErrors(checkSetup(remote, d, true))).toBe(false);
    for (const h of ["192.168.1.20", "node.example.org", "::1", "localhost"]) expect(hostOk(h), h).toBe(true);
    for (const h of ["", "http://node", "node/x", "user@node", "node:47432", "-node", "a..b", "no de"]) expect(hostOk(h), h).toBe(false);
    expect(checkSetup({ ...remote, remoteHost: "user@node" }, d, true).remoteHost).toBeTruthy();
    expect(checkSetup({ ...remote, remotePort: "" }, d, true).remotePort).toBeTruthy();
    expect(checkSetup({ ...remote, remotePort: "70000" }, d, true).remotePort).toBeTruthy();
    expect(checkSetup({ ...remote, remoteUser: "a:b" }, d, true).remoteUser).toMatch(/:/);
    expect(checkSetup({ ...remote, remotePassword: "" }, d, true).remotePassword).toBeTruthy();
    expect(checkSetup({ ...remote, remotePassword: "a\nb" }, d, true).remotePassword).toMatch(/control/);
    expect(checkSetup({ ...remote, remoteUnderstood: false }, d, true).remoteUnderstood).toBeTruthy();
    expect(checkSetup({ ...remote, remoteAuth: "cookie", remoteCookie: "node.cookie" }, d, true).remoteCookie).toBeTruthy();
    expect(checkSetup({ ...remote, remoteAuth: "cookie", remoteCookie: "~/node.cookie" }, d, true).remoteCookie).toBeUndefined();
    // Peers and pruning are the app's own node's: not checked when it runs none.
    expect(hasErrors(checkSetup({ ...remote, peers: "nonsense", pruned: true, pruneMib: "1" }, d, true))).toBe(false);
  });

  it("keeps a saved password only for the same node and user", () => {
    const saved = { remote: { host: "192.168.1.20", rpc_port: 47432, rpc_user: "alice" }, passwordSaved: true };
    const empty = { ...remote, remotePassword: "" };
    expect(checkSetup(empty, d, true, saved).remotePassword).toBeUndefined();
    expect(checkSetup({ ...empty, remoteHost: "192.168.1.21" }, d, true, saved).remotePassword).toBeTruthy();
    expect(checkSetup({ ...empty, remotePort: "1" }, d, true, saved).remotePassword).toBeTruthy();
    expect(checkSetup({ ...empty, remoteUser: "bob" }, d, true, saved).remotePassword).toBeTruthy();
    expect(checkSetup(empty, d, true, { ...saved, passwordSaved: false }).remotePassword).toBeTruthy();
  });

  it("lets an offline signer be saved when watch-only was ticked in another mode, and sends it without watch-only", () => {
    // The watch-only box is hidden for the offline signer: a box ticked under the saved settings
    // must not block the save with an error the operator cannot clear from that screen.
    const cold = { ...form, mode: "cold" as const, watchOnly: true };
    expect(hasErrors(checkSetup(cold, d, true))).toBe(false);
    expect(choiceFromForm(cold).watch_only).toBe(false);
    expect(hasErrors(checkSetup({ ...form, watchOnly: true }, d, true))).toBe(false);
  });

  it("asks for the remote-node warning again for another node", () => {
    const saved = { host: "127.0.0.1", rpc_port: 47432, rpc_user: "alice" };
    const f = initialForm(
      { network: "devnet", datadir: "/d", prune_mib: 0, mode: "remote", remote: saved, watch_only: false },
      d,
    );
    expect(f.remoteUnderstood).toBe(true);
    // Another host, or another port: unticked, so the form refuses to save until it is read again.
    const moved = updateForm(f, { remoteHost: "203.0.113.5" }, saved);
    expect(moved.remoteUnderstood).toBe(false);
    expect(checkSetup({ ...moved, remotePassword: "pw" }, d, true).remoteUnderstood).toBeTruthy();
    expect(updateForm(f, { remotePort: "1" }, saved).remoteUnderstood).toBe(false);
    // Typing back to the same node keeps what was decided; other changes leave it alone.
    expect(updateForm(f, { remoteHost: " 127.0.0.1" }, saved).remoteUnderstood).toBe(true);
    expect(updateForm(f, { remoteUser: "bob", network: "regtest" }, saved).remoteUnderstood).toBe(true);
    // Ticking it for the new node works; with no saved node, any address needs the tick.
    expect(updateForm(moved, { remoteUnderstood: true }, saved).remoteUnderstood).toBe(true);
    expect(updateForm({ ...remote }, { remoteHost: "10.0.0.9" }, undefined).remoteUnderstood).toBe(false);
  });

  it("calls only a watch-only wallet one that cannot spend", () => {
    expect(watchOnlyWallet(null)).toBe("none");
    expect(watchOnlyWallet({ loaded: false, kind: null })).toBe("none");
    expect(watchOnlyWallet({ loaded: true, kind: "watchonly" })).toBe("watchonly");
    expect(watchOnlyWallet({ loaded: true, kind: "hd" })).toBe("other");
    expect(watchOnlyWallet({ loaded: true, kind: "multisig" })).toBe("other");
    expect(watchOnlyWallet({ loaded: true, kind: null })).toBe("other");
  });

  it("uses Tor only when it is turned on, at an address and not a name", () => {
    expect(form).toMatchObject({ tor: false, torAddress: TOR_ADDRESS });
    expect(choiceFromForm(form).tor).toBeNull();
    // An address typed and then turned off is not checked and not sent.
    expect(checkSetup({ ...form, torAddress: "nonsense" }, d, true).tor).toBeUndefined();
    for (const good of [TOR_ADDRESS, TOR_BROWSER_ADDRESS, "[::1]:9050", "192.168.1.2:9050"]) {
      expect(torAddressOk(good), good).toBe(true);
      expect(checkSetup({ ...form, tor: true, torAddress: ` ${good} ` }, d, true).tor, good).toBeUndefined();
    }
    for (const bad of ["", "127.0.0.1", "127.0.0.1:", "127.0.0.1:0", "127.0.0.1:70000", "localhost:9050", "::1", "0.0.0.0:9050", "[::]:9050", "socks5://127.0.0.1:9050"]) {
      expect(torAddressOk(bad), bad).toBe(false);
      expect(checkSetup({ ...form, tor: true, torAddress: bad }, d, true).tor, bad).toBeTruthy();
    }
    // Every mode sends it: the update check runs in each.
    for (const mode of ["local", "remote", "cold"] as const) expect(choiceFromForm({ ...form, mode, tor: true, torAddress: " 127.0.0.1:9150 " }).tor).toBe("127.0.0.1:9150");
    // The saved address comes back into the form.
    const saved = initialForm({ network: "main", datadir: "/d", prune_mib: 0, tor: { socks: "127.0.0.1:9150", only: false } }, d);
    expect(saved).toMatchObject({ tor: true, torAddress: "127.0.0.1:9150" });
  });

  it("takes an onion peer with Tor on only", () => {
    const onion = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
    for (const peers of [onion, `${onion}:47333`, `${onion} 203.0.113.5:47333`]) {
      expect(checkSetup({ ...form, peers }, d, true).peers, peers).toBeTruthy();
      expect(checkSetup({ ...form, peers, tor: true }, d, true).peers, peers).toBeUndefined();
    }
    for (const bad of ["short.onion", `${onion}:0`, `x${onion}`, "seed.example"]) expect(onionPeerOk(bad), bad).toBe(false);
  });

  it("wants a remote node nearby with Tor on", () => {
    const remote = { ...form, mode: "remote" as const, remotePort: "47432", remoteAuth: "cookie" as const, remoteUnderstood: true };
    for (const near of ["localhost", "127.0.0.1", "::1", "10.0.0.2", "172.16.0.1", "172.31.255.1", "192.168.1.20", "169.254.1.1", "fd12:3456::1", "fe80::1"]) {
      expect(isNearHost(near), near).toBe(true);
      expect(checkSetup({ ...remote, remoteHost: near, tor: true }, d, true).remoteHost, near).toBeUndefined();
    }
    for (const far of ["203.0.113.5", "172.32.0.1", "192.169.1.1", "2001:db8::1", "node.example.org", "mynode"]) {
      expect(isNearHost(far), far).toBe(false);
      expect(checkSetup({ ...remote, remoteHost: far, tor: true }, d, true).remoteHost, far).toBeTruthy();
      expect(checkSetup({ ...remote, remoteHost: far }, d, true).remoteHost, far).toBeUndefined();
    }
  });

  it("calls itself connected through Tor only in that state", () => {
    expect((["checking", "not_found", "found", "connected"] as const).map((s) => torText(s))).toEqual([
      { label: "Looking for Tor", tone: "muted" },
      { label: "Tor not found", tone: "danger" },
      { label: "Tor found", tone: "info" },
      { label: "Connected through Tor", tone: "ok" },
    ]);
  });

  it("sends only what each mode uses", () => {
    expect(choiceFromForm({ ...form, network: "devnet", peers: "127.0.0.1:47433", pruned: true, pruneMib: "4000" })).toEqual({
      network: "devnet",
      datadir: "~/.lataris-desktop",
      mode: "local",
      watch_only: false,
      prune_mib: 4000,
      peers: ["127.0.0.1:47433"],
      accept_incoming: false,
      swap_esplora: null,
      swap_eth_rpc: null,
      tor: null,
    });
    // Accepting incoming connections is for the app's own node only.
    expect(choiceFromForm({ ...form, acceptIncoming: true }).accept_incoming).toBe(true);
    expect(choiceFromForm({ ...form, mode: "cold", acceptIncoming: true }).accept_incoming).toBe(false);
    expect(choiceFromForm({ ...remote, acceptIncoming: true }).accept_incoming).toBe(false);
    const cold = choiceFromForm({ ...form, mode: "cold", watchOnly: true, peers: "10.0.0.1", pruned: true });
    expect(cold).toEqual({ network: "main", datadir: "~/.lataris-desktop", mode: "cold", watch_only: false, prune_mib: 0, peers: [], accept_incoming: false, swap_esplora: null, swap_eth_rpc: null, tor: null });
    expect(choiceFromForm({ ...remote, remoteHost: " 10.0.0.2 " }).remote).toEqual({
      host: "10.0.0.2",
      rpc_port: 47432,
      rpc_user: "alice",
      rpc_password: "pw",
    });
    // A cookie file sends no user or password.
    expect(choiceFromForm({ ...remote, remoteAuth: "cookie", remoteCookie: "/n/.cookie" }).remote).toEqual({
      host: "192.168.1.20",
      rpc_port: 47432,
      cookie_file: "/n/.cookie",
    });
  });

  it("says what a remote node learns, that it could lie, and what the wallet checks", () => {
    const w = remoteWarning().join(" ");
    expect(w).toMatch(/addresses/);
    expect(w).toMatch(/balance/);
    expect(w).toMatch(/lie about the chain/);
    expect(w).toMatch(/checks that the node is on the network/);
    expect(w).toMatch(/does not check proof of work/);
    expect(w).toMatch(/plain HTTP/);
  });

  it("warns of plain HTTP to a node on another computer, and not to one on this computer", () => {
    for (const h of ["192.168.1.20", "10.0.0.2", " 203.0.113.5 ", "node.example.org", "fe80::1", "2001:db8::1"])
      expect(plainHttpOverNetwork(h), h).toBe(true);
    // This computer, an SSH tunnel's local end among them (`RemoteNode::is_loopback` in config.rs).
    for (const h of ["127.0.0.1", " 127.0.0.1 ", "127.8.9.10", "localhost", "LOCALHOST", "::1", "0:0:0:0:0:0:0:1", "::0:1"]) {
      expect(plainHttpOverNetwork(h), h).toBe(false);
      expect(isLoopbackHost(h), h).toBe(true);
    }
    // No valid address typed yet: no node to warn about.
    for (const h of ["", "  ", "user@node", "node:47432"]) expect(plainHttpOverNetwork(h), h).toBe(false);
    for (const h of ["::", "1::", "::2", "128.0.0.1", "127.0.0.256", "localhost.example.org"])
      expect(isLoopbackHost(h), h).toBe(false);
    const text = t("app.the_wallet_reaches_that_node_over");
    for (const w of [/plain HTTP/, /password or cookie/, /addresses/, /pretend to be the node/, /SSH tunnel/, /on this computer/])
      expect(text).toMatch(w);
  });
});

describe("sync time estimate", () => {
  const at = (sec: number, height: number): Sample => ({ atMs: sec * 1000, height });
  const fill = (pts: [number, number][]) => pts.reduce<Sample[]>((acc, [t, h]) => addSample(acc, at(t, h)), []);

  it("keeps a window of samples and starts again when the height goes back", () => {
    let s = fill([
      [0, 10],
      [10, 20],
    ]);
    expect(s).toHaveLength(2);
    s = addSample(s, at(10, 20));
    expect(s).toHaveLength(2);
    s = addSample(s, at(20 + SAMPLE_WINDOW_MS / 1000, 30));
    expect(s.map((x) => x.height)).toEqual([30]);
    expect(addSample(fill([[0, 50]]), at(5, 10))).toEqual([at(5, 10)]);
  });

  it("is a range from the recent rates, and none before there is a rate", () => {
    // 100 blocks a minute throughout, 1,000 to go: 10 minutes; the range is 8 to 13.
    const steady = fill(Array.from({ length: 7 }, (_, i) => [i * 10, 1000 + i * 100 / 6] as [number, number]));
    const e = syncEstimate(steady, 2100);
    expect(e).not.toBeNull();
    if (!e) return;
    expect(Math.round(e.perMinute)).toBe(100);
    expect(e.remaining).toBe(1000);
    expect(e.lowSecs).toBeCloseTo(480, 0);
    expect(e.highSecs).toBeCloseTo(800, 0);
    expect(durationRange(e.lowSecs, e.highSecs)).toBe("8–13 minutes");
    expect(estimateText(e)).toMatch(/^About 8–13 minutes left at the recent rate of 100 blocks a minute\. The rate changes/);

    expect(syncEstimate(steady, 1100)).toBeNull(); // nothing left to sync
    expect(syncEstimate(fill([[0, 1], [MIN_SPAN_MS / 1000 - 1, 50]]), 500)).toBeNull(); // too short a span
    expect(syncEstimate(fill([[0, 1], [60, 1]]), 500)).toBeNull(); // no progress
  });

  it("widens the range when the rate changes, and has no upper end after a stall", () => {
    // Fast, then stopped: the newer half made no progress.
    const stalled = fill([
      [0, 0],
      [30, 600],
      [60, 600],
    ]);
    const e = syncEstimate(stalled, 1200);
    expect(e?.highSecs).toBeNull();
    expect(durationRange(e?.lowSecs ?? 0, null)).toMatch(/^at least /);
    const uneven = syncEstimate(
      fill([
        [0, 0],
        [30, 300],
        [60, 900],
      ]),
      10_000,
    );
    if (!uneven?.highSecs) throw new Error("expected a range");
    expect(uneven.highSecs / uneven.lowSecs).toBeGreaterThan(2);
  });

  it("words the time, and never shows 100 % early", () => {
    expect(durationRange(30, 50)).toBe("about 1 minute");
    expect(durationRange(50 * 60, 3 * 3600)).toBe("50 minutes to 3 hours");
    expect(durationRange(3 * 86_400, 5 * 86_400)).toBe("3–5 days");
    expect(percent(0.9999)).toBe("99.9 %");
    expect(percent(1)).toBe("100.0 %");
  });

  it("follows the node with the app's own node, and the wallet with a remote one", () => {
    const chain = { chain: "devnet", blocks: 10, headers: 50, peers: 1, peer_height: 80, pruned: false };
    expect(syncTarget("local", chain, null)).toEqual({ height: 10, target: 80 });
    expect(syncTarget("remote", null, { synced_height: 5, node_height: 9 })).toEqual({ height: 5, target: 9 });
    expect(syncTarget("remote", null, { synced_height: null, node_height: 9 })).toBeNull();
    expect(syncTarget("cold", chain, null)).toBeNull();
  });
});

describe("backup reminder", () => {
  const now = 1_800_000_000;
  const due = { has_words: true, last_verified: now - 120 * 86_400, days_since: 120, check_due: true, reminder_days: 90 };

  it("shows when ltr-walletd says a check is due", () => {
    expect(backupReminder(due, null, now)).toMatch(/last checked 120 days ago/);
    expect(backupReminder({ ...due, last_verified: null, days_since: null }, null, now)).toMatch(/never been checked/);
    expect(backupReminder({ ...due, check_due: false, days_since: 10 }, null, now)).toBeNull();
    // A watch-only wallet has no words to check.
    expect(backupReminder({ ...due, has_words: false, check_due: false }, null, now)).toBeNull();
    // An older ltr-walletd without getwallethealth, or no wallet yet: no reminder.
    expect(backupReminder(null, null, now)).toBeNull();
  });

  it("stays away for a week after it is put off", () => {
    expect(backupReminder(due, now - 3600, now)).toBeNull();
    expect(backupReminder(due, now - REMINDER_SNOOZE_SECS + 1, now)).toBeNull();
    expect(backupReminder(due, now - REMINDER_SNOOZE_SECS, now)).not.toBeNull();
    // A dismissal "in the future" (the clock was moved) does not hide it.
    expect(backupReminder(due, now + 3600, now)).not.toBeNull();
  });
});

describe("offline signer review", () => {
  const review = {
    network_matches: true,
    txid: "t",
    inputs: [],
    complete: false,
    warnings: [],
    outputs: [
      { address: "a", role: "payment" as const, mine: null },
      { address: "b", role: "change" as const, mine: "change" as const },
    ],
  };

  it("labels each output by the signer's own keys", () => {
    expect(outputVerdict({ address: "a", role: "payment", mine: null }).label).toMatch(/Pays out/);
    expect(outputVerdict({ address: "b", role: "change", mine: "change" }).tone).toBe("ok");
    expect(outputVerdict({ address: "c", role: "payment", mine: "receive" }).label).toMatch(/this wallet/);
    const fake = outputVerdict({ address: "d", role: "change", mine: null });
    expect(fake).toEqual({ label: "Marked as change, but does not pay this wallet", tone: "danger" });
    expect(outputVerdict({ address: "e", role: "payment" }).label).toMatch(/Cannot check/);
  });

  it("lists why not to sign", () => {
    expect(reviewProblems(review)).toEqual([]);
    expect(reviewProblems({ ...review, network_matches: false })).toEqual(["This PSLT is for another network."]);
    expect(reviewProblems({ ...review, warnings: ["fee too high"] })).toEqual(["fee too high"]);
    expect(reviewProblems({ ...review, outputs: [{ address: "a", role: "payment" }] })[0]).toMatch(/no wallet/);
  });
});

const peer = (over: Partial<Peer> = {}): Peer => ({
  class: "ipv4",
  inbound: false,
  connection: "outbound",
  transport: "v2",
  ping_ms: 42,
  height: 10,
  ...over,
});

describe("the peer list", () => {
  it("names the address type, the direction, the encryption and the ping", () => {
    expect(peerClassName("onion")).toBe("Tor");
    expect(peerClassName("ipv6")).toBe("IPv6");
    expect(peerDirection(peer())).toBe("Outgoing");
    expect(peerDirection(peer({ inbound: true, connection: "inbound" }))).toBe("Incoming");
    expect(peerDirection(peer({ connection: "manual" }))).toBe("Outgoing · added by you");
    expect(peerDirection(peer({ connection: "block-relay-only" }))).toBe("Outgoing · blocks only");
    expect(peerTransport("v2")).toBe("Encrypted (v2)");
    expect(peerTransport("v1")).toBe("Not encrypted (v1)");
    expect(peerTransport("unknown")).toBe("Not known");
    expect(pingText(42)).toBe("42 ms");
    expect(pingText(null)).toBe("—");
  });

  it("counts the two directions", () => {
    expect(peerCounts([])).toEqual({ incoming: 0, outgoing: 0 });
    expect(peerCounts([peer(), peer({ inbound: true }), peer({ inbound: true })])).toEqual({ incoming: 2, outgoing: 1 });
  });
});

describe("accepting incoming connections", () => {
  it("gives the port the app listens on and the steps to forward it", () => {
    expect(p2pPort("devnet")).toBe(47_473);
    expect(p2pPort("main")).toBe(47_373);
    expect(p2pPort("regtest")).toBe(47_573);
    const steps = forwardingSteps(47_473);
    expect(steps).toHaveLength(5);
    expect(steps.join(" ")).toContain("TCP port 47473");
    expect(steps.join(" ")).not.toMatch(/\{\w+\}/);
  });
});

describe("test coins, mining and payments", () => {
  it("offers the faucet on Testnet only, and an explorer on main and Testnet", () => {
    expect(testnetServices("devnet")).toBe(true);
    expect(testnetServices("main")).toBe(false);
    expect(testnetServices("regtest")).toBe(false);
    expect(testnetServices(undefined)).toBe(false);
    expect(explorerOffered("main")).toBe(true);
    expect(explorerOffered("devnet")).toBe(true);
    expect(explorerOffered("regtest")).toBe(false);
    expect(explorerOffered(undefined)).toBe(false);
  });

  it("says where a payment stands", () => {
    expect(standingText({ standing: "pending", confirmations: 0 })).toBe("Waiting for a block");
    expect(standingText({ standing: "confirmed", confirmations: 1 })).toBe("Confirmed");
    expect(standingText({ standing: "confirmed", confirmations: 12 })).toBe("12 confirmations");
  });

  it("says what mining does", () => {
    expect(miningText({ state: "off" })).toBe("Off");
    expect(miningText({ state: "running" })).toBe("Mining");
    expect(miningText({ state: "paused_on_battery" })).toBe("Paused on battery power");
    expect(MINE_SHARES[0]).toBe(25);
  });
});

describe("what the mining card says", () => {
  const mining = (over: Partial<Mining> = {}): Mining => ({
    offered: true,
    state: "running",
    threads: 2,
    note: null,
    hashrate: null,
    found: [],
    height: null,
    network_hashrate: null,
    block_hashes: null,
    launch: null,
    block_seconds: 60,
    maturity: 1000,
    miner_file: "ready",
    refused: null,
    ...over,
  });
  // The language's own digit groups (a thin space in English): compared with plain spaces.
  const plain = (s: string | null) => s?.replace(/\s/g, " ") ?? null;
  const launch = { last_free_height: 4320, first_paid_height: 4321, blocks_left: 320, seconds_left: 321 * 60 };

  it("writes a hash rate in the unit that keeps it short", () => {
    expect(hashrateText(0)).toBe("0\u00a0H/s");
    expect(hashrateText(263)).toBe("263\u00a0H/s");
    expect(hashrateText(999)).toBe("999\u00a0H/s");
    expect(hashrateText(1250)).toBe("1.25\u00a0kH/s");
    expect(hashrateText(4_500_000)).toBe("4.50\u00a0MH/s");
    expect(hashrateText(2_000_000_000)).toBe("2.00\u00a0GH/s");
    // 999,999 H/s is 1.00 MH/s, not 1000.00 kH/s.
    expect(hashrateText(999_999)).toBe("1.00\u00a0MH/s");
  });

  it("estimates the time to a block from the hashes a block takes and the miner's rate", () => {
    // A network of 100,000 H/s with blocks a minute apart: 6,000,000 hashes a block. A miner with 1 % of it: 100 minutes.
    expect(expectedBlockSeconds({ hashrate: 1000, block_hashes: 6_000_000 })).toBe(6000);
    expect(expectedBlockText(3000)).toBe("about 50 minutes");
    expect(expectedBlockText(6000)).toBe("about 2 hours");
    expect(expectedBlockText(3 * 3600)).toBe("about 3 hours");
    expect(expectedBlockText(5 * 86_400)).toBe("about 5 days");
    // Unknown or zero: no line.
    expect(expectedBlockSeconds({ hashrate: null, block_hashes: 6_000_000 })).toBeNull();
    expect(expectedBlockSeconds({ hashrate: 1000, block_hashes: null })).toBeNull();
    expect(expectedBlockSeconds({ hashrate: 0, block_hashes: 6_000_000 })).toBeNull();
    expect(expectedBlockSeconds({ hashrate: 1000, block_hashes: 0 })).toBeNull();
  });

  it("says that the first blocks pay no reward, until the next block pays one", () => {
    expect(plain(launchNotice(mining({ launch, height: 4000 })))).toBe("Blocks up to 4 320 pay no reward. Rewards start at block 4 321, in about 5 hours.");
    expect(plain(launchNotice(mining({ launch: { ...launch, blocks_left: 4320, seconds_left: 4321 * 60 }, height: 0 })))).toContain("in about 3 days.");
    expect(plain(launchNotice(mining({ launch: { ...launch, blocks_left: 1, seconds_left: 120 }, height: 4319 })))).toBe("Blocks up to 4 320 pay no reward. Rewards start at block 4 321, in about 2 minutes.");
    // At 4,320 the next block is the first that pays.
    expect(launchNotice(mining({ launch, height: 4320 }))).toBeNull();
    expect(launchNotice(mining({ launch, height: 9000 }))).toBeNull();
    // The height is not known, or the network has no such period: no notice.
    expect(launchNotice(mining({ launch, height: null }))).toBeNull();
    expect(launchNotice(mining({ launch: null, height: 5 }))).toBeNull();
  });

  it("says when a reward can be spent", () => {
    expect(plain(maturityText(mining({ maturity: 1000 })))).toBe("A block’s reward can be spent 1 000 blocks after it.");
    expect(maturityText(mining({ maturity: 100 }))).toBe("A block’s reward can be spent 100 blocks after it.");
    expect(maturityText(mining({ maturity: 1 }))).toBe("A block’s reward can be spent 1 block after it.");
    expect(maturityText(mining({ maturity: 0 }))).toBeNull();
  });
});

const update = (over: Partial<UpdateView> = {}): UpdateView => ({
  keys_built_in: true,
  enabled: true,
  available: null,
  corrected: false,
  download_url: "https://lataris.com/download",
  checked_at: null,
  error: null,
  checking: false,
  ...over,
});

describe("the update notice", () => {
  it("puts a newer version before everything else", () => {
    expect(updateLine(update({ available: "0.2.0", error: "x", enabled: false }))).toEqual({ kind: "available", version: "0.2.0", corrected: false });
  });

  it("names a corrected build of the running version as such", () => {
    expect(updateLine(update({ available: "0.1.1", corrected: true }))).toEqual({ kind: "available", version: "0.1.1", corrected: true });
    expect(availableText("0.1.1", true)).toBe("A corrected build of your version, 0.1.1, is available");
    expect(availableText("0.2.0", false)).toBe("Version 0.2.0 is available");
  });

  it("says why there is no answer", () => {
    expect(updateLine(update({ keys_built_in: false, enabled: false }))).toEqual({ kind: "no_keys" });
    expect(updateLine(update({ enabled: false }))).toEqual({ kind: "off" });
    expect(updateLine(update({ error: "no network", checked_at: 5 }))).toEqual({ kind: "error", error: "no network" });
    expect(updateLine(update({ checked_at: 5 }))).toEqual({ kind: "current", checkedAt: 5 });
    expect(updateLine(update())).toEqual({ kind: "never" });
  });
});

describe("a payment link that was not opened", () => {
  it("has a sentence for every reason", () => {
    for (const p of ["not_a_link", "too_long", "bad_address", "wrong_network", "bad_amount", "bad_text", "bad_parameter"] as const) {
      expect(linkProblemText(p).length).toBeGreaterThan(10);
    }
  });
});

describe("the texts the app shows for the system", () => {
  it("come from the catalogue, with their placeholders left for the app to fill", () => {
    const n = nativeText();
    expect(n.tray_quit).toBe("Quit");
    expect(n.payment_received).toContain("{amount}");
    expect(n.payment_confirmed).toContain("{amount}");
    expect(n.payments_several).toContain("{count}");
    expect(n.error_log).toContain("{path}");
    expect(Object.keys(n).sort()).toEqual([
      "app_stopped",
      "decimal_mark",
      "dialog_save_diagnostics",
      "dialog_text_files",
      "error_log",
      "file_not_saved",
      "link_keep",
      "link_open",
      "link_replace_send",
      "notify_title",
      "payment_confirmed",
      "payment_received",
      "payments_several",
      "start_failed",
      "tray_quit",
      "tray_show",
      "tray_tooltip",
      "tray_wallet",
      "wallet_window",
      "webview_stuck",
    ]);
  });
});


describe("the Ethereum servers for swaps", () => {
  const sepolia = ["https://ethereum-sepolia-rpc.publicnode.com", "https://sepolia.gateway.tenderly.co", "https://1rpc.io/sepolia"];

  it("start from the Sepolia pair on Testnet, none on regtest, and follow the Bitcoin field's rules", () => {
    expect(defaultSwapEthServers("devnet", d)).toEqual(sepolia);
    expect(defaultSwapEthServers("regtest", d)).toEqual([]);
    expect(defaultSwapEthServers("main", d)).toEqual(d.swap_eth_rpc_main);
    expect(swapEthServersText(initialForm(null, d), d)).toBe(d.swap_eth_rpc_main.join(" "));
    expect(choiceFromForm(form).swap_eth_rpc).toBeNull();
    const off = updateForm(form, { swapEthRpc: "" }, undefined);
    expect(choiceFromForm(off).swap_eth_rpc).toEqual([]);
    expect(hasErrors(checkSetup(off, d, true))).toBe(false);
    const one = updateForm(form, { swapEthRpc: "https://a.example" }, undefined);
    expect(checkSetup(one, d, true).swapEth).toBeTruthy();
    const plain = updateForm(form, { swapEthRpc: "http://a.example https://b.example" }, undefined);
    expect(checkSetup(plain, d, true).swapEth).toBeTruthy();
    expect(updateForm(one, { network: "regtest" }, undefined).swapEthRpc).toBeNull();
  });
});

describe("the Bitcoin servers for swaps", () => {
  const signet = ["https://mempool.space/signet/api", "https://blockstream.info/signet/api"];

  it("start from the network's defaults: the main-network pair on main, the signet pair on Testnet, none on regtest", () => {
    expect(defaultSwapServers("devnet", d)).toEqual(signet);
    expect(defaultSwapServers("regtest", d)).toEqual([]);
    expect(defaultSwapServers("main", d)).toEqual(["https://mempool.space/api", "https://blockstream.info/api", "https://mempool.emzy.de/api"]);
    expect(initialForm(null, d).swapEsplora).toBeNull();
    expect(swapServersText(initialForm(null, d), d)).toBe(d.swap_esplora_main.join(" "));
    expect(swapServersText({ network: "devnet", swapEsplora: null }, d)).toBe(signet.join(" "));
    expect(swapServersText({ network: "regtest", swapEsplora: null }, d)).toBe("");
    expect(hasErrors(checkSetup(form, d, true))).toBe(false);
  });

  it("show a saved choice instead of the defaults, and send it back as it is", () => {
    const saved = initialForm({ network: "devnet", datadir: "/data/ltr", prune_mib: 0, swap_esplora: ["https://a.example", "https://b.example"] }, d);
    expect(swapServersText(saved, d)).toBe("https://a.example https://b.example");
    expect(choiceFromForm(saved).swap_esplora).toEqual(["https://a.example", "https://b.example"]);
    // Defaults are sent as null, so the saved file follows them.
    expect(choiceFromForm(form).swap_esplora).toBeNull();
    // Typing an empty list turns swaps off: an empty list, not the defaults.
    const off = updateForm(saved, { swapEsplora: "" }, undefined);
    expect(swapServersText(off, d)).toBe("");
    expect(choiceFromForm(off).swap_esplora).toEqual([]);
    expect(hasErrors(checkSetup(off, d, true))).toBe(false);
    // Restore defaults: back to null, whatever was typed.
    expect(choiceFromForm(updateForm(off, { swapEsplora: null }, undefined)).swap_esplora).toBeNull();
    // Another network starts from its own defaults.
    expect(updateForm(saved, { network: "regtest" }, undefined).swapEsplora).toBeNull();
    // The offline signer keeps what was saved.
    expect(choiceFromForm({ ...saved, mode: "cold" }).swap_esplora).toEqual(["https://a.example", "https://b.example"]);
  });

  it("need two to eight distinct https addresses, or none", () => {
    const check = (swapEsplora: string) => checkSetup({ ...form, swapEsplora }, d, true).swap;
    expect(check("https://a.example https://b.example")).toBeUndefined();
    expect(check("https://a.example,https://b.example/api")).toBeUndefined();
    expect(check("http://127.0.0.1:3002 http://localhost:3003/api")).toBeUndefined();
    expect(check("")).toBeUndefined();
    expect(check("https://a.example")).toMatch(/2 to 8/);
    expect(check("https://a.example https://a.example")).toMatch(/2 to 8/);
    expect(check(Array.from({ length: 9 }, (_, i) => `https://s${i}.example`).join(" "))).toMatch(/2 to 8/);
    expect(check("https://a.example http://esplora.example")).toMatch(/http:\/\/esplora\.example/);
    expect(check("https://a.example ftp://b.example")).toMatch(/ftp:\/\/b\.example/);
    expect(check("https://a.example http://127.0.0.1.evil.example")).toMatch(/evil/);
    expect(check("https:// https://b.example")).toBeTruthy();
    // The offline signer reads no Bitcoin, so its form is not held to it.
    expect(checkSetup({ ...form, mode: "cold", swapEsplora: "nonsense" }, d, true).swap).toBeUndefined();
    // The remote mode runs the wallet service, so it is.
    expect(checkSetup(
        { ...form, mode: "remote", remoteHost: "10.0.0.2", remotePort: "47432", remoteUser: "alice", remotePassword: "pw", remoteUnderstood: true, swapEsplora: "nonsense" },
        d,
        true,
      ).swap).toBeTruthy();
  });
});
