#!/usr/bin/env python3
"""Devnet helper (standard library only; run with `python3 -I`).

  devnet.py ensure-wallet --name alice --dir DEVNET_DIR --port 47434   used by up.sh
  devnet.py mining-address --dir DEVNET_DIR --port 47434               used by up.sh
  devnet.py check [--amount 12.5] [--report FILE]                       the full success check

The check, on a devnet started by up.sh:
  1. every process runs, each node has peers and all agree on the tip;
  2. waits until alice has spendable coins (coinbase maturity: 100 blocks);
  3. pays bob from alice's *web wallet* in a real browser (Playwright, apps/wallet-web/e2e-devnet);
  4. the explorer shows the payment, then it confirms on all three nodes, in both wallets;
  5. a reorganisation: node 3 (the miner's) invalidates the payment's block, the miner builds a
     longer branch, nodes 1 and 2 reorganise onto it over P2P; the payment confirms again in a
     different block everywhere, and nobody is banned;
  6. kill -9 of node 2 (the explorer's node), restart with the same command line: it catches up,
     agrees on the tip and on the payment's output, and the explorer recovers.
"""

import argparse
import base64
import json
import os
import secrets
import signal
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COIN = 100_000_000


def rpc_port(i):
    return 47422 + 10 * i


ALICE_PORT, BOB_PORT, EXPLORER_PORT = 47434, 47454, 47435


class RpcError(Exception):
    def __init__(self, code, message):
        super().__init__(f"{code}: {message}")
        self.code = code


class Rpc:
    """JSON-RPC with cookie auth; the cookie is re-read on every call (it changes on restart)."""

    def __init__(self, url, cookie):
        self.url, self.cookie = url, Path(cookie)

    def __call__(self, method, *params):
        auth = "Basic " + base64.b64encode(self.cookie.read_bytes().strip()).decode()
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": list(params)}).encode()
        req = urllib.request.Request(self.url, body, {"Authorization": auth, "Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                reply = json.load(r)
        except urllib.error.HTTPError as e:
            reply = json.loads(e.read() or b"{}")
            if "error" not in reply:
                raise
        if reply.get("error"):
            raise RpcError(reply["error"].get("code"), reply["error"].get("message"))
        return reply["result"]


def wallet_rpc(devnet, name, port):
    return Rpc(f"http://127.0.0.1:{port}/", Path(devnet) / name / "devnet" / "wallet" / ".cookie")


def write_secret(path, text):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(text + "\n")


def ensure_wallet(a):
    w = wallet_rpc(a.dir, a.name, a.port)
    if w("getwalletinfo").get("loaded"):
        return
    pw_file = Path(a.dir) / f"{a.name}.password"
    if pw_file.exists():
        sys.exit(f"{a.name}: no wallet loaded but {pw_file} exists; restore it or delete the file")
    password = secrets.token_urlsafe(18)
    write_secret(pw_file, password)
    made = w("createwallet", password)
    write_secret(Path(a.dir) / f"{a.name}.mnemonic", made["mnemonic"])
    print(f"created {a.name}'s wallet (password and words in {a.dir}, mode 0600)")


def mining_address(a):
    w = wallet_rpc(a.dir, "alice", a.port)
    for entry in w("listaddressbook"):
        if entry["label"] == "Mining" and entry["mine"]:
            print(entry["address"])
            return
    print(w("getnewaddress", "Mining"))


# --------------------------------------------------------------------------------------------
# The success check
# --------------------------------------------------------------------------------------------

class Check:
    def __init__(self, devnet, amount, report):
        self.dir = Path(devnet)
        self.amount = amount
        self.amount_units = round(float(amount) * COIN)
        self.report = report
        self.lines = []
        self.nodes = {i: Rpc(f"http://127.0.0.1:{rpc_port(i)}/", self.dir / f"node{i}" / "devnet" / ".cookie")
                      for i in (1, 2, 3)}
        self.alice = wallet_rpc(devnet, "alice", ALICE_PORT)
        self.bob = wallet_rpc(devnet, "bob", BOB_PORT)
        self.started = time.time()

    def say(self, text):
        line = f"[{time.strftime('%H:%M:%S')} +{int(time.time() - self.started):>5}s] {text}"
        print(line, flush=True)
        self.lines.append(line)

    def ok(self, cond, text):
        if not cond:
            self.say(f"FAIL: {text}")
            self.finish(False)
        self.say(f"ok: {text}")

    def finish(self, passed):
        self.say("SUCCESS CHECK PASSED" if passed else "SUCCESS CHECK FAILED")
        if self.report:
            Path(self.report).write_text("\n".join(self.lines) + "\n")
        sys.exit(0 if passed else 1)

    def wait(self, what, secs, fn, every=2.0, progress=None):
        """Until fn() returns a truthy value (returned); RPC errors count as not yet."""
        end, last_note = time.time() + secs, 0.0
        while True:
            try:
                v = fn()
                if v:
                    return v
            except (OSError, RpcError, KeyError, ValueError) as e:
                v = None
                if progress is None and time.time() - last_note > 60:
                    print(f"  … {what}: {e}", flush=True)
                    last_note = time.time()
            if time.time() > end:
                self.say(f"FAIL: timed out after {secs}s waiting for {what}")
                self.finish(False)
            if progress and time.time() - last_note > 60:
                print(f"  … {what}: {progress()}", flush=True)
                last_note = time.time()
            time.sleep(every)

    def pid(self, name):
        return int((self.dir / "run" / f"{name}.pid").read_text())

    def alive(self, name):
        try:
            os.kill(self.pid(name), 0)
            return True
        except (OSError, ValueError):
            return False

    def tips(self):
        return {i: n("getbestblockhash") for i, n in self.nodes.items()}

    def agreed_tip(self):
        t = self.tips()
        return next(iter(t.values())) if len(set(t.values())) == 1 else None

    def explorer(self, path):
        with urllib.request.urlopen(f"http://127.0.0.1:{EXPLORER_PORT}{path}", timeout=30) as r:
            return json.load(r)

    def banned(self):
        return {i: n("listbanned") for i, n in self.nodes.items()}

    def confirmed_everywhere(self, txid, vout):
        """The block holding txid if every node has it on its active chain and the output unspent."""
        status = self.explorer(f"/api/tx/{txid}")["status"]
        if not status.get("confirmed"):
            return None
        block = status["block_hash"]
        for i, n in self.nodes.items():
            if n("getblockheader", block)["confirmations"] < 1:
                return None
            if txid not in n("getblock", block, 1)["tx"]:
                return None
            out = n("gettxout", txid, vout, False)
            if not out or out["value_units"] != self.amount_units or out["confirmations"] < 1:
                return None
        return block

    def run(self):
        s = self
        s.say(f"devnet at {s.dir}; payment {s.amount} LTR from alice's web wallet to bob")
        # 1. Everything runs and the network is one.
        for name in ("node1", "node2", "node3", "miner", "explorer", "alice", "bob"):
            s.ok(s.alive(name), f"{name} is running (pid {s.pid(name)})")
        for i, n in s.nodes.items():
            peers = s.wait(f"node {i} to have two peers", 120, lambda n=n: n("getconnectioncount") >= 2 and n("getconnectioncount"))
            s.ok(peers >= 2, f"node {i} has {peers} peers")
        tip = s.wait("all nodes to agree on the tip", 120, s.agreed_tip)
        s.ok(True, f"all nodes at {tip[:16]}… height {s.nodes[1]('getblockcount')}")

        # 2. Spendable coins (coinbase maturity).
        need = s.amount_units + COIN
        s.wait("alice's coins to mature", 3 * 3600,
               lambda: s.alice("getbalances")["confirmed_units"] >= need, every=10,
               progress=lambda: f"height {s.nodes[1]('getblockcount')}, alice confirmed "
                                f"{s.alice('getbalances')['confirmed']} LTR")
        bal = s.alice("getbalances")
        s.ok(True, f"alice can spend {bal['confirmed']} LTR at height {s.nodes[1]('getblockcount')}")
        bob_before = s.bob("getbalances")["total_units"]

        # 3. The payment, made in a browser through the web wallet.
        bob_addr = s.bob("getreceiveaddress", "From alice")
        login = subprocess.run(
            [str(ROOT / "target/release/ltr-wallet-cli"), "--network", "devnet", "--datadir", str(s.dir / "alice"),
             "weburl", "--rpcport", str(ALICE_PORT)], check=True, capture_output=True, text=True).stdout.strip()
        out = s.dir / "web-payment.json"
        out.unlink(missing_ok=True)
        env = dict(os.environ,
                   LTR_DEVNET_LOGIN=login,
                   LTR_DEVNET_PASSWORD=(s.dir / "alice.password").read_text().strip(),
                   LTR_DEVNET_PAYTO=bob_addr, LTR_DEVNET_AMOUNT=s.amount,
                   LTR_DEVNET_EXPLORER=f"http://127.0.0.1:{EXPLORER_PORT}", LTR_DEVNET_OUT=str(out))
        s.say("paying through the web wallet in Chromium (Playwright) …")
        r = subprocess.run([str(ROOT / "scripts/heavy.sh"), "pnpm", "exec", "playwright", "test",
                            "-c", "playwright.devnet.config.ts"], cwd=ROOT / "apps/wallet-web", env=env)
        s.ok(r.returncode == 0 and out.exists(), "the web wallet sent the payment and the explorer page showed it")
        txid = json.loads(out.read_text())["txid"]
        s.say(f"txid {txid}")
        tx = s.explorer(f"/api/tx/{txid}")
        vout = next(o["n"] for o in tx["vout"] if o["lock"].get("address") == bob_addr)
        s.ok(True, f"explorer has it ({'confirmed' if tx['status']['confirmed'] else 'in the mempool'}); bob's output is {txid[:16]}…:{vout}")

        # 4. Confirmed on all three nodes and in both wallets.
        block = s.wait("the payment to confirm on all three nodes", 900, lambda: s.confirmed_everywhere(txid, vout))
        height = s.nodes[1]("getblockheader", block)["height"]
        s.ok(True, f"confirmed in block {height} ({block[:16]}…) on nodes 1, 2 and 3")
        s.wait("bob's wallet to count it", 120,
               lambda: s.bob("getbalances")["confirmed_units"] - bob_before >= s.amount_units
               and s.bob("gettransaction", txid)["status"] == "confirmed")
        s.ok(True, f"bob's wallet: +{s.amount} LTR confirmed; alice's: {s.alice('gettransaction', txid)['status']}")

        # 5. A reorganisation over P2P.
        old_tip_height = max(n("getblockcount") for n in s.nodes.values())
        s.nodes[3]("invalidateblock", block)
        s.say(f"node 3 invalidated block {height}; the miner now builds a branch from {height - 1}")
        s.wait("the payment back in node 3's mempool or re-mined", 60,
               lambda: txid in s.nodes[3]("getrawmempool") or s.confirmed_in_other_block(txid, block, 3))

        def reorged():
            t = s.agreed_tip()
            if not t or s.nodes[1]("getblockcount") <= old_tip_height:
                return None
            nb = s.confirmed_everywhere(txid, vout)
            return nb if nb and nb != block else None

        new_block = s.wait("nodes 1 and 2 to reorganise onto node 3's longer branch", 1800, reorged,
                           progress=lambda: f"heights {[n('getblockcount') for n in s.nodes.values()]}")
        new_height = s.nodes[1]("getblockheader", new_block)["height"]
        s.ok(s.nodes[1]("getblockheader", block)["confirmations"] == -1,
             f"reorganised: the old block {block[:16]}… is off the active chain on node 1")
        s.ok(True, f"the payment confirmed again in block {new_height} ({new_block[:16]}…) on all three nodes")
        s.ok(all(not b for b in s.banned().values()), "no node banned another")
        s.nodes[3]("reconsiderblock", block)
        time.sleep(3)
        s.ok(s.nodes[3]("getbestblockhash") == s.nodes[1]("getbestblockhash"),
             "after reconsiderblock node 3 keeps the longer chain")
        s.wait("the explorer to follow the reorganisation", 120,
               lambda: s.explorer(f"/api/tx/{txid}")["status"].get("block_hash") == new_block)
        s.ok(True, "the explorer shows the payment in the new block")
        s.wait("bob's wallet to settle after the reorganisation", 120,
               lambda: s.bob("gettransaction", txid)["status"] == "confirmed"
               and s.bob("getbalances")["confirmed_units"] - bob_before >= s.amount_units)
        s.ok(True, "bob's wallet: the payment is confirmed, the balance unchanged")

        # 6. kill -9 and restart.
        pid = s.pid("node2")
        argv = Path(f"/proc/{pid}/cmdline").read_bytes().rstrip(b"\0").split(b"\0")
        os.kill(pid, signal.SIGKILL)
        s.wait("node 2 to die", 30, lambda: not s.alive("node2"))
        s.say(f"killed node 2 with SIGKILL (pid {pid}); mining continues meanwhile")
        time.sleep(40)
        with open(s.dir / "logs" / "node2.log", "ab") as log:
            p = subprocess.Popen(argv, stdout=log, stderr=log, stdin=subprocess.DEVNULL, start_new_session=True)
        (s.dir / "run" / "node2.pid").write_text(f"{p.pid}\n")
        s.wait("node 2 to answer again", 120, lambda: s.nodes[2]("getblockcount") is not None)
        s.say(f"restarted node 2 (pid {p.pid}) with the same command line")
        s.wait("node 2 to catch up and agree on the tip", 600,
               lambda: s.agreed_tip() and s.nodes[2]("getconnectioncount") >= 2)
        s.ok(s.confirmed_everywhere(txid, vout) == new_block,
             f"after the hard kill node 2 is at height {s.nodes[2]('getblockcount')} with the others, "
             "and the payment's output is unspent in the same block on all three")
        s.wait("the explorer to recover", 120, lambda: s.explorer("/api/health").get("ok"))
        s.ok(s.explorer(f"/api/tx/{txid}")["status"].get("block_hash") == new_block,
             "the explorer, which follows node 2, is back and still shows the payment")
        s.finish(True)

    def confirmed_in_other_block(self, txid, block, i):
        try:
            return self.explorer(f"/api/tx/{txid}")["status"].get("block_hash") not in (None, block)
        except OSError:
            return False


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    e = sub.add_parser("ensure-wallet")
    e.add_argument("--name", required=True)
    e.add_argument("--dir", required=True)
    e.add_argument("--port", type=int, required=True)
    m = sub.add_parser("mining-address")
    m.add_argument("--dir", required=True)
    m.add_argument("--port", type=int, required=True)
    c = sub.add_parser("check")
    c.add_argument("--dir", default=os.environ.get("DEVNET_DIR", str(ROOT / "devnet" / "data")))
    c.add_argument("--amount", default="12.5")
    c.add_argument("--report", help="also write the log here")
    a = ap.parse_args()
    if a.cmd == "ensure-wallet":
        ensure_wallet(a)
    elif a.cmd == "mining-address":
        mining_address(a)
    else:
        Check(a.dir, a.amount, a.report).run()


if __name__ == "__main__":
    main()
