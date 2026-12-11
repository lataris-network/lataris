import { type ChildProcess, spawn } from "node:child_process";
import { existsSync, mkdtempSync, openSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { explorerCaughtUp, freePort, mine, pay, REPO, rpc, STATE_FILE, type State, waitFor } from "./harness";

function start(bin: string, args: string[], log: string): ChildProcess {
  const out = openSync(log, "a");
  const child = spawn(path.join(REPO, "target", "debug", bin), args, { stdio: ["ignore", out, out] });
  child.unref();
  return child;
}

export default async function setup() {
  const bins = ["latarisd", "ltr-walletd", "ltr-explorer"].map((b) => path.join(REPO, "target", "debug", b));
  const missing = bins.filter((b) => !existsSync(b));
  if (missing.length > 0) {
    throw new Error(
      `missing ${missing.join(", ")}: run scripts/heavy.sh cargo build -p latarisd -p ltr-walletd -p ltr-explorer`,
    );
  }
  const dist = path.join(REPO, "apps", "explorer-web", "dist");
  if (!existsSync(path.join(dist, "index.html"))) {
    throw new Error("the explorer web app is not built: run pnpm --filter @ltr/explorer-web build");
  }
  const dir = mkdtempSync(path.join(tmpdir(), "ltr-explorer-e2e-"));
  const [rpcPort, p2pPort, walletPort, explorerPort] = await Promise.all([freePort(), freePort(), freePort(), freePort()]);
  const nodeUrl = `http://127.0.0.1:${rpcPort}/`;
  const pids: number[] = [];

  const node = start(
    "latarisd",
    ["--network", "regtest", "--datadir", dir, "--rpcport", String(rpcPort), "--p2pport", String(p2pPort), "--nolisten"],
    path.join(dir, "node.log"),
  );
  pids.push(node.pid ?? 0);
  const s: State = {
    dir,
    pids,
    node: { url: nodeUrl, cookie: path.join(dir, "regtest", ".cookie") },
    wallet: { url: `http://127.0.0.1:${walletPort}/`, cookie: path.join(dir, "regtest", "wallet", ".cookie"), password: "e2e wallet password" },
    explorer: `http://127.0.0.1:${explorerPort}`,
    miner: "",
    recipient: "",
    payment: { txid: "", height: 0, amount: "12.5" },
  };
  writeFileSync(STATE_FILE, JSON.stringify(s, null, 2));
  await waitFor("latarisd", 30_000, async () => (await rpc<number>(s.node, "getblockcount")) >= 0 || undefined);

  const wallet = start(
    "ltr-walletd",
    ["--network", "regtest", "--datadir", dir, "--rpcport", String(walletPort), "--node-url", nodeUrl, "--poll-ms", "200"],
    path.join(dir, "walletd.log"),
  );
  pids.push(wallet.pid ?? 0);
  const explorer = start(
    "ltr-explorer",
    ["--network", "regtest", "--datadir", dir, "--port", String(explorerPort), "--web-dir", dist, "--node-url", nodeUrl, "--poll-ms", "200", "--operator", "the e2e test", "--node-utxo-check-secs", "1", "--wallet-api"],
    path.join(dir, "explorer.log"),
  );
  pids.push(explorer.pid ?? 0);
  writeFileSync(STATE_FILE, JSON.stringify(s, null, 2));

  await waitFor("ltr-walletd", 30_000, async () => (await rpc(s.wallet, "getwalletinfo")) ?? undefined);
  await rpc(s.wallet, "createwallet", { password: s.wallet.password });
  await rpc(s.wallet, "unlock", { password: s.wallet.password, timeout: 3600 });
  s.miner = await rpc<string>(s.wallet, "getnewaddress", { label: "miner" });
  s.recipient = await rpc<string>(s.wallet, "getnewaddress", { label: "recipient" });
  const height = await mine(s, 101);
  await waitFor("the wallet to sync", 30_000, async () => {
    const info = await rpc<{ synced_height: number | null }>(s.wallet, "getwalletinfo");
    return info.synced_height === height ? true : undefined;
  });
  s.payment.txid = await pay(s, s.recipient, s.payment.amount);
  s.payment.height = await mine(s, 1);
  await explorerCaughtUp(s);
  writeFileSync(STATE_FILE, JSON.stringify(s, null, 2));
}
