import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, openSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { freePort, REPO, rpc, STATE_FILE, type State, waitFor, type WalletService } from "./harness";

function start(s: { pids: number[] }, bin: string, args: string[], log: string) {
  const out = openSync(log, "a");
  const child = spawn(path.join(REPO, "target", "debug", bin), args, { stdio: ["ignore", out, out] });
  child.unref();
  s.pids.push(child.pid ?? 0);
}

export default async function setup() {
  const missing = ["latarisd", "ltr-walletd"]
    .map((b) => path.join(REPO, "target", "debug", b))
    .filter((b) => !existsSync(b));
  if (missing.length) throw new Error(`missing ${missing.join(", ")}: run scripts/heavy.sh cargo build -p latarisd -p ltr-walletd`);
  const dist = path.join(REPO, "apps", "wallet-web", "dist");
  if (!existsSync(path.join(dist, "index.html"))) throw new Error("build the web wallet first: pnpm --filter @ltr/wallet-web build");

  const dir = mkdtempSync(path.join(tmpdir(), "ltr-wallet-e2e-"));
  const ports = await Promise.all(Array.from({ length: 11 }, () => freePort()));
  const [rpcPort = 0, p2pPort = 0, a = 0, b = 0, c = 0, d = 0, e = 0] = ports;
  const cosigners = ports.slice(7, 10);
  const nodeUrl = `http://127.0.0.1:${rpcPort}/`;
  const service = (name: string, port: number): WalletService => ({
    url: `http://127.0.0.1:${port}/`,
    origin: `http://127.0.0.1:${port}`,
    dir: path.join(dir, name),
    cookie: path.join(dir, name, ".cookie"),
  });
  const s: State = {
    dir,
    pids: [],
    node: { url: nodeUrl, cookie: path.join(dir, "regtest", ".cookie") },
    alice: service("alice", a),
    bob: { ...service("bob", b), address: "" },
    carol: service("carol", c),
    dave: service("dave", d),
    erin: service("erin", e),
    shared: cosigners.map((port, i) => service(`cosigner-${i + 1}`, port)),
    spare: service("spare", ports[10] ?? 0),
  };
  const save = () => writeFileSync(STATE_FILE, JSON.stringify(s, null, 2));

  start(s, "latarisd", ["--network", "regtest", "--datadir", dir, "--rpcport", String(rpcPort), "--p2pport", String(p2pPort), "--nolisten"], path.join(dir, "node.log"));
  save();
  await waitFor("latarisd", 30_000, async () => ((await rpc<number>(s.node, "getblockcount")) >= 0 ? true : undefined));
  const services: (readonly [string, WalletService, boolean])[] = [
    ["alice", s.alice, true],
    ["bob", s.bob, false],
    ["carol", s.carol, true],
    ["dave", s.dave, true],
    ["erin", s.erin, true],
    ...s.shared.map((w, i) => [`cosigner-${i + 1}`, w, true] as const),
    ["spare", s.spare, true],
  ];
  for (const [name, w, web] of services) {
    const port = new URL(w.url).port;
    const args = ["--network", "regtest", "--datadir", dir, "--walletdir", w.dir, "--rpcport", port, "--node-url", nodeUrl, "--poll-ms", "200"];
    if (web) args.push("--web-dir", dist);
    start(s, "ltr-walletd", args, path.join(dir, `${name}.log`));
  }
  save();
  for (const w of [s.alice, s.bob, s.carol, s.dave, s.erin, ...s.shared, s.spare]) {
    await waitFor(`ltr-walletd at ${w.url}`, 30_000, async () => (await rpc(w, "getwalletinfo")) ?? undefined);
  }
  await rpc(s.bob, "createwallet", { password: "bob wallet password" });
  s.bob.address = await rpc<string>(s.bob, "getnewaddress", []);
  save();
}
