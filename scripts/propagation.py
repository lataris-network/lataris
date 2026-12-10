#!/usr/bin/env python3
"""Block propagation under emulated intercontinental latency (ADR 0011's stale-rate question).

N regtest nodes (--nodes, default 6) spread over three "continents" in order (EU, then US, then AS; with 6
nodes two on each), every pair connected once through a proxy that adds the one-way delay between their
continents, paces each direction to a bandwidth and, with --loss, emulates packet loss. Nodes use
--connect, so no connection bypasses the proxies. Each round:
  1. about 1.55 million weight units of real ML-DSA payments (benches/examples/propagation_load.rs, a
     full main-network block) are sent to random nodes; with --warm the round waits until every
     mempool has them all, otherwise mining starts at once, on whatever the miner has by then (an
     unmeasured block clears the rest afterwards);
  2. one node (each in turn) mines a block holding them;
  3. the time until every other node has connected that block is measured (RPC polling, 3 ms).

Stale rate. Node i has a share s_i of the hash rate (--shares, percentages, default equal) and blocks
come every T seconds, so it finds blocks at rate s_i / T. When node m mines a block, node i keeps mining on
the old tip for d_mi seconds (the measured delay), and a competing block appears in that time with
probability 1 - exp(-sum_i s_i d_mi / T) (at least one of the other nodes finds one). The work-weighted
stale rate is that probability averaged over node m's rounds and weighted by s_m, the share of blocks node
m finds:  sum_m s_m (1 - exp(-sum_{i != m} s_i d_mi / T)).  It counts one round of competition only, and
it assumes the hash rate sits where the nodes are. The equal-share estimate of the earlier runs,
mean over rounds of sum_i (1 - exp(-d_i / (N T))), is printed too, for comparison.

Packet loss (--loss P). The proxies relay a TCP byte stream, so bytes cannot simply be dropped: the
nodes' checksums would see corruption, not loss. The proxy instead does to each 1,448-byte segment what
TCP does to a lost one: with probability P it is delivered late, after a fast retransmit when the third
segment behind it in the same direction of the connection arrives before the retransmission timer fires
(delivered one round trip after that third segment), otherwise after the timeout of max(200 ms, 2 round
trips); a retransmission can be lost again (the wait doubles each time). Which of the two applies is decided
on the stream, not on one read of the proxy: segments that arrive later, in another read, count, so the
decision waits until three follow or the timer would fire. Segments behind it wait for it, as TCP
delivers in order (head-of-line blocking). Not modelled: the congestion
window's reduction after a loss, so a long transfer's throughput is overstated under loss; and the
latency of the machines' own disks and CPUs beyond this one machine.

The emulated latencies are one-way: EU-US 40 ms, US-AS 75 ms, EU-AS 110 ms, 10 ms within a continent
(round trips of about 80, 150, 220 and 20 ms, close to London, New York and Tokyo).

Usage: python3 -I scripts/propagation.py [--nodes 6] [--rounds 30] [--warm] [--mbit 50] [--loss 0.01]
                                         [--shares 40,30,20,10,...] [--out FILE]
"""

import argparse
import asyncio
import base64
import json
import math
import random
import shutil
import statistics
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REGIONS = ["EU", "US", "AS"]
ONE_WAY_MS = {frozenset(["EU"]): 10, frozenset(["US"]): 10, frozenset(["AS"]): 10,
              frozenset(["EU", "US"]): 40, frozenset(["US", "AS"]): 75, frozenset(["EU", "AS"]): 110}
SPACINGS = [60, 150, 600]
MSS = 1448


def continents(n):
    """EU first, then US, then AS, as evenly as n allows (6: EU EU US US AS AS)."""
    return [REGIONS[i * 3 // n] for i in range(n)]


def topology(n):
    """Every unordered pair once, as (dialer, listener). i dials the next nodes round the ring up to
    half-way (and the exact opposite node for the first half when n is even), so dials are spread."""
    pairs = []
    for i in range(n):
        for k in range(1, n):
            j = (i + k) % n
            if k < n / 2 or (k == n / 2 and i < n // 2):
                pairs.append((i, j))
    return pairs


class RpcError(Exception):
    pass


def rpc(port, cookie, method, *params, timeout=60):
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


# ---- the emulated network ---------------------------------------------------------------------

def losses(loss, rng):
    """How many times one segment is lost before it gets through (TCP gives up long before 16)."""
    n = 0
    while loss > 0 and n < 16 and rng.random() < loss:
        n += 1
    return n


class Link:
    """One direction of one connection: bytes leave `delay` seconds after they arrive, no faster
    than `rate` bytes per second (a FIFO, like a router's queue); with `loss`, segments are late as
    TCP's retransmissions would make them (module notes), and in order."""

    def __init__(self, delay, rate, loss=0.0, rng=None):
        self.delay, self.rate, self.free_at = delay, rate, 0.0
        self.loss, self.rng = loss, rng or random.Random(0)
        self.rtt, self.rto = 2 * delay, max(0.2, 4 * delay)
        self.bases = []    # each segment's arrival time without loss, in stream order
        self.lost_n = []   # how many times each segment was lost
        self.segments = self.lost = 0
        self.more = None   # pump(): set whenever segments are added

    def schedule(self, now, nbytes):
        """[(segment, start, end)]: the segments (indexes into the stream) of a burst of nbytes arriving at
        `now`, and their byte ranges. Without loss the whole burst is one segment."""
        start = max(now + self.delay, self.free_at)
        self.free_at = start + nbytes / self.rate
        if self.loss <= 0:
            self.bases.append(self.free_at)
            self.lost_n.append(0)
            return [(len(self.bases) - 1, 0, nbytes)]
        out, pos = [], 0
        for _ in range(max(1, -(-nbytes // MSS))):
            end = min(nbytes, pos + MSS)
            n = losses(self.loss, self.rng)
            self.bases.append(start + end / self.rate)
            self.lost_n.append(n)
            out.append((len(self.bases) - 1, pos, end))
            self.segments += 1
            self.lost += n > 0
            pos = end
        return out

    def deliver_at(self, k, now):
        """When segment k reaches the other end, on its own (in-order delivery is the caller's), or None
        while that is not decided yet: it was lost, fewer than three segments follow it so far, and more
        could still arrive before its retransmission timer fires."""
        base, n = self.bases[k], self.lost_n[k]
        if n == 0:
            return base
        third = k + 3
        if third < len(self.bases) and self.bases[third] < base + self.rto:
            return self.bases[third] + self.rtt * (2 ** n - 1)      # fast retransmit
        if third < len(self.bases) or now + self.delay >= base + self.rto:
            return base + self.rto * (2 ** n - 1)                   # the retransmission timeout
        return None

    def times(self):
        """Every segment's delivery time once the stream has ended, in order (for tests and checks)."""
        out, last = [], 0.0
        for k in range(len(self.bases)):
            last = max(last, self.deliver_at(k, math.inf))
            out.append(last)
        return out

    async def pump(self, reader, writer):
        loop = asyncio.get_running_loop()
        queue = asyncio.Queue()
        self.more = asyncio.Event()

        async def deliver():
            while True:
                k, data = await queue.get()      # in order: nothing passes a segment still in flight
                if data is None:
                    break
                while True:
                    self.more.clear()
                    at = self.deliver_at(k, loop.time())
                    if at is not None:
                        break
                    wake = self.bases[k] + self.rto - self.delay - loop.time()
                    try:
                        await asyncio.wait_for(self.more.wait(), max(0.0, wake))
                    except TimeoutError:
                        pass
                wait = at - loop.time()
                if wait > 0:
                    await asyncio.sleep(wait)
                writer.write(data)
                await writer.drain()
            writer.close()

        task = asyncio.create_task(deliver())
        try:
            while data := await reader.read(65536):
                for k, s, e in self.schedule(loop.time(), len(data)):
                    await queue.put((k, data[s:e]))
                self.more.set()
        except ConnectionError:
            pass
        await queue.put((0, None))
        await task


LINKS = []


async def proxy(listen_port, target_port, delay, rate, loss, seed):
    async def handle(cr, cw):
        try:
            tr, tw = await asyncio.open_connection("127.0.0.1", target_port)
        except OSError:
            cw.close()
            return
        up = Link(delay, rate, loss, random.Random(f"{seed}-{listen_port}-up-{len(LINKS)}"))
        down = Link(delay, rate, loss, random.Random(f"{seed}-{listen_port}-down-{len(LINKS)}"))
        LINKS.extend([up, down])
        await asyncio.gather(up.pump(cr, tw), down.pump(tr, cw), return_exceptions=True)

    server = await asyncio.start_server(handle, "127.0.0.1", listen_port)
    await server.serve_forever()


def start_network(links, mbit, loss, seed):
    loop = asyncio.new_event_loop()
    rate = mbit * 1e6 / 8

    def run():
        asyncio.set_event_loop(loop)
        for listen, target, ms in links:
            loop.create_task(proxy(listen, target, ms / 1000, rate, loss, seed))
        loop.run_forever()

    threading.Thread(target=run, daemon=True).start()
    return loop


# ---- the stale-rate model ---------------------------------------------------------------------

def stale_equal(rounds, n, spacing):
    """The earlier estimate: equal shares, sum of per-node probabilities, averaged over rounds."""
    per = [sum(1 - math.exp(-v / (n * spacing)) for v in r["delays"].values()) for r in rounds]
    return statistics.mean(per)


def stale_weighted(rounds, shares, spacing):
    """sum_m s_m (1 - exp(-sum_{i != m} s_i d_mi / T)), each miner's term averaged over its rounds.
    `shares` are fractions summing to 1. Miners without a measured round are left out and the weights
    of the others renormalised; the second value lists them."""
    by_miner = {}
    for r in rounds:
        lam = sum(shares[int(i)] * d for i, d in r["delays"].items()) / spacing
        by_miner.setdefault(r["miner"], []).append(1 - math.exp(-lam))
    measured = [m for m in range(len(shares)) if m in by_miner and shares[m] > 0]
    unmeasured = [m for m in range(len(shares)) if m not in by_miner and shares[m] > 0]
    weight = sum(shares[m] for m in measured)
    if weight == 0:
        return float("nan"), unmeasured
    return sum(shares[m] * statistics.mean(by_miner[m]) for m in measured) / weight, unmeasured


def parse_shares(text, n):
    if not text:
        return [1 / n] * n
    parts = [float(x) for x in text.split(",")]
    if len(parts) != n or any(p < 0 for p in parts) or sum(parts) <= 0:
        raise ValueError(f"--shares needs {n} non-negative numbers (one per node), not all zero")
    total = sum(parts)
    return [p / total for p in parts]


# ---- the nodes --------------------------------------------------------------------------------

class Node:
    def __init__(self, i, d, bindir, base, connect):
        self.i, self.dir = i, d / f"node{i}"
        self.rpcport, self.p2pport = base + 10 * i, base + 10 * i + 1
        self.cookie = self.dir / "regtest" / ".cookie"
        self.args = [str(bindir / "latarisd"), "--network", "regtest", "--datadir", str(self.dir),
                     "--rpcport", str(self.rpcport), "--p2pport", str(self.p2pport), "--log", "info",
                     "--mempool-save-interval", "0"] + [f"--connect=127.0.0.1:{p}" for p in connect]
        self.dir.mkdir(parents=True)
        self.p = subprocess.Popen(self.args, stdout=open(d / f"node{i}.log", "ab"), stderr=subprocess.STDOUT)

    def __call__(self, method, *params, timeout=60):
        return rpc(self.rpcport, self.cookie, method, *params, timeout=timeout)

    def up(self):
        try:
            self("getblockcount")
            return True
        except (OSError, RpcError):
            return False


def wait(what, secs, cond, step=0.2):
    end = time.time() + secs
    while time.time() < end:
        if cond():
            return
        time.sleep(step)
    sys.exit(f"timed out waiting for {what}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--nodes", type=int, default=6, help="nodes, 2 to 12, spread over EU, US, AS in order")
    ap.add_argument("--rounds", type=int, default=30)
    ap.add_argument("--warm", action="store_true", help="wait until every mempool has the round's payments")
    ap.add_argument("--mbit", type=float, default=50, help="bandwidth of each link and direction")
    ap.add_argument("--loss", type=float, default=0.0, help="segment loss probability, 0 to 0.5 (see above)")
    ap.add_argument("--shares", help="hash-rate shares per node, e.g. 40,30,20,10 (default: equal)")
    ap.add_argument("--bin", default=str(ROOT / "target" / "release"))
    ap.add_argument("--load", default=str(ROOT / "target" / "release" / "examples" / "propagation_load"))
    ap.add_argument("--dir", default=str(ROOT / "target" / "propagation"))
    ap.add_argument("--base-port", type=int, default=48700)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--out", help="write the results as JSON here")
    a = ap.parse_args()
    if not 2 <= a.nodes <= 12:
        ap.error("--nodes must be 2 to 12")
    if not 0 <= a.loss <= 0.5:
        ap.error("--loss must be 0 to 0.5")
    try:
        shares = parse_shares(a.shares, a.nodes)
    except ValueError as e:
        ap.error(str(e))
    rng = random.Random(a.seed)
    d = Path(a.dir)
    if d.exists():
        shutil.rmtree(d)
    d.mkdir(parents=True)

    n = a.nodes
    where = continents(n)
    links, connect = [], {i: [] for i in range(n)}
    for i, j in topology(n):
        listen = a.base_port + 1000 + 32 * i + j
        ms = ONE_WAY_MS[frozenset([where[i], where[j]])]
        links.append((listen, a.base_port + 10 * j + 1, ms))
        connect[i].append(listen)
    start_network(links, a.mbit, a.loss, a.seed)
    nodes = [Node(i, d, Path(a.bin), a.base_port, connect[i]) for i in range(n)]
    try:
        for x in nodes:
            wait(f"node{x.i} RPC", 60, x.up)
        wait("every pair connected", 90,
             lambda: all(sum(p["handshake"] for p in x("getpeerinfo")) == n - 1 for x in nodes), 0.5)

        # The payments, made against node 0; then everyone at its tip.
        out = subprocess.run([a.load, f"http://127.0.0.1:{nodes[0].rpcport}/", str(nodes[0].cookie),
                              str(a.rounds), str(d / "load")], capture_output=True, text=True, check=True)
        print(out.stdout.strip())
        tip = nodes[0]("getbestblockhash")
        wait("every node at the funded tip", 300, lambda: all(x("getbestblockhash") == tip for x in nodes), 0.5)
        addr = (d / "load" / "address.txt").read_text().strip()

        rounds = []
        for r in range(a.rounds):
            txs = (d / "load" / f"round-{r}.txt").read_text().split()
            for tx in txs:
                rng.choice(nodes)("sendrawtransaction", tx)
            if a.warm:
                wait("mempools", 120, lambda: all(x("getmempoolinfo")["size"] == len(txs) for x in nodes), 0.05)
            have = [x("getmempoolinfo")["size"] for x in nodes]
            sent0 = sum(x("getnetworkinfo")["totalbytessent"] for x in nodes)
            m = nodes[r % n]
            block = m("generatetoaddress", 1, addr)[0]
            t0 = time.monotonic()
            got = {}

            def watch(x):
                while x("getbestblockhash") != block:
                    time.sleep(0.003)
                got[x.i] = time.monotonic() - t0

            threads = [threading.Thread(target=watch, args=(x,)) for x in nodes if x is not m]
            for t in threads:
                t.start()
            for t in threads:
                t.join(120)
            if len(got) != n - 1:
                sys.exit(f"round {r}: block {block} did not reach every node")
            info = m("getblock", block, 1)
            included = len(info["tx"]) - 1
            sent = sum(x("getnetworkinfo")["totalbytessent"] for x in nodes) - sent0
            # Without --warm the block may leave payments the miner had not seen yet: an
            # unmeasured block clears them before the next round.
            if included < len(txs):
                wait("the leftovers everywhere", 120,
                     lambda: all(x("getmempoolinfo")["size"] == len(txs) - included for x in nodes), 0.05)
                clear = m("generatetoaddress", 1, addr)[0]
                wait("the clearing block everywhere", 120,
                     lambda: all(x("getbestblockhash") == clear for x in nodes), 0.05)
            wait("mempools to empty", 60, lambda: all(x("getmempoolinfo")["size"] == 0 for x in nodes), 0.05)
            rounds.append({"miner": m.i, "delays": {str(k): round(v, 4) for k, v in sorted(got.items())},
                           "mempool_sizes": have, "txs": len(txs), "included": included,
                           "weight": info.get("weight"), "bytes_sent_while_relaying": sent})
            print(f"round {r}: node{m.i} ({where[m.i]}) mined {included} of {len(txs)} payments; "
                  f"slowest {max(got.values()) * 1000:.0f} ms; mempools {have}", flush=True)
        # Round trips as the nodes measured them (pings start a minute after connecting).
        wait("a ping on every connection", 120,
             lambda: all(p["pingtime"] for x in nodes for p in x("getpeerinfo")), 1)
        rtt = {f"node{x.i}-{p['addr']}": round(p["pingtime"], 4) for x in nodes for p in x("getpeerinfo")}
        report(a, rounds, rtt, where, shares)
    finally:
        for x in nodes:
            x.p.terminate()
        for x in nodes:
            x.p.wait(60)


def report(a, rounds, rtt, where, shares):
    n = len(where)
    all_d = [v for r in rounds for v in r["delays"].values()]
    spread = [max(r["delays"].values()) for r in rounds]
    equal = {t: stale_equal(rounds, n, t) for t in SPACINGS}
    weighted, unmeasured = {}, []
    for t in SPACINGS:
        weighted[t], unmeasured = stale_weighted(rounds, shares, t)
    q = statistics.quantiles(all_d, n=10) if len(all_d) > 1 else [all_d[0]] * 9
    segments = sum(link.segments for link in LINKS)
    lost = sum(link.lost for link in LINKS)
    result = {
        "nodes": n, "continents": where, "shares": [round(s, 6) for s in shares],
        "warm": a.warm, "mbit": a.mbit, "loss": a.loss, "rounds": len(rounds),
        "one_way_ms": {"-".join(sorted(k)): v for k, v in ONE_WAY_MS.items()},
        "segments_relayed": segments, "segments_late_by_loss": lost,
        "delay_s": {"median": statistics.median(all_d), "mean": statistics.mean(all_d), "p90": q[8], "max": max(all_d)},
        "slowest_node_per_round_s": {"median": statistics.median(spread), "max": max(spread)},
        "stale_rate_equal_shares": {str(t): equal[t] for t in SPACINGS},
        "stale_rate_work_weighted": {str(t): weighted[t] for t in SPACINGS},
        "miners_without_rounds": unmeasured,
        "measured_ping_s": rtt, "detail": rounds,
    }
    print(f"\n{n} nodes {where}, shares {[f'{s * 100:.0f}%' for s in shares]}, loss {a.loss * 100:g} % "
          f"({lost} of {segments} segments late)")
    print(f"delay to a node: median {result['delay_s']['median'] * 1000:.0f} ms, p90 {q[8] * 1000:.0f} ms, "
          f"max {max(all_d) * 1000:.0f} ms; slowest node per round: median "
          f"{statistics.median(spread) * 1000:.0f} ms")
    for t in SPACINGS:
        print(f"expected stale rate with {t} s blocks: work-weighted {weighted[t] * 100:.2f} %, "
              f"equal shares {equal[t] * 100:.2f} %")
    if unmeasured:
        print(f"note: nodes {unmeasured} have hash rate but mined no measured round (rounds < nodes); "
              "the weighted estimate leaves them out")
    if a.out:
        Path(a.out).write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
