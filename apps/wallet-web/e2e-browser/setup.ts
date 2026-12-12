// The browser wallet's regtest stack, started once for the run:
//   latarisd (regtest) with two role users (`explorer`: read, `broadcast`: wallet)
//   ltr-walletd, the node's wallet: it mines, then pays the browser wallets' addresses
//   ltr-explorer --wallet-api --wallet-node-cookie, behind
//   server.mjs: dist-browser with wallet.caddy's headers, /api/wallet/v1/* and /api/region proxied.
// Build dist-browser first, with the regtest core:
//   LTR_WALLET_TEST_CORE=1 LTR_WALLET_WASM_DIR=../../target/wallet-wasm-test/pkg VITE_WALLET_BACKEND=browser pnpm build
// Only these PIDs are ever stopped (teardown.ts).

import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { freePort, mine, REPO, rpc, STATE_FILE, type State, waitFor } from "./harness";

const BIN = (name: string) => path.join(REPO, "target", "debug", name);

function start(s: { pids: number[] }, command: string, args: string[], log: string) {
  const out = openSync(log, "a");
  const child = spawn(command, args, { stdio: ["ignore", out, out] });
  child.unref();
  s.pids.push(child.pid ?? 0);
}

/** `lataris-cli rpcauth <name> <role>`: the password and the `--rpcauth` option. */
function rpcUser(name: string, role: string): { password: string; option: string } {
  const lines = execFileSync(BIN("lataris-cli"), ["rpcauth", name, role], { encoding: "utf8" }).split("\n");
  const at = lines.findIndex((l) => l.startsWith("# Password"));
  const option = lines.find((l) => l.startsWith("--rpcauth="));
  const password = lines[at + 1];
  if (at < 0 || !option || !password) throw new Error("lataris-cli rpcauth: unexpected output");
  return { password: password.trim(), option };
}

export default async function setup() {
  const missing = ["latarisd", "ltr-walletd", "ltr-explorer", "lataris-cli"].map(BIN).filter((b) => !existsSync(b));
  if (missing.length) {
    throw new Error(`missing ${missing.join(", ")}: scripts/heavy.sh cargo build -p latarisd -p ltr-walletd -p ltr-explorer`);
  }
  const dist = path.join(REPO, "apps", "wallet-web", "dist-browser");
  if (!existsSync(path.join(dist, "index.html"))) {
    throw new Error("build the browser wallet first: LTR_WALLET_TEST_CORE=1 LTR_WALLET_WASM_DIR=../../target/wallet-wasm-test/pkg VITE_WALLET_BACKEND=browser pnpm build");
  }
  // The regtest core exports `ltr_test_net_build`; the release (devnet) core must not (and refuses regtest).
  const cores = readdirSync(path.join(dist, "vault")).filter((f) => f.endsWith(".wasm"));
  if (!cores.length || !cores.some((f) => readFileSync(path.join(dist, "vault", f)).includes("ltr_test_net_build"))) {
    throw new Error("dist-browser holds the release core: rebuild it with LTR_WALLET_TEST_CORE=1 LTR_WALLET_WASM_DIR=../../target/wallet-wasm-test/pkg");
  }

  const dir = mkdtempSync(path.join(tmpdir(), "ltr-browser-e2e-"));
  const [rpcPort, p2pPort, walletPort, explorerPort, sitePort, ctlPort] = await Promise.all(Array.from({ length: 6 }, () => freePort()));
  if ([rpcPort, p2pPort, walletPort, explorerPort, sitePort, ctlPort].some((p) => !p)) throw new Error("no free port");
  const nodeUrl = `http://127.0.0.1:${rpcPort}/`;
  const nodeCookie = path.join(dir, "regtest", ".cookie");
  const walletDir = path.join(dir, "funder");

  // Two node credentials of limited roles: the explorer reads; the wallet service broadcasts.
  const reader = rpcUser("explorer", "read");
  const broadcaster = rpcUser("broadcast", "wallet");
  const readerCookie = path.join(dir, "explorer.cookie");
  const broadcastCookie = path.join(dir, "broadcast.cookie");
  writeFileSync(readerCookie, `explorer:${reader.password}`, { mode: 0o600 });
  writeFileSync(broadcastCookie, `broadcast:${broadcaster.password}`, { mode: 0o600 });

  const s: State = {
    dir,
    pids: [],
    node: { url: nodeUrl, cookie: nodeCookie },
    funder: { url: `http://127.0.0.1:${walletPort}/`, cookie: path.join(walletDir, ".cookie"), password: "funder wallet password" },
    explorer: `http://127.0.0.1:${explorerPort}`,
    origin: `http://127.0.0.1:${sitePort}`,
    ctl: `http://127.0.0.1:${ctlPort}`,
    recipient: "",
    miner: "",
  };
  const save = () => writeFileSync(STATE_FILE, JSON.stringify(s, null, 2));

  start(
    s,
    BIN("latarisd"),
    ["--network", "regtest", "--datadir", dir, "--rpcport", String(rpcPort), "--p2pport", String(p2pPort), "--nolisten", reader.option, broadcaster.option],
    path.join(dir, "node.log"),
  );
  save();
  await waitFor("latarisd", 60_000, async () => ((await rpc<number>(s.node, "getblockcount")) >= 0 ? true : undefined));

  start(
    s,
    BIN("ltr-walletd"),
    ["--network", "regtest", "--datadir", dir, "--walletdir", walletDir, "--rpcport", String(walletPort), "--node-url", nodeUrl, "--poll-ms", "200"],
    path.join(dir, "funder.log"),
  );
  save();
  await waitFor("the funder's wallet service", 60_000, async () => (await rpc(s.funder, "getwalletinfo")) ?? undefined);
  await rpc(s.funder, "createwallet", { password: s.funder.password });
  s.miner = await rpc<string>(s.funder, "getnewaddress", []);
  s.recipient = await rpc<string>(s.funder, "getnewaddress", []);
  save();
  // Past coinbase maturity: the first rewards are spendable.
  await mine(s, 110);
  await waitFor("the funder's balance", 60_000, async () => {
    const b = await rpc<{ confirmed_units: number }>(s.funder, "getbalances");
    return b.confirmed_units > 0 ? true : undefined;
  });

  // One run restores and imports several times from one address; the service's per-visitor budget (20,000 keys
  // per 10 minutes, a restore asks about 10,000) is lifted where the explorer has the flag.
  const budgetFlag = execFileSync(BIN("ltr-explorer"), ["--help"], { encoding: "utf8" }).includes("--wallet-key-budget")
    ? ["--wallet-key-budget", "1000000"]
    : [];
  const exDir = path.join(dir, "explorer");
  mkdirSync(exDir, { recursive: true });
  start(
    s,
    BIN("ltr-explorer"),
    [
      "--network", "regtest",
      "--datadir", exDir,
      "--port", String(explorerPort),
      "--node-url", nodeUrl,
      "--node-cookie", readerCookie,
      "--poll-ms", "200",
      "--wallet-api",
      "--wallet-node-cookie", broadcastCookie,
      // The site's server names the visitor in X-Forwarded-For, as Caddy does.
      "--real-ip-header", "X-Forwarded-For",
      "--max-connections-per-address", "0",
      ...budgetFlag,
    ],
    path.join(dir, "explorer.log"),
  );
  save();
  await waitFor("the explorer", 60_000, async () => {
    const r = await fetch(`${s.explorer}/api/health`).catch(() => null);
    return r?.ok ? true : undefined;
  });

  start(
    s,
    process.execPath,
    [path.join(REPO, "apps", "wallet-web", "e2e-browser", "server.mjs"), String(sitePort), dist, String(explorerPort), String(ctlPort)],
    path.join(dir, "site.log"),
  );
  save();
  await waitFor("the wallet site", 30_000, async () => {
    const r = await fetch(`${s.origin}/`).catch(() => null);
    return r?.ok ? true : undefined;
  });
  // The wallet service answers through the site, and the tip is the regtest chain.
  await waitFor("the wallet service through the site", 60_000, async () => {
    const r = await fetch(`${s.origin}/api/wallet/v1/tip`).catch(() => null);
    return r?.ok ? true : undefined;
  });
}
