import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, openSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { CUSTOMER_PASSWORD, freePort, LOCKED_TOKEN, mine, REPO, rpc, STATE_FILE, type State, waitFor, wallet } from "./harness";

function start(s: { pids: number[] }, cmd: string, args: string[], log: string, env: Record<string, string> = {}) {
  const out = openSync(log, "a");
  const child = spawn(cmd, args, { stdio: ["ignore", out, out], env: { ...process.env, ...env } });
  child.unref();
  s.pids.push(child.pid ?? 0);
}

export default async function setup() {
  const missing = ["latarisd", "ltr-walletd"]
    .map((b) => path.join(REPO, "target", "debug", b))
    .filter((b) => !existsSync(b));
  if (missing.length) throw new Error(`missing ${missing.join(", ")}: run scripts/heavy.sh cargo build -p latarisd -p ltr-walletd`);
  const app = path.join(REPO, "apps", "pos");
  for (const f of ["dist/index.html", "server/dist/main.js"]) {
    if (!existsSync(path.join(app, f))) throw new Error(`build the point of sale first: pnpm --filter '@ltr/pos...' build (${f} is missing)`);
  }

  const dir = mkdtempSync(path.join(tmpdir(), "ltr-pos-e2e-"));
  const [rpcPort, p2pPort, shopPort, customerPort, posPort, quickPort, lockedPort] = await Promise.all([
    freePort(),
    freePort(),
    freePort(),
    freePort(),
    freePort(),
    freePort(),
    freePort(),
  ]);
  const nodeUrl = `http://127.0.0.1:${rpcPort}/`;
  const service = (name: string, port: number) => ({
    url: `http://127.0.0.1:${port}/`,
    cookie: path.join(dir, name, ".cookie"),
  });
  const s: State = {
    dir,
    pids: [],
    node: { url: nodeUrl, cookie: path.join(dir, "regtest", ".cookie") },
    shop: service("shop", shopPort),
    customer: { ...service("customer", customerPort), address: "" },
    pos: `http://127.0.0.1:${posPort}`,
    quick: `http://127.0.0.1:${quickPort}`,
    locked: `http://127.0.0.1:${lockedPort}`,
  };
  const save = () => writeFileSync(STATE_FILE, JSON.stringify(s, null, 2));
  const bin = (b: string) => path.join(REPO, "target", "debug", b);

  start(s, bin("latarisd"), ["--network", "regtest", "--datadir", dir, "--rpcport", String(rpcPort), "--p2pport", String(p2pPort), "--nolisten"], path.join(dir, "node.log"));
  save();
  await waitFor("latarisd", 30_000, async () => ((await rpc(s.node).call("getblockcount")) !== null ? true : undefined));
  for (const [name, w] of [["shop", s.shop], ["customer", s.customer]] as const) {
    const port = new URL(w.url).port;
    start(
      s,
      bin("ltr-walletd"),
      ["--network", "regtest", "--datadir", dir, "--walletdir", path.join(dir, name), "--rpcport", port, "--node-url", nodeUrl, "--poll-ms", "200"],
      path.join(dir, `${name}.log`),
    );
  }
  save();
  for (const w of [s.shop, s.customer]) {
    await waitFor(`ltr-walletd at ${w.url}`, 30_000, async () => (await wallet(w).getWalletInfo()) ?? undefined);
  }
  await rpc(s.shop).call("createwallet", { password: "shop wallet password" });
  await rpc(s.customer).call("createwallet", { password: CUSTOMER_PASSWORD });
  s.customer.address = await wallet(s.customer).getNewAddress();
  save();
  // Coinbase outputs mature after 100 blocks on regtest.
  await mine(s, 101, s.customer.address);
  await waitFor("the customer's first spendable coins", 30_000, async () =>
    (await wallet(s.customer).getBalances()).confirmed > 0n ? true : undefined,
  );

  const server = path.join(app, "server", "dist", "main.js");
  const servers = [
    [posPort, "900", "pos.log", {}],
    [quickPort, "4", "quick.log", {}],
    [lockedPort, "900", "locked.log", { LTR_POS_ACCESS_TOKEN: LOCKED_TOKEN }],
  ] as const;
  for (const [port, expiry, log, env] of servers) {
    start(
      s,
      process.execPath,
      [server, "--network", "regtest", "--port", String(port), "--wallet-url", s.shop.url, "--wallet-cookie", s.shop.cookie, "--invoice-expiry", expiry],
      path.join(dir, log),
      env,
    );
  }
  save();
  for (const u of [s.pos, s.quick, s.locked]) {
    await waitFor(`the POS server at ${u}`, 15_000, async () => ((await fetch(`${u}/`)).ok ? true : undefined));
  }
}
