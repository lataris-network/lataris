#!/usr/bin/env python3
"""Block-time and difficulty statistics for a running node, read over JSON-RPC.

    python3 -I scripts/chainstats.py --url http://127.0.0.1:47432/ --cookie ~/.lataris/devnet/.cookie
    python3 -I scripts/chainstats.py ... --window 25 --from 2 --to 201

For each window of blocks: the mean and median time between blocks, the difficulty at the window's
end (relative to the genesis difficulty), and the implied hash rate (work done / time taken).
Standard library only.
"""
import argparse, base64, json, statistics, urllib.request
from pathlib import Path


def target(bits):
    exp, mant = bits >> 24, bits & 0x007FFFFF
    return mant >> (8 * (3 - exp)) if exp <= 3 else mant << (8 * (exp - 3))


def work(bits):
    return (1 << 256) // (target(bits) + 1)


def si(n):
    for unit in ["", " k", " M", " G", " T"]:
        if n < 1000:
            return f"{n:.2f}{unit}"
        n /= 1000
    return f"{n:.2f} P"


class Rpc:
    def __init__(self, url, cookie):
        self.url = url
        self.auth = "Basic " + base64.b64encode(Path(cookie).expanduser().read_bytes().strip()).decode()

    def __call__(self, method, *params):
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": list(params)}).encode()
        req = urllib.request.Request(self.url, body, {"Authorization": self.auth, "Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=30) as r:
            reply = json.load(r)
        if reply.get("error"):
            raise SystemExit(f"{method}: {reply['error']}")
        return reply["result"]


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--url", required=True)
    ap.add_argument("--cookie", required=True)
    ap.add_argument("--window", type=int, default=25)
    ap.add_argument("--from", dest="start", type=int, default=2, help="first block (its interval from the previous)")
    ap.add_argument("--to", type=int, default=0, help="last block (default: tip)")
    a = ap.parse_args()
    rpc = Rpc(a.url, a.cookie)
    info = rpc("getblockchaininfo")
    tip = a.to or info["blocks"]
    first = max(a.start, 1)
    headers = {}
    for h in range(first - 1, tip + 1):
        hd = rpc("getblockheader", rpc("getblockhash", h))
        headers[h] = (hd["time"], int(hd["bits"], 16))
    gwork = work(int(rpc("getblockheader", info["genesishash"])["bits"], 16))
    print(f"{info['chain']}: blocks {first}–{tip}, target spacing from the network's parameters")
    print(f"  {'blocks':<11} {'mean':>6} {'median':>7} {'difficulty':>11} {'hash rate':>12}")
    all_dt = []
    for s in range(first, tip + 1, a.window):
        e = min(s + a.window, tip + 1)
        dts = [headers[h][0] - headers[h - 1][0] for h in range(s, e)]
        all_dt += dts
        span = headers[e - 1][0] - headers[s - 1][0]
        done = sum(work(headers[h][1]) for h in range(s, e))
        rate = done / span if span > 0 else float("nan")
        print(f"  {s:>4}–{e - 1:<5} {statistics.mean(dts):>5.1f}s {statistics.median(dts):>6.1f}s "
              f"{work(headers[e - 1][1]) / gwork:>10.3f}× {si(rate):>10}H/s")
    print(f"  all {len(all_dt)} blocks: mean {statistics.mean(all_dt):.1f} s, median {statistics.median(all_dt):.1f} s, "
          f"from block {first - 1} to {tip}: {headers[tip][0] - headers[first - 1][0]} s")


if __name__ == "__main__":
    main()
