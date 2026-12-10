#!/usr/bin/env python3
"""Initial block download over P2P: how fast a fresh node syncs a regtest chain of full blocks.

1. A source node (regtest) gets real ML-DSA payments from benches/examples/propagation_load.rs (the
   load of scripts/propagation.py): it mines the coins, splits them, and writes ROUNDS files of
   independent payments, about 1.55 million weight units each. Each round is sent to the source and
   mined into one block, so the chain ends with ROUNDS full blocks after the funding blocks. These
   are regtest blocks (limit 16,000,000 WU): about twice main's limit of 800,000 WU, so no main
   block is this large. Compare MB/s or payments/s with main, not blocks/s.
2. For each profile asked for (`--profiles default,small`), a fresh node with an empty data directory
   starts with `--connect` to the source and no listener, and the time from its start until its tip
   is the source's is measured. Blocks per second and MB per second (block bytes as stored, the
   `size` of `getblock`) follow from it. The syncing node's peak resident memory (VmHWM in
   /proc/<pid>/status, Linux) is read just before it stops: this is the number docs/BENCHMARKS.md
   records for `--profile small` ([OPS-3]).

Both nodes run on this machine over loopback, so the figures measure the node (validation, storage,
the P2P code), not a network: a real link adds its latency and bandwidth. Regtest blocks are at the
proof-of-work limit, so nothing here costs hashing. The source keeps running while the fresh node
syncs, so they share the CPU.

Usage: python3 -I scripts/ibd_bench.py [--rounds 40] [--profiles default,small] [--out FILE]
Needs release builds: cargo build --release -p latarisd --bin latarisd
                      cargo build --release -p ltr-benches --example propagation_load
"""

import argparse
import base64
import json
import platform
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


class RpcError(Exception):
    pass


def rpc(port, cookie, method, *params, timeout=120):
    auth = "Basic " + base64.b64encode(Path(cookie).read_bytes().strip()).decode()
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": list(params)}).encode()
    req = urllib.request.Request(f"http://127.0.0.1:{port}/", body,
                                 {"Authorization": auth, "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            reply = json.load(r)
    except urllib.error.HTTPError as e:
        reply = json.loads(e.read() or b"{}")
    if reply.get("error"):
        raise RpcError(f"{method}: {reply['error'].get('message')}")
    return reply.get("result")


class Node:
    def __init__(self, name, d, bindir, rpcport, p2pport, extra):
        self.dir = d / name
        self.rpcport = rpcport
        self.cookie = self.dir / "regtest" / ".cookie"
        self.dir.mkdir(parents=True)
        args = [str(bindir / "latarisd"), "--network", "regtest", "--datadir", str(self.dir),
                "--rpcport", str(rpcport), "--p2pport", str(p2pport), "--log", "info",
                "--mempool-save-interval", "0"] + extra
        self.started = time.monotonic()
        self.p = subprocess.Popen(args, stdout=open(d / f"{name}.log", "ab"), stderr=subprocess.STDOUT)

    def __call__(self, method, *params, timeout=120):
        return rpc(self.rpcport, self.cookie, method, *params, timeout=timeout)

    def up(self):
        if self.p.poll() is not None:
            sys.exit(f"latarisd exited with {self.p.returncode}; see {self.dir}.log")
        try:
            self("getblockcount")
            return True
        except (OSError, RpcError):
            return False

    def peak_rss_kib(self):
        """VmHWM: the most resident memory the process has had (Linux)."""
        try:
            for line in Path(f"/proc/{self.p.pid}/status").read_text().splitlines():
                if line.startswith("VmHWM:"):
                    return int(line.split()[1])
        except OSError:
            pass
        return None

    def stop(self):
        try:
            self("stop")
        except (OSError, RpcError):
            self.p.terminate()
        self.p.wait(120)


def wait(what, secs, cond, step=0.2):
    end = time.time() + secs
    while time.time() < end:
        if cond():
            return
        time.sleep(step)
    sys.exit(f"timed out waiting for {what}")


def build_chain(src, a, d):
    out = subprocess.run([a.load, f"http://127.0.0.1:{src.rpcport}/", str(src.cookie), str(a.rounds),
                          str(d / "load")], capture_output=True, text=True, check=True)
    print(out.stdout.strip(), flush=True)
    addr = (d / "load" / "address.txt").read_text().strip()
    for r in range(a.rounds):
        txs = (d / "load" / f"round-{r}.txt").read_text().split()
        for tx in txs:
            src("sendrawtransaction", tx)
        src("generatetoaddress", 1, addr)
        left = src("getmempoolinfo")["size"]
        if left:
            sys.exit(f"round {r}: {left} payments did not fit in the block")
    height = src("getblockcount")
    sizes = [src("getblock", src("getblockhash", h), 1)["size"] for h in range(1, height + 1)]
    return height, sizes


def sync(name, src, src_p2p, a, d, extra, port):
    n = Node(name, d, Path(a.bin), port, port + 1, ["--connect", f"127.0.0.1:{src_p2p}", "--nolisten"] + extra)
    tip = src("getbestblockhash")
    wait(f"{name} RPC", 60, n.up, 0.05)
    wait(f"{name} synced", a.timeout, lambda: n("getbestblockhash") == tip, 0.05)
    secs = time.monotonic() - n.started
    rss = n.peak_rss_kib()
    n.stop()
    return secs, rss


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--rounds", type=int, default=40, help="full blocks of ML-DSA payments at the chain's end")
    ap.add_argument("--profiles", default="default", help="comma-separated: default, small")
    ap.add_argument("--bin", default=str(ROOT / "target" / "release"))
    ap.add_argument("--load", default=str(ROOT / "target" / "release" / "examples" / "propagation_load"))
    ap.add_argument("--dir", default=str(ROOT / "target" / "ibd_bench"))
    ap.add_argument("--base-port", type=int, default=48900)
    ap.add_argument("--timeout", type=int, default=1800, help="seconds one sync may take")
    ap.add_argument("--out", help="write the results as JSON here")
    a = ap.parse_args()
    profiles = [p.strip() for p in a.profiles.split(",") if p.strip()]
    for p in profiles:
        if p not in ("default", "small"):
            sys.exit(f"unknown profile {p}")
    d = Path(a.dir)
    if d.exists():
        shutil.rmtree(d)
    d.mkdir(parents=True)

    src = Node("source", d, Path(a.bin), a.base_port, a.base_port + 1, [])
    runs = []
    try:
        wait("source RPC", 60, src.up)
        height, sizes = build_chain(src, a, d)
        total = sum(sizes)
        full = sizes[-a.rounds:]  # the payment rounds are the last blocks
        print(f"chain: {height} blocks, {total / 1e6:.1f} MB; the {a.rounds} full blocks "
              f"{min(full) / 1e6:.2f}-{max(full) / 1e6:.2f} MB each", flush=True)
        for i, p in enumerate(profiles):
            extra = ["--profile", "small"] if p == "small" else []
            secs, rss = sync(f"sync-{i}-{p}", src, a.base_port + 1, a, d, extra, a.base_port + 10 * (i + 1))
            run = {"profile": p, "seconds": round(secs, 2), "blocks_per_sec": round(height / secs, 1),
                   "mb_per_sec": round(total / 1e6 / secs, 2),
                   "peak_rss_mib": round(rss / 1024, 1) if rss is not None else None}
            runs.append(run)
            print(f"{p}: {height} blocks in {secs:.2f} s: {run['blocks_per_sec']} blocks/s, "
                  f"{run['mb_per_sec']} MB/s; peak RSS {run['peak_rss_mib']} MiB", flush=True)
        src_rss = src.peak_rss_kib()
    finally:
        src.stop()
    result = {"machine": platform.processor() or platform.machine(), "rounds": a.rounds, "blocks": height,
              "chain_bytes": total, "source_peak_rss_mib": round(src_rss / 1024, 1) if src_rss else None,
              "runs": runs}
    if a.out:
        Path(a.out).write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))


if __name__ == "__main__":
    main()
