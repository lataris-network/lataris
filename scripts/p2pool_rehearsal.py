#!/usr/bin/env python3
"""Rehearsal of the pool without an operator (docs/P2POOL.md) on regtest, with the programs themselves.

Every site is one miner's computer: a Lataris node (`latarisd`) and `ltr-miner --p2pool` in light mode with one thread.
Every pair of sites is linked twice, for the main chain and for the share chain, through proxies in this process that
deliver each byte after a delay and can be cut. A wallet service (`ltr-walletd`) on the first site holds the keys of
every miner's address. On regtest every share is a main block and one takes two hashes on average: a miner finds five in
a second. Three such miners never agree on a chain, and its times run ahead of the clock. So a miner's node gives it no
work for a random time after every new block (`Pace`), as if it had found nothing so long, and a block comes every two or
three seconds. That is still far faster than anywhere else: forks, uncles and lost blocks are frequent, on purpose.

The steps, each with its own checks:
  1. together   every miner finds blocks, and the coinbases pay all of them;
  2. payments   somebody else finds 100 blocks at once; then payouts are spent, and the next blocks pay the fees out;
  3. split      one site is cut off, both sides go on, and the link heals: one main chain, one share chain;
  4. restarts   a miner and its node are stopped and started, one after the other;
  5. kills      a miner is killed again and again while it writes, once with its share file cut in the middle of the last
                record, and its node once;
  6. anew       a miner that has lost its share chain loads it from the others;
  7. the end    everybody stops in time, and 100 blocks later every payout is spendable: what the wallet holds is what
                the coinbases paid, to the last unit.

Beside them, on a site without links: nobody mines, the newest block of the main chain is old, and the miner's file has a
share from a time when its clock was a day ahead. No block shows that the clock is right now, and the miner goes on
nevertheless, without that share.

After every step the coinbase of every new block of the main chain is added up: it pays 50 LTR and the block's fees,
to the last unit, and nobody but the miners.

The report (JSON) has what was measured. The status is 1 if anything was not as it should be.

Usage: python3 -I scripts/p2pool_rehearsal.py [--bin target/release] [--rounds 1] [--sites 3] [--pace 3] [--seed 1]
"""

import argparse
import asyncio
import base64
import collections
import datetime
import hashlib
import json
import random
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NET = "regtest"
COIN = 100_000_000
SUBSIDY = 50 * COIN      # the first 210,000 blocks of regtest
MATURITY = 100
PASSWORD = "rehearsal on regtest"
LONG = 180               # seconds: nothing here takes nearly as long


class Failed(Exception):
    """Something was not as it should be."""


# ---- the links ----------------------------------------------------------------------------------

class Wires:
    """Every link between two sites: TCP proxies with a delay, on a thread of their own."""

    def __init__(self, seed):
        self.loop = asyncio.new_event_loop()
        self.rng = random.Random(seed)
        self.links = {}          # frozenset of two sites -> Link
        threading.Thread(target=self.loop.run_forever, daemon=True).start()

    def route(self, a, b, delay, target):
        """A port on 127.0.0.1 that leads from site `a` to `target()` of site `b`, `delay` seconds away."""
        link = self.links.setdefault(frozenset((a, b)), Link(delay))
        return asyncio.run_coroutine_threadsafe(self._listen(link, target), self.loop).result(10)

    async def _listen(self, link, target):
        async def handle(reader, writer):
            to = target()
            if link.is_cut or to is None:
                writer.close()
                return
            try:
                far_reader, far_writer = await asyncio.open_connection(*to)
            except OSError:
                writer.close()
                return
            ends = (writer, far_writer)
            link.open.add(ends)
            await asyncio.gather(self._pump(link, reader, far_writer), self._pump(link, far_reader, writer),
                                 return_exceptions=True)
            link.open.discard(ends)

        server = await asyncio.start_server(handle, "127.0.0.1", 0)
        return server.sockets[0].getsockname()[1]

    def paced(self, port, mean):
        """A port that leads to the RPC server at `port`, as its miner sees it (`Pace`)."""
        pace = Pace(port, mean, random.Random(self.rng.random()))

        async def listen():
            server = await asyncio.start_server(pace.handle, "127.0.0.1", 0)
            return server.sockets[0].getsockname()[1]

        return asyncio.run_coroutine_threadsafe(listen(), self.loop).result(10)

    async def _pump(self, link, reader, writer):
        """Bytes leave in their order, each `delay` and up to a quarter more after it came."""
        queue = asyncio.Queue(64)

        async def deliver():
            while (item := await queue.get()) is not None:
                at, data = item
                await asyncio.sleep(max(0.0, at - self.loop.time()))
                writer.write(data)
                await writer.drain()
            writer.close()

        task = asyncio.ensure_future(deliver())
        try:
            while data := await reader.read(65_536):
                await queue.put((self.loop.time() + link.delay * self.rng.uniform(1.0, 1.25), data))
        except OSError:
            pass
        finally:
            await queue.put(None)
            await asyncio.gather(task, return_exceptions=True)

    def cut(self, site, others):
        """Every connection between `site` and `others` ends, and none is made until `heal`."""
        def now():
            for link in self._between(site, others):
                link.is_cut = True
                for ends in list(link.open):
                    for writer in ends:
                        writer.transport.abort()
        self.loop.call_soon_threadsafe(now)

    def heal(self, site, others):
        def now():
            for link in self._between(site, others):
                link.is_cut = False
        self.loop.call_soon_threadsafe(now)

    def _between(self, site, others):
        return [self.links[frozenset((site, o))] for o in others]


class Link:
    def __init__(self, delay):
        self.delay, self.is_cut, self.open = delay, False, set()


class Pace:
    """A node's RPC server through a proxy that makes its miner a slower one, and changes nothing else: on every new main
    parent the miner gets no work for a random time, `mean` seconds on average and distributed as the time to a find."""

    NO_WORK = "no work yet, says the rehearsal"
    LOOK = 0.25              # seconds: so often a request that waits looks for a new main parent

    def __init__(self, port, mean, rng):
        self.port, self.mean, self.rng, self.since = port, mean, rng, {}

    async def handle(self, reader, writer):
        try:
            while True:
                writer.write(await self.answer(*await self.message(reader)))
                await writer.drain()
        except (OSError, asyncio.IncompleteReadError):
            pass                 # the miner has gone, or the node: then it is gone for the miner too
        finally:
            writer.close()

    @staticmethod
    async def message(reader):
        """An HTTP message: its head and its body."""
        head = await reader.readuntil(b"\r\n\r\n")
        fields = dict(line.split(b":", 1) for line in head.lower().split(b"\r\n") if b":" in line)
        return head, await reader.readexactly(int(fields.get(b"content-length", 0)))

    @staticmethod
    def result(body):
        """What a call has brought, or None. A node that ends answers the last ones with no body."""
        try:
            return json.loads(body).get("result")
        except ValueError:
            return None

    async def ask(self, head, body):
        reader, writer = await asyncio.open_connection("127.0.0.1", self.port)
        try:
            writer.write(head + body)
            await writer.drain()
            return await self.message(reader)
        finally:
            writer.close()

    async def answer(self, head, body):
        call = json.loads(body)
        while True:
            reply = await self.ask(head, body)
            template = self.result(reply[1]) if call["method"] == "getblocktemplate" else None
            wait = self.wait(template["previousblockhash"]) if template else 0
            if wait <= 0:
                return b"".join(reply)
            if "longpollid" in json.dumps(call["params"]):
                # It has work, on the block before. An answer without any ends that, and it asks again.
                error = {"id": call["id"], "result": None, "error": {"code": -1, "message": self.NO_WORK}}
                error = json.dumps(error).encode()
                return b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: %d\r\n\r\n%b" % (
                    len(error), error)
            # Then the node is asked again: the time to the next find begins with the block before it.
            await asyncio.sleep(min(wait, self.LOOK))

    def wait(self, parent):
        now = time.monotonic()
        return self.since.setdefault(parent, now + self.rng.expovariate(1 / self.mean)) - now


# ---- the programs -------------------------------------------------------------------------------

def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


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


class Program:
    """One program with its log. It runs until this script ends it: anything else is a failure."""

    def __init__(self, name, args, log):
        self.name, self.args, self.log, self.p, self.from_here = name, [str(a) for a in args], log, None, 0

    def start(self):
        with open(self.log, "ab") as out:
            self.from_here = out.tell()
            self.p = subprocess.Popen(self.args, stdout=out, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)

    def runs(self):
        return self.p is not None and self.p.poll() is None

    def said(self):
        """What it has said since its last start."""
        with open(self.log, "rb") as f:
            f.seek(self.from_here)
            return f.read().decode(errors="replace")

    def stop(self, most=30):
        """Ask it to end; how long that took."""
        since = time.monotonic()
        self.p.send_signal(signal.SIGTERM)
        try:
            code = self.p.wait(most)
        except subprocess.TimeoutExpired:
            raise Failed(f"{self.name} did not end within {most} s") from None
        if code != 0:
            raise Failed(f"{self.name} ended with status {code}: {self.said()[-500:]}")
        return time.monotonic() - since

    def kill(self):
        self.p.kill()
        self.p.wait()


def said_at(line):
    """The time a program's log line begins with, in seconds."""
    return datetime.datetime.fromisoformat(line.split(None, 1)[0]).timestamp()


class Site:
    """One miner's computer, linked to `others`."""

    def __init__(self, i, run, others):
        self.i, self.run, self.name = i, run, f"site{i}"
        self.dir = run.dir / self.name
        self.dir.mkdir(parents=True)
        self.rpc_port, self.p2p_port = free_port(), free_port()
        self.cookie = self.dir / NET / ".cookie"
        self.shares = self.dir / "shares"
        self.pool_address = None        # where its share-chain node accepts peers
        self.address = None
        dials = [f"--connect=127.0.0.1:{run.route(self, other, lambda o=other: ('127.0.0.1', o.p2p_port))}"
                 for other in others]
        self.node = Program(f"{self.name}'s node", [
            run.bin / "latarisd", "--network", NET, "--datadir", self.dir, "--rpcport", self.rpc_port, "--p2pport",
            self.p2p_port, "--noseeds", "--maxoutbound", 0, "--maxblockrelay", 0, "--log", "info", *dials],
            run.dir / f"{self.name}-node.log")
        self.peers = [run.route(self, other, lambda o=other: o.pool_address) for other in others]
        self.work_port = run.wires.paced(self.rpc_port, run.pace)
        self.miner, self.miner_since = None, 0

    def __call__(self, method, *params, timeout=60):
        return rpc(self.rpc_port, self.cookie, method, *params, timeout=timeout)

    def is_up(self):
        try:
            self("getblockcount")
            return True
        except (OSError, RpcError):
            return False

    def make_miner(self):
        peers = [x for p in self.peers for x in ("--p2pool-peer", f"127.0.0.1:{p}")]
        # Its address is no other site's proxy, so nobody finds a way around the delays and the cuts.
        self.miner = Program(f"{self.name}'s miner", [
            self.run.bin / "ltr-miner", "--p2pool", "--network", NET, "--address", self.address, "--threads", 1,
            "--mode", "light", "--p2pool-dir", self.shares, "--p2pool-listen", f"127.0.0.{10 + self.i}:0",
            "--node-url", f"http://127.0.0.1:{self.work_port}/", "--node-cookie", self.cookie, "--stats-secs", 10,
            *peers], self.run.dir / f"{self.name}-miner.log")

    def start_miner(self):
        """Start it, and wait until it says where it listens; the height of the share chain it goes on from."""
        self.pool_address = None
        self.miner_since = time.time()
        self.miner.start()
        line = self.run.wait(f"{self.miner.name} starts", self.started)
        host, port = line["listening"].rsplit(":", 1)
        self.pool_address = (host, int(port))
        return int(line["height"])

    def started(self):
        for line in self.miner.said().splitlines():
            if "share-chain node started" in line:
                return dict(w.split("=", 1) for w in line.split() if "=" in w) | {"at": said_at(line)}
        return None

    def first_share(self):
        """The height of the first share it found since its start, or None."""
        found = re.search(r"share found height=(\d+)", self.miner.said())
        return found and int(found[1])

    def status(self):
        """The newest status its miner has written since its last start; {} while there is none."""
        path = self.shares / "status.json"
        try:
            return json.loads(path.read_text()) if path.stat().st_mtime >= self.miner_since else {}
        except FileNotFoundError:
            return {}


# ---- what is checked ----------------------------------------------------------------------------

def sha256d(data):
    return hashlib.sha256(hashlib.sha256(data).digest()).digest()


Share = collections.namedtuple("Share", "id parent height uncles payout work start header end")


def read_shares(path):
    """The records of a share file (crates/ltr-p2pool/src/disk.rs) up to the first that is not whole. It may be read
    while it is written: it grows at its end, or is replaced by a new one."""
    data = path.read_bytes() if path.exists() else b""
    if len(data) < 56 or data[:8] != b"LTRPSHR1":
        return []
    chain_id, at, out = data[8:40], 56, []
    while at + 4 <= len(data):
        n = int.from_bytes(data[at:at + 4], "little")
        end = at + 4 + n + 8
        record = data[at + 4:end - 8]
        if end > len(data) or sha256d(chain_id + at.to_bytes(8, "little") + record)[:8] != data[end - 8:end]:
            break
        work = int.from_bytes(record[5:69], "little")
        header_at = 70 + 66 * record[69]
        share = record[header_at:]
        header, body = share[:120], share[121:]          # after the header the version of what follows
        n_uncles = body[40]                              # 4 at most: one byte
        uncles = [body[41 + 32 * i:73 + 32 * i] for i in range(n_uncles)]
        payout = body[41 + 32 * n_uncles:][:34]
        out.append(Share(sha256d(header), body[:32], int.from_bytes(body[32:40], "little"), uncles, payout, work, at,
                         at + 4 + header_at, end))
        at = end
    return out


def found_later(data, share, seconds):
    """The share file `data` as it was just after `share`, had that been found `seconds` later by its miner's clock. The
    proof of work is another then, but nobody computes that again for a file of one's own."""
    record = bytearray(data[share.start + 4:share.end - 8])
    at = share.header - share.start - 4 + 100            # version, parent and two roots come before the time
    said = int.from_bytes(record[at:at + 8], "little")
    record[at:at + 8] = (said + seconds).to_bytes(8, "little")
    check = sha256d(data[8:40] + share.start.to_bytes(8, "little") + record)[:8]
    return data[:share.start + 4] + record + check


def main_line(shares):
    """{height: id} of the best chain in it: the one with the most work, of two alike the one that came first."""
    known, line = {s.id: s for s in shares}, {}
    best = max(shares, key=lambda s: s.work, default=None)
    while best is not None:
        line[best.height] = best.id
        best = known.get(best.parent)
    return line


def common_top(lines):
    """The highest height at which all of them have the same, 0 if there is none."""
    first, *others = lines
    same = (h for h, i in first.items() if all(o.get(h) == i for o in others))
    return max(same, default=0)


class Ledger:
    """The main chain as a node tells it, added up here a second time."""

    def __init__(self):
        self.blocks = {}         # hash -> what is needed of the block

    def chain(self, site):
        """The blocks 1 to the tip, whatever happens meanwhile."""
        out, at = [], site("getbestblockhash")
        while True:
            b = self.blocks.get(at) or self.fetch(site, at)
            if b["height"] == 0:
                return out[::-1]
            out.append(b)
            at = b["prev"]

    def fetch(self, site, block):
        v = site("getblock", block, 2)
        outputs = lambda tx: [(o["lock"].get("address"), o["value_units"]) for o in tx["vout"]]
        coinbase, *rest = v["tx"]
        b = self.blocks[block] = {
            "hash": block, "height": v["height"], "prev": v.get("previousblockhash"),
            "coinbase": (coinbase["txid"], outputs(coinbase)),
            "txs": [(t["txid"], [(i["txid"], i["vout"]) for i in t["vin"]], outputs(t)) for t in rest],
        }
        return b

    def add_up(self, chain, miners, others):
        """The coins that are unspent at the end of `chain`, {(txid, n): (address, units)}. Every coinbase pays the
        subsidy and the fees, and the ones that are the pool's pay its miners alone."""
        coins, paid, fees = {}, collections.Counter(), 0
        for b in chain:
            fee = 0
            for txid, inputs, outputs in b["txs"]:
                fee += sum(coins.pop(i)[1] for i in inputs) - sum(units for _, units in outputs)
                coins.update({(txid, n): o for n, o in enumerate(outputs)})
            txid, outputs = b["coinbase"]
            coins.update({(txid, n): o for n, o in enumerate(outputs)})
            to, total = {a for a, _ in outputs}, sum(units for _, units in outputs)
            if total != SUBSIDY + fee:
                raise Failed(f"block {b['height']} pays {total} units, not {SUBSIDY} and {fee} of fees")
            if to != others and not to <= miners:
                raise Failed(f"block {b['height']} pays {sorted(to - miners)}, who are no miners of the pool")
            for a, units in outputs:
                paid[a] += units
            fees += fee
        return coins, paid, fees


def bech32m(hrp, version, program):
    """An address of nobody ([ADDR-1])."""
    acc = int.from_bytes(program, "big") << (-8 * len(program) % 5)
    n = (8 * len(program) + 4) // 5
    data = [version] + [acc >> 5 * (n - 1 - i) & 31 for i in range(n)]
    values = [ord(c) >> 5 for c in hrp] + [0] + [ord(c) & 31 for c in hrp] + data
    check = 1
    for v in values + [0] * 6:
        top, check = check >> 25, (check & 0x1FFFFFF) << 5 ^ v
        for i, g in enumerate((0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)):
            check ^= g if top >> i & 1 else 0
    check ^= 0x2BC830A3
    data += [check >> 5 * (5 - i) & 31 for i in range(6)]
    return hrp + "1" + "".join("qpzry9x8gf2tvdw0s3jn54khce6mua7l"[d] for d in data)


# ---- the rehearsal -------------------------------------------------------------------------------

class Rehearsal:
    def __init__(self, a):
        self.dir, self.bin = Path(a.dir).resolve(), Path(a.bin).resolve()
        if self.dir.exists():
            shutil.rmtree(self.dir)
        self.dir.mkdir(parents=True)
        self.rng, self.rounds, self.pace = random.Random(a.seed), a.rounds, a.pace
        self.wires, self.ledger = Wires(a.seed), Ledger()
        self.programs, self.sites = [], []
        self.counted = collections.Counter()
        self.report = {"seed": a.seed, "sites": a.sites, "rounds": a.rounds, "pace": a.pace, "steps": []}
        self.nobody = bech32m("rlt", 1, sha256d(b"nobody"))
        for i in range(a.sites):
            self.sites.append(Site(i, self, self.sites))
        self.lone = Site(a.sites, self, [])
        port = free_port()
        cookie = self.dir / "wallet" / NET / "wallet" / ".cookie"
        first = self.sites[0]
        self.wallet_service = Program("the wallet service", [
            self.bin / "ltr-walletd", "--network", NET, "--datadir", self.dir / "wallet", "--rpcport", port,
            "--node-url", f"http://127.0.0.1:{first.rpc_port}/", "--node-cookie", first.cookie, "--log", "info"],
            self.dir / "wallet.log")
        self.wallet = lambda method, *params: rpc(port, cookie, method, *params)

    def route(self, a, b, target):
        """From site `a` to site `b`, 10 to 60 ms away."""
        near, far = sorted((a.i, b.i))
        delay = random.Random(f"{near}-{far}").uniform(0.010, 0.060)
        return self.wires.route(a.i, b.i, delay, target)

    def say(self, text):
        print(f"[{time.strftime('%H:%M:%S')}] {text}", flush=True)

    # ---- the programs --------------------------------------------------------------------------

    def start(self, program):
        program.start()
        self.programs.append(program)

    def end(self, program, how="stop"):
        """What `Program.stop` or `Program.kill` returns; it is not missed any more."""
        self.programs.remove(program)
        return getattr(program, how)()

    def end_miner(self, site, how="stop"):
        """The same for a site's miner, whose counts are kept: they begin anew with every start."""
        status = site.status()
        self.count(site, status)
        took = self.end(site.miner, how)
        site.pool_address = None
        return took, status

    def count(self, site, status):
        for what, n in status.get("found", {}).items():
            self.counted[what, site.i] += n
        node = status.get("node", {})
        for what in ("shares_invalid", "blocks_refused"):
            if node.get(what):
                raise Failed(f"{site.name}'s share-chain node counts {what}: {node[what]}")

    def wait(self, what, look, *args, most=LONG):
        """What `look` finds, as soon as it finds something."""
        end = time.monotonic() + most
        while True:
            for p in self.programs:
                if not p.runs():
                    raise Failed(f"{p.name} ended by itself: {p.said()[-1000:]}")
            found = look(*args)
            if found:
                return found
            if time.monotonic() > end:
                raise Failed(f"not within {most} s: {what}")
            time.sleep(0.1)

    # ---- how the sites stand -------------------------------------------------------------------

    def agree(self, sites=None, behind=6):
        """Whether the main chains and the share chains of the sites part only in their last few blocks and shares."""
        sites = sites or self.sites
        tips = [s("getblockcount") for s in sites]
        height = min(tips) - behind
        if height < 1 or max(tips) - min(tips) > behind:
            return False
        if len({s("getblockhash", height) for s in sites}) > 1:
            return False
        lines = [main_line(read_shares(s.shares / "shares.dat")) for s in sites]
        # The files are written once a second, and not all at the same time.
        return all(lines) and common_top(lines) >= min(max(l) for l in lines) - 2 * behind

    def pays_all(self, blocks=10):
        """Whether the last blocks pay every miner."""
        chain = self.ledger.chain(self.sites[0])[-blocks:]
        miners = {s.address for s in self.sites}
        return all(miners <= {a for a, _ in b["coinbase"][1]} for b in chain)

    def finds(self, site, more=1):
        """Wait until the site's miner has had that many more blocks accepted; the seconds."""
        count = lambda: site.status().get("found", {}).get("blocks_accepted", 0)
        since, before = time.monotonic(), count()
        self.wait(f"{site.name} finds {more} blocks", lambda: count() >= before + more)
        return time.monotonic() - since

    def add_up(self):
        """The main chain's coinbases, all of them."""
        chain = self.ledger.chain(self.sites[0])
        miners = {s.address for s in self.sites}
        return chain, *self.ledger.add_up(chain, miners, {self.nobody})

    # ---- the steps -----------------------------------------------------------------------------

    def step(self, what, run, *args):
        self.say(what)
        since = time.monotonic()
        measured = run(*args) or {}
        self.wait("the sites agree", self.agree)
        self.wait("the last blocks pay everybody", self.pays_all)
        chain, *_ = self.add_up()
        uncles = [s for s in read_shares(self.sites[0].shares / "shares.dat") if s.uncles]
        entry = {"step": what, "seconds": round(time.monotonic() - since, 1), "height": len(chain),
                 "uncles_named": sum(len(s.uncles) for s in uncles), **measured}
        self.report["steps"].append(entry)
        self.say("  " + ", ".join(f"{k} {v}" for k, v in entry.items() if k != "step"))

    def together(self):
        for s in self.sites:
            self.start(s.node)
        for s in self.sites:
            self.wait(f"{s.node.name} answers", s.is_up)
        self.start(self.wallet_service)
        self.wait("the wallet service answers", self.wallet_is_up)
        self.wallet("createwallet", PASSWORD)
        for s in self.sites:
            s.address = self.wallet("getnewaddress", s.name)
            s.make_miner()
        if not self.wallet("getwalletinfo") or not self.sites[0]("validateaddress", self.nobody)["isvalid"]:
            raise Failed("the address of nobody is not valid")
        first, *others = self.sites
        self.start_miner(first)
        self.finds(first, 3)
        # The others join a chain that is there.
        joined = {}
        for s in others:
            since = time.monotonic()
            self.start_miner(s)
            self.finds(s)
            joined[s.name] = round(time.monotonic() - since, 1)
        for s in self.sites:
            self.finds(s, 3)
        peers = lambda s: sum(s.status()["pool"][f"peers_{x}"] for x in ("outbound", "inbound"))
        self.wait("everybody is connected", lambda: all(peers(s) == len(others) for s in self.sites))
        return {"seconds_to_join": joined}

    def wallet_is_up(self):
        try:
            return self.wallet("getwalletinfo") is not None
        except (OSError, RpcError):
            return False

    def start_miner(self, site):
        self.programs.append(site.miner)
        try:
            return site.start_miner()
        except Failed:
            self.programs.remove(site.miner)
            raise

    def payments(self, n=5):
        self.sites[0]("generatetoaddress", MATURITY, self.nobody, timeout=LONG)
        self.wait("payouts are spendable", lambda: float(self.wallet("getbalances")["confirmed"]) > 60)
        self.wallet("unlock", PASSWORD, 600)
        sent = {self.wallet("send", self.nobody, f"{self.rng.randint(1, 1_000) / 100:.2f}")["txid"] for _ in range(n)}
        mined = lambda: sent <= {t for b in self.ledger.chain(self.sites[0]) for t, _, _ in b["txs"]}
        self.wait("the payments are mined", mined)
        _, _, _, fees = self.add_up()
        if fees <= 0:
            raise Failed("the payments' fees were not paid out")
        return {"fees_paid_out": fees}

    def split(self, alone):
        others = [s for s in self.sites if s is not alone]
        names = [s.i for s in others]
        before = alone("getblockcount")
        self.wires.cut(alone.i, names)
        fork = before + 12
        self.wait("both sides go on", lambda: all(s("getblockcount") >= fork for s in self.sites))
        self.wait("the others agree", self.agree, others)
        hashes = [s("getblockhash", fork) for s in (alone, others[0])]
        if hashes[0] == hashes[1]:
            raise Failed("the split is none")
        tips = [s("getblockcount") for s in (alone, others[0])]
        self.wires.heal(alone.i, names)
        since = time.monotonic()
        self.wait("the sites agree again", self.agree)
        agreed = time.monotonic() - since
        self.finds(alone)
        lost = hashes.index(next(h for h in hashes if h != self.sites[0]("getblockhash", fork)))
        return {"cut_off": alone.name, "heights": tips, "side_that_gave_way": ["the one", "the others"][lost],
                "seconds_to_agree": round(agreed, 1)}

    def restarts(self, site):
        took, status = self.end_miner(site)
        kept = max(main_line(read_shares(site.shares / "shares.dat")))
        height = self.start_miner(site)
        if height != kept:
            raise Failed(f"{site.miner.name} goes on from share {height}, and its file ends at {kept}")
        first = self.finds(site)
        # Its node goes, and the miner knows; the node comes back, and the miner goes on.
        self.end(site.node)
        why = lambda: site.status().get("not_mining_because") or ""
        idle = lambda: "Lataris node" in why() and Pace.NO_WORK not in why()
        self.wait("the miner knows that its node is gone", idle)
        self.start(site.node)
        self.wait(f"{site.node.name} answers", site.is_up)
        again = self.finds(site)
        return {"site": site.name, "seconds_to_stop": round(took, 1), "share_height": height,
                "seconds_to_a_block": round(first, 1), "with_its_node_back": round(again, 1)}

    def kills(self, site, n=4):
        lost, first = [], []
        path = site.shares / "shares.dat"
        for i in range(n):
            time.sleep(self.rng.uniform(0.2, 2.2))
            _, status = self.end_miner(site, "kill")
            records = read_shares(path)
            if i == n - 1:
                # As if the power had gone in the middle of the last record.
                before = records[-2].end
                with open(path, "r+b") as f:
                    f.truncate(self.rng.randrange(before + 1, records[-1].end))
                records.pop()
            kept = max(main_line(records))
            height = self.start_miner(site)
            if height != kept:
                raise Failed(f"{site.miner.name} goes on from share {height}, and its file ends at {kept}")
            lost.append(max(0, status["pool"]["height"] - height))
            first.append(round(self.finds(site), 1))
        self.end(site.node, "kill")
        self.start(site.node)
        self.wait(f"{site.node.name} answers", site.is_up)
        again = self.finds(site)
        return {"site": site.name, "shares_lost": lost, "seconds_to_a_block": first,
                "with_its_node_back": round(again, 1)}

    def anew(self, site):
        """It lost its share chain, and loads it from the others."""
        self.end_miner(site)
        shutil.rmtree(site.shares)
        others = [s for s in self.sites if s is not site]
        shares = read_shares(others[0].shares / "shares.dat")
        most = max(main_line(shares))
        self.start_miner(site)
        since, path = time.monotonic(), site.shares / "shares.dat"
        self.wait(f"{site.miner.name} has the chain again",
                  lambda: max(main_line(read_shares(path)), default=0) >= most)
        loaded = time.monotonic() - since
        self.finds(site)
        first = site.first_share()
        # A reorganisation may take a share or two off the best chain; a chain that is not all there lacks many.
        if first is None or first < most - 3:
            raise Failed(f"{site.miner.name} found share {first} before it had the {most} that are there")
        return {"site": site.name, "shares_loaded": len(shares), "seconds_to_load": round(loaded, 1)}

    def stands_still(self):
        """Prepare the site without links: it has two shares, its network has stopped long ago, and its clock was a day
        ahead when it found the second. Its miner starts, and `goes_on` looks at it later."""
        lone = self.lone
        self.start(lone.node)
        self.wait(f"{lone.node.name} answers", lone.is_up)
        lone.address = self.nobody
        lone.make_miner()
        self.start_miner(lone)
        path = lone.shares / "shares.dat"
        self.wait("two shares in a row", lambda: max(main_line(read_shares(path)), default=0) >= 2)
        self.end(lone.miner)
        self.end(lone.node)
        second = next(s for s in read_shares(path) if s.height == 2)
        self.lone_file = found_later(path.read_bytes(), second, 86_400)
        path.write_bytes(self.lone_file)
        # The network's newest block is its first one now, which is older than anything here.
        shutil.rmtree(lone.dir / NET)
        self.start(lone.node)
        self.wait(f"{lone.node.name} answers", lone.is_up)
        lone.miner_since = time.time()
        self.start(lone.miner)

    def goes_on(self):
        lone = self.lone
        shut = "the shares on disk are" in lone.miner.said()
        line = self.wait("the miner goes on without the share that is ahead", lone.started)
        if not shut or int(line["height"]) != 1:
            raise Failed(f"{lone.miner.name} did not wait, or goes on from share {line['height']} and not from the first")
        if (lone.shares / "shares.ahead").read_bytes() != self.lone_file:
            raise Failed("the share file was not kept as it was")
        self.finds(lone, 2)
        self.end(lone.miner)
        self.end(lone.node)
        return {"seconds_shut": round(line["at"] - lone.miner_since, 1)}

    def the_end(self):
        """Everybody stops, and what was paid is counted."""
        took = {}
        for s in self.sites:
            seconds, _ = self.end_miner(s)
            took[s.name] = round(seconds, 1)
            status = s.status()
            if status["running"] or status["mining"]:
                raise Failed(f"{s.miner.name} has ended, and its status says it runs")
        # Two sites may each have found the last block. Then their nodes agree with the next one, and not before.
        self.sites[0]("generatetoaddress", MATURITY, self.nobody)
        self.wait("one main chain", lambda: len({s("getbestblockhash") for s in self.sites}) == 1)
        chain, coins, paid, fees = self.add_up()
        # The nodes' own sums.
        sets = [s("gettxoutsetinfo") for s in self.sites]
        if len({x["hash_serialized"] for x in sets}) > 1:
            raise Failed("the nodes have other coins than each other")
        # The wallet's. What it sent went to nobody, and its change came back.
        ours = {c: units for c, (address, units) in coins.items() if address != self.nobody}
        self.wait("the wallet has read the chain", lambda: self.wallet_has(ours))
        payouts = {s.name: paid[s.address] for s in self.sites}
        spent = sum(payouts.values()) - sum(ours.values())
        return {"blocks": len(chain) - MATURITY, "payouts": payouts, "fees": fees, "spent": spent,
                "seconds_to_stop": took}

    def wallet_has(self, coins):
        listed = self.wallet("listunspent")
        held = {(c["txid"], c["vout"]): c["amount_units"] for c in listed if c["spendable"]}
        self.missing = {"missing": len(coins.keys() - held.keys()), "unknown": len(held.keys() - coins.keys())}
        return held == coins

    def run(self):
        try:
            self.say("a site whose network stands still")
            self.stands_still()
            self.step("together", self.together)
            self.step("payments", self.payments)
            for r in range(self.rounds):
                order = self.sites[::-1] if r == 0 else self.rng.sample(self.sites, len(self.sites))
                self.step("split", self.split, order[0])
                self.step("restarts", self.restarts, order[-1])
                self.step("kills", self.kills, order[1])
                # The first site is told of no other one: without its shares it would begin a chain of its own.
                self.step("anew", self.anew, next(s for s in order if s.peers))
            self.step("the site whose network stood still", self.goes_on)
            self.say("the end")
            self.report["the_end"] = self.the_end()
            self.say("  " + json.dumps(self.report["the_end"]))
            self.report["found"] = {s.name: {w: n for (w, i), n in sorted(self.counted.items()) if i == s.i}
                                    for s in self.sites}
            self.logs()
            self.report["result"] = "ok"
        except (Failed, RpcError, OSError) as e:
            self.report["result"] = f"FAILED: {type(e).__name__}: {e}"
        finally:
            for p in self.programs:
                if p.runs():
                    p.kill()
        out = self.dir / "report.json"
        out.write_text(json.dumps(self.report, indent=1) + "\n")
        self.say(f"{self.report['result']} ({out})")
        return self.report["result"] == "ok"

    def logs(self):
        for log in sorted(self.dir.glob("*.log")):
            text = log.read_text(errors="replace")
            for bad in ("panicked", "this share does not count", "result=Refused"):
                if bad in text:
                    line = next(l for l in text.splitlines() if bad in l)
                    raise Failed(f"{log.name}: {line}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", default=str(ROOT / "target" / "release"), help="where latarisd, ltr-miner and ltr-walletd are")
    ap.add_argument("--dir", default=str(ROOT / "target" / "p2pool-rehearsal"), help="emptied first")
    ap.add_argument("--sites", type=int, default=3, help="3 to 8")
    ap.add_argument("--rounds", type=int, default=1, help="how often steps 3 to 6 are done, each time at other sites")
    ap.add_argument("--pace", type=float, default=3.0, help="mean seconds until a miner gets work after a block")
    ap.add_argument("--seed", type=int, default=1)
    a = ap.parse_args()
    if not 3 <= a.sites <= 8 or a.rounds < 0 or a.pace <= 0:
        ap.error("--sites must be 3 to 8, --rounds 0 or more, --pace more than 0")
    for name in ("latarisd", "ltr-miner", "ltr-walletd"):
        if not (Path(a.bin) / name).exists():
            sys.exit(f"{a.bin}/{name} is not there: cargo build --release --locked -p latarisd -p ltr-miner -p ltr-walletd")
    sys.exit(0 if Rehearsal(a).run() else 1)


if __name__ == "__main__":
    main()
