#!/usr/bin/env python3
"""Chaos test: a local network under faults, with invariants checked after each one (docs/TESTING.md,
"Chaos devnet").

  scripts/heavy.sh python3 -I scripts/chaos.py [--minutes 20] [--nodes 5] [--seed N] [--bin target/debug]
                                               [--network regtest|devnet] [--faults a,b,…]
                                               [--each-fault-once]

It starts NODES nodes on 127.0.0.1 (each with manual connections to its two predecessors, so the
network is connected) and one wallet service on node 0. Then, round after round, it injects one
fault while blocks are mined and the wallet pays (drawn at random; with --each-fault-once the first
rounds take every listed fault once, and the run lasts until they all ran):

  isolate    1 to NODES-2 nodes drop off the network (setnetworkactive false); both sides mine
  kill       kill -9 of a node, restarted later with the same command line
  restart    a clean stop and start
  churn      every node drops one of its connections (disconnectnode)
  diskfull   a node restarted with its file size capped just above its current files, so its next
             writes fail (RLIMIT_FSIZE, as a full disk does); later restarted without the cap
  corrupt    a node stopped cleanly, 1 to 8 bytes flipped at random offsets of one of its block files
             (blk/rev) or of its database (chain.redb; not with --corrupt-files flat), then started again
  tornwrite  a node stopped cleanly, the last record of its newest block or undo file cut short
             (a torn append), then started again
  byzantine  a hand-driven peer from 127.0.0.K (K = 2, 3, …; never the honest nodes' 127.0.0.1)
             completes the v1 handshake with a node and sends one invalid thing: a header with bad
             proof of work, a header with the wrong difficulty, headers that are not a chain, more
             headers than the cap, a block that does not decode, or a block that breaks a consensus
             rule (regtest: the tip's transactions again, so the coinbase height is wrong)

--network regtest (default) mines on demand with generatetoaddress. --network devnet runs the
devnet's real rules: 30-second blocks at real difficulty, ASERT ([DIFF-1], half-life 1,800 s,
anchored at block 1), mined by `ltr-miner` processes (--miners, --miner-threads) attached to random
nodes; payments wait for the devnet's 100-block coinbase maturity, so short runs carry few.

After each round it heals the network (restarts, setnetworkactive true), stops mining and checks:
  1. every node reaches the same tip within --converge seconds;
  2. every node has the same UTXO set (gettxoutsetinfo hash_serialized) at that tip;
  3. no node has banned anyone but the byzantine peers' addresses;
  4. no process died except those the test killed, capped nodes that stopped on the failed write
     ("cannot write the chainstate", logged once), and damaged nodes (corrupt, tornwrite) that
     stopped with an error and no panic: a clean refusal; no log contains a panic;
  5. a failed write is not retried in a loop: at most 200 failed writes per such stop;
  6. a damaged node is either refused cleanly (it stops with an error at start or later, or `getblock`
     returns an error for the damaged block) or recovered: every block of its active chain is byte for
     byte the block node 0 has, besides 1 and 2. A refused node is wiped and synced again from its
     peers. A block served with different bytes, a node stuck on its own tip, or a hang is a violation:
     a silent wrong state;
  7. a byzantine peer is disconnected, its address appears in `listbanned` within 10 s, and a new
     connection from it is closed before the handshake;
  8. devnet: every block's bits equal an independent computation of ASERT ([DIFF-1]) from its parent
     and block 1 (this file, `asert_bits`).
A violation stops the run with exit status 1. The report is written to DIR/report.json.

Clock skew is not one of the faults: changing the system clock needs root. Regtest nodes take
--mocktime-offset ([OPS-4]), which a skew fault around the two-hour limit of [BLK-8] could use.
"""

import argparse
import base64
import hashlib
import json
import os
import random
import resource
import shutil
import signal
import socket
import struct
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PASSWORD = "chaos chaos chaos"
ALL_FAULTS = ["isolate", "kill", "restart", "churn", "diskfull", "corrupt", "tornwrite", "byzantine"]

# SPEC §6.1. `half_life` None: no retargeting (bits = pow_limit always).
NETWORKS = {
    "regtest": {"magic": bytes([0xA7, 0x52, 0x45, 0x47]), "spacing": 600, "half_life": None,
                "pow_limit_bits": 0x207FFFFF, "genesis_bits": 0x207FFFFF},
    "devnet": {"magic": bytes([0xA7, 0x44, 0x45, 0x56]), "spacing": 30, "half_life": 1800,
               "pow_limit_bits": 0x1F3FFFFF, "genesis_bits": 0x1F00FFFF},  # [POW-1], ADR 0022
}


# ---- consensus arithmetic, written from SPEC alone ----------------------------------------------

def sha256d(b):
    return hashlib.sha256(hashlib.sha256(b).digest()).digest()


def target_from_compact(bits):
    size, word = bits >> 24, bits & 0x007FFFFF
    return word >> (8 * (3 - size)) if size <= 3 else word << (8 * (size - 3))


def compact_from_target(target):
    size = (target.bit_length() + 7) // 8
    word = target << (8 * (3 - size)) if size <= 3 else target >> (8 * (size - 3))
    if word & 0x00800000:
        word >>= 8
        size += 1
    return word | (size << 24)


def asert_bits(net, parent_height, parent_time, anchor_time):
    """[DIFF-1] for a block whose parent is at `parent_height` (≥ 1), anchored at block 1 (R = 0)."""
    p = NETWORKS[net]
    if p["half_life"] is None:
        return p["pow_limit_bits"]
    time_delta = parent_time - anchor_time
    height_delta = parent_height - 1
    num = (time_delta - p["spacing"] * height_delta) * 65536
    exponent = abs(num) // p["half_life"] * (1 if num >= 0 else -1)      # truncated toward zero
    shifts, frac = exponent >> 16, exponent & 0xFFFF                     # floor, low 16 bits
    factor = 65536 + ((195766423245049 * frac + 971821376 * frac ** 2 + 5127 * frac ** 3 + 2 ** 47) >> 48)
    t = target_from_compact(p["genesis_bits"]) * factor
    t = (t << shifts if shifts >= 0 else t >> -shifts) >> 16
    limit = target_from_compact(p["pow_limit_bits"])
    t = 1 if t == 0 else min(t, limit)
    return compact_from_target(t)


# ---- damage to files on disk ---------------------------------------------------------------------

def flip_bytes(path, rng, count):
    """XOR `count` random bytes of the file with random non-zero values. Returns [(offset, old, new)]."""
    size = path.stat().st_size
    flips = []
    with open(path, "r+b") as f:
        for off in sorted(rng.sample(range(size), min(count, size))):
            f.seek(off)
            old = f.read(1)[0]
            new = old ^ rng.randint(1, 255)
            f.seek(off)
            f.write(bytes([new]))
            flips.append((off, old, new))
    return flips


def flat_records(path):
    """The records of a flat file (`magic ‖ len u32 ‖ checksum(4) ‖ payload`, ltr-storage): [(start, end)].
    Stops at the first bytes that are not a whole record."""
    data = path.read_bytes()
    if len(data) < 12:
        return []
    magic, pos, out = data[:4], 0, []
    while pos + 12 <= len(data) and data[pos:pos + 4] == magic:
        end = pos + 12 + struct.unpack_from("<I", data, pos + 4)[0]
        if end > len(data):
            break
        out.append((pos, end))
        pos = end
    return out


def truncate_last_record(path, rng):
    """Cut the file inside its last record (a torn append). Returns (old size, new size), or None if the
    file holds no whole record."""
    recs = flat_records(path)
    if not recs:
        return None
    start, end = recs[-1]
    new = rng.randint(start + 1, end - 1)
    old = path.stat().st_size
    os.truncate(path, new)
    return old, new


# ---- a hand-driven P2P peer (SPEC §7, v1 framing) --------------------------------------------------

def frame(magic, command, payload):
    return (magic + command.encode().ljust(12, b"\0") + struct.pack("<I", len(payload))
            + sha256d(payload)[:4] + payload)


def version_payload(port):
    ua = b"/chaos-byzantine/"
    receiver = b"\0" * 10 + b"\xff\xff" + bytes([127, 0, 0, 1]) + struct.pack("<H", port)
    return (struct.pack("<IQQ", 2, 1, int(time.time())) + receiver + struct.pack("<H", 0)
            + os.urandom(8) + bytes([len(ua)]) + ua + struct.pack("<I", 0) + b"\0")


class RawPeer:
    def __init__(self, src_ip, port, magic, timeout=10):
        self.magic, self.buf = magic, b""
        self.s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.s.bind((src_ip, 0))
        self.s.settimeout(timeout)
        self.s.connect(("127.0.0.1", port))

    def send(self, command, payload=b""):
        self.s.sendall(frame(self.magic, command, payload))

    def read(self, secs):
        """Commands received within `secs`; 'CLOSED' last if the node closed the connection."""
        end, out = time.time() + secs, []
        while time.time() < end:
            self.s.settimeout(max(0.05, end - time.time()))
            try:
                chunk = self.s.recv(65536)
            except socket.timeout:
                break
            except OSError:
                out.append("CLOSED")
                break
            if not chunk:
                out.append("CLOSED")
                break
            self.buf += chunk
            while len(self.buf) >= 24:
                n = struct.unpack_from("<I", self.buf, 16)[0]
                if len(self.buf) < 24 + n:
                    break
                out.append(self.buf[4:16].rstrip(b"\0").decode(errors="replace"))
                self.buf = self.buf[24 + n:]
        return out

    def handshake(self, port):
        self.send("version", version_payload(port))
        got = []
        end = time.time() + 10
        while time.time() < end and not {"version", "verack"} <= set(got) and "CLOSED" not in got:
            got += self.read(1)
        if not {"version", "verack"} <= set(got):
            return False
        self.send("verack")
        return True

    def close(self):
        try:
            self.s.close()
        except OSError:
            pass


def solve(header, ok, tries=1 << 22):
    """Set the nonce (bytes 112..120) until ok(int(SHA256d(header))) holds."""
    h = bytearray(header)
    for nonce in range(tries):
        struct.pack_into("<Q", h, 112, nonce)
        if ok(int.from_bytes(sha256d(bytes(h)), "big")):
            return bytes(h)
    raise RuntimeError("no nonce found")


def header_on(tip_header, tip_hash, bits, when):
    """A header on the tip: version and roots of the tip, prev = tip, the given bits and time."""
    h = bytearray(tip_header)
    h[4:36] = bytes.fromhex(tip_hash)
    struct.pack_into("<Q", h, 100, when)
    struct.pack_into("<I", h, 108, bits)
    return bytes(h)


def byzantine_payload(kind, net, tip_raw, tip_hash, expected_bits, rng):
    """(command, payload) of one invalid message on top of the tip block `tip_raw`."""
    p = NETWORKS[net]
    tip_header = tip_raw[:120]
    when = max(int(time.time()), struct.unpack_from("<Q", tip_header, 100)[0] + 1)
    if kind == "bad-pow-header":
        target = target_from_compact(expected_bits)
        h = solve(header_on(tip_header, tip_hash, expected_bits, when), lambda v: v > target)
        return "headers", b"\x01" + h
    if kind == "wrong-bits-header":
        # Proof of work that meets its own bits, which are not the bits [DIFF-1] gives here.
        bits = p["pow_limit_bits"] if expected_bits != p["pow_limit_bits"] else 0x2000FFFF
        if net == "regtest":
            bits = 0x2000FFFF
        target = target_from_compact(bits)
        h = solve(header_on(tip_header, tip_hash, bits, when), lambda v: v <= target)
        return "headers", b"\x01" + h
    if kind == "not-a-chain":
        a = header_on(tip_header, tip_hash, expected_bits, when)
        b = header_on(tip_header, os.urandom(32).hex(), expected_bits, when + 1)
        return "headers", b"\x02" + a + b
    if kind == "too-many-headers":
        return "headers", b"\xfd" + struct.pack("<H", 2001) + os.urandom(120) * 2001
    if kind == "garbage-block":
        return "block", os.urandom(rng.randint(1, 4000))
    if kind == "invalid-block":
        if net == "regtest":
            # The tip's own transactions one block higher: merkle roots still match (not a mutated
            # block), but the coinbase's lock_time is the old height ([TX-7]): a consensus failure.
            target = target_from_compact(expected_bits)
            h = solve(header_on(tip_header, tip_hash, expected_bits, when), lambda v: v <= target)
        else:
            # Real devnet work is out of reach here: the header's bits are wrong instead ([BLK-6]).
            bits = p["pow_limit_bits"] if expected_bits != p["pow_limit_bits"] else 0x1F00FFFE
            target = target_from_compact(bits)
            h = solve(header_on(tip_header, tip_hash, bits, when), lambda v: v <= target)
        return "block", h + tip_raw[120:]
    raise ValueError(kind)


BYZANTINE_KINDS = ["bad-pow-header", "wrong-bits-header", "not-a-chain", "too-many-headers", "garbage-block",
                   "invalid-block"]


# ---- processes -------------------------------------------------------------------------------------

class RpcError(Exception):
    pass


def rpc(port, cookie, method, *params, timeout=30):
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


class Proc:
    """One node, wallet or miner process: its command line, log and pid."""

    def __init__(self, name, args, log):
        self.name, self.args, self.log = name, args, log
        self.p = None
        self.expected_down = False
        self.capped = False
        self.log_at = 0

    def start(self, fsize=None):
        def limits():
            if fsize is not None:
                signal.signal(signal.SIGXFSZ, signal.SIG_IGN)   # a write past the cap fails with EFBIG
                resource.setrlimit(resource.RLIMIT_FSIZE, (fsize, fsize))
        out = open(self.log, "ab")
        self.log_at = out.tell()
        self.capped = fsize is not None
        self.p = subprocess.Popen(self.args, stdout=out, stderr=subprocess.STDOUT, preexec_fn=limits)
        self.expected_down = False

    def alive(self):
        return self.p is not None and self.p.poll() is None

    def log_since_start(self):
        with open(self.log, "rb") as f:
            f.seek(self.log_at)
            return f.read().decode(errors="replace")

    def stopped_on_full_disk(self):
        """Exited by itself, capped, with exactly one fatal storage error since its start."""
        if self.alive() or self.expected_down or not self.capped or self.p.returncode == 0:
            return False
        return self.log_since_start().count("cannot write the chainstate") == 1

    def settled_alive(self, secs=5):
        """Alive after waiting up to `secs` for it to exit: a process that is dying resets its
        connections a moment before the exit status is there to read."""
        if self.p is None:
            return False
        try:
            self.p.wait(secs)
        except subprocess.TimeoutExpired:
            pass
        return self.alive()

    def kill(self, sig=signal.SIGKILL, wait=30):
        self.expected_down = True
        if self.alive():
            os.kill(self.p.pid, sig)
            try:
                self.p.wait(wait)
            except subprocess.TimeoutExpired:
                os.kill(self.p.pid, signal.SIGKILL)
                self.p.wait()


class Node:
    def __init__(self, i, d, bindir, base, net, log="info"):
        self.i, self.net = i, net
        self.dir = d / f"node{i}"
        self.rpcport, self.p2pport = base + 10 * i, base + 10 * i + 1
        self.cookie = self.dir / net / ".cookie"
        args = [str(bindir / "latarisd"), "--network", net, "--datadir", str(self.dir),
                "--rpcport", str(self.rpcport), "--p2pport", str(self.p2pport), "--log", log,
                "--mempool-save-interval", "0", "--noseeds"]
        for j in (i - 1, i - 2):
            if j >= 0:
                args += ["--addnode", f"127.0.0.1:{base + 10 * j + 1}"]
        self.proc = Proc(f"node{i}", args, d / f"node{i}.log")
        self.isolated = False
        self.damage = None        # what corrupt/tornwrite did to it, until it is wiped
        self.damaged_round = None  # the round it was damaged in (its blocks are scanned after that round)

    def __call__(self, method, *params, timeout=30):
        return rpc(self.rpcport, self.cookie, method, *params, timeout=timeout)

    def up(self):
        try:
            self("getblockcount", timeout=5)
            return True
        except Exception:
            return False


class Chaos:
    def __init__(self, a):
        self.a = a
        self.net = a.network
        self.rng = random.Random(a.seed)
        self.dir = Path(a.dir).resolve()
        if self.dir.exists():
            shutil.rmtree(self.dir)
        self.dir.mkdir(parents=True)
        self.bindir = Path(a.bin).resolve()
        self.miner_bin = Path(a.miner_bin).resolve() if a.miner_bin else self.bindir / "ltr-miner"
        self.nodes = [Node(i, self.dir, self.bindir, a.base_port, self.net, a.log) for i in range(a.nodes)]
        wport = a.base_port + 10 * a.nodes
        self.wallet_port = wport
        self.wallet_cookie = self.dir / "wallet" / self.net / "wallet" / ".cookie"
        self.wallet = Proc("wallet", [
            str(self.bindir / "ltr-walletd"), "--network", self.net, "--datadir", str(self.dir / "wallet"),
            "--rpcport", str(wport), "--node-url", f"http://127.0.0.1:{self.nodes[0].rpcport}/",
            "--node-cookie", str(self.nodes[0].cookie), "--log", "info"], self.dir / "wallet.log")
        self.miners = []
        self.report = {"seed": a.seed, "nodes": a.nodes, "network": self.net, "rounds": [], "faults": {},
                       "blocks_mined": 0, "payments": 0, "violations": [], "damage": [], "byzantine": []}
        self.address = None
        self.byz_ips = set()
        self.next_byz = 2
        self.asert_checked = {}   # hash -> bits checked
        self.utxo = {}            # node index -> (best block, UTXO hash) at the last convergence
        self.round = 0
        # --each-fault-once: the first rounds take every listed fault once, in an order fixed by the seed
        # alone (drawn before any activity uses the generator), and the run does not end before they ran.
        self.plan = self.rng.sample(a.faults, len(a.faults)) if a.each_fault_once else []
        self.report["each_fault_once"] = bool(a.each_fault_once)

    def say(self, text):
        print(f"[{time.strftime('%H:%M:%S')}] {text}", flush=True)

    def w(self, method, *params):
        return rpc(self.wallet_port, self.wallet_cookie, method, *params)

    def wait(self, what, secs, fn):
        end = time.time() + secs
        while time.time() < end:
            try:
                if fn():
                    return True
            except Exception:
                pass
            time.sleep(0.5)
        raise TimeoutError(what)

    # ---- mining ----------------------------------------------------------------------------

    def miner_proc(self, node, blocks=0, tag=""):
        name = f"miner{len(self.miners)}{tag}"
        return Proc(name, [str(self.miner_bin), "--network", self.net, "--address", self.address,
                           "--threads", str(self.a.miner_threads), "--blocks", str(blocks),
                           "--node-url", f"http://127.0.0.1:{node.rpcport}/", "--node-cookie", str(node.cookie),
                           "--stats-secs", "600", "--log", "warn"], self.dir / "miners.log")

    def mine_one(self, node):
        """One block on `node`: generatetoaddress on regtest, a one-block ltr-miner run on devnet."""
        if self.net == "regtest":
            node("generatetoaddress", 1, self.address)
        else:
            m = self.miner_proc(node, blocks=1, tag="-one")
            m.start()
            try:
                m.p.wait(600)
            except subprocess.TimeoutExpired:
                m.kill(signal.SIGTERM)
                raise TimeoutError(f"no devnet block from node{node.i} in 600 s")
        self.report["blocks_mined"] += 1

    def start_miners(self):
        live = self.running()
        for _ in range(self.a.miners if live else 0):
            m = self.miner_proc(self.rng.choice(live))
            m.start()
            self.miners.append(m)

    def stop_miners(self):
        for m in self.miners:
            m.kill(signal.SIGTERM, wait=30)
        self.miners = []

    def count_devnet_blocks(self, before):
        try:
            self.report["blocks_mined"] += max(0, self.nodes[0]("getblockcount") - before)
        except Exception:
            pass

    # ---- setup -----------------------------------------------------------------------------

    def setup(self):
        for n in self.nodes:
            n.proc.start()
            self.wait(f"node{n.i} up", 60, n.up)
        self.wallet.start()
        self.wait("wallet up", 60, lambda: self.w("getwalletinfo") is not None)
        if not self.w("getwalletinfo").get("loaded"):
            self.w("createwallet", PASSWORD)
        self.address = self.w("getnewaddress", "chaos")
        if self.net == "regtest":
            self.nodes[0]("generatetoaddress", 110, self.address)
            self.report["blocks_mined"] += 110
        else:
            for _ in range(2):
                self.mine_one(self.nodes[0])
        self.converge(start=True)

    # ---- activity --------------------------------------------------------------------------

    def running(self):
        return [n for n in self.nodes if n.proc.alive() and n.up()]

    def activity(self, secs):
        end = time.time() + secs
        if self.net != "regtest":
            before = self.nodes[0]("getblockcount") if self.nodes[0].up() else 0
            self.start_miners()
        while time.time() < end:
            live = self.running()
            if self.net == "regtest" and live and self.rng.random() < 0.7:
                try:
                    self.rng.choice(live)("generatetoaddress", 1, self.address)
                    self.report["blocks_mined"] += 1
                except Exception:
                    pass
            if self.rng.random() < 0.4 and self.nodes[0].proc.alive():
                try:
                    self.w("unlock", PASSWORD, 60)
                    self.w("send", self.w("getnewaddress"), f"{self.rng.randint(1, 500) / 100:.2f}")
                    self.report["payments"] += 1
                except Exception:
                    pass   # no mature coins yet, node 0 busy or isolated: the next one will do
            time.sleep(self.rng.uniform(0.3, 1.2))
        if self.net != "regtest":
            self.stop_miners()
            self.count_devnet_blocks(before)

    # ---- faults ----------------------------------------------------------------------------

    def fault(self, kind):
        others = [n for n in self.nodes[1:] if n.damage is None or kind not in ("corrupt", "tornwrite")]
        if kind == "isolate":
            k = self.rng.randint(1, max(1, len(self.nodes) - 2))
            hit = self.rng.sample(self.nodes, k)
            for n in hit:
                n("setnetworkactive", False)
                n.isolated = True
            return f"isolated {[n.i for n in hit]}"
        if kind == "kill":
            n = self.rng.choice(self.nodes[1:])
            n.proc.kill(signal.SIGKILL)
            return f"kill -9 node{n.i}"
        if kind == "restart":
            n = self.rng.choice(self.nodes[1:])
            n.proc.kill(signal.SIGTERM, wait=60)
            n.proc.start()
            return f"restarted node{n.i}"
        if kind == "churn":
            dropped = 0
            for n in self.running():
                peers = n("getpeerinfo")
                if peers:
                    try:
                        n("disconnectnode", self.rng.choice(peers)["addr"])
                        dropped += 1
                    except RpcError:
                        pass
            return f"dropped {dropped} connections"
        if kind == "diskfull":
            n = self.rng.choice(self.nodes[1:])
            n.proc.kill(signal.SIGTERM, wait=60)
            biggest = max((f.stat().st_size for f in n.dir.rglob("*") if f.is_file()), default=0)
            n.proc.start(fsize=biggest + 8 * 1024)
            return f"node{n.i} restarted with files capped at {biggest + 8 * 1024} bytes"
        if kind in ("corrupt", "tornwrite"):
            n = self.rng.choice(others or self.nodes[1:])
            return self.damage(n, kind)
        if kind == "byzantine":
            return self.byzantine()
        raise ValueError(kind)

    def damage(self, n, kind):
        n.proc.kill(signal.SIGTERM, wait=60)
        data = n.dir / self.net
        blocks = sorted((data / "blocks").glob("*.dat"))
        if kind == "corrupt":
            files = [f for f in blocks if f.stat().st_size > 0]
            if self.a.corrupt_files == "all" or not files:
                files.append(data / "chain.redb")
            f = self.rng.choice(files)
            flips = flip_bytes(f, self.rng, self.rng.randint(1, 8))
            what = {"node": n.i, "kind": kind, "file": f.name, "size": f.stat().st_size,
                    "flips": [[o, f"{a:02x}", f"{b:02x}"] for o, a, b in flips]}
            text = f"node{n.i}: {len(flips)} bytes flipped in {f.name} ({f.stat().st_size} bytes)"
        else:
            newest = {}
            for f in blocks:
                if f.stat().st_size >= 12:
                    newest[f.name[:3]] = f   # sorted, so the last of each prefix wins
            choices = [newest[k] for k in ("blk", "blk", "rev") if k in newest]
            if not choices:
                n.proc.start()
                return f"node{n.i}: no flat file to tear"
            f = self.rng.choice(choices)
            cut = truncate_last_record(f, self.rng)
            if cut is None:
                n.proc.start()
                return f"node{n.i}: {f.name} holds no whole record"
            what = {"node": n.i, "kind": kind, "file": f.name, "size_before": cut[0], "size_after": cut[1]}
            text = f"node{n.i}: last record of {f.name} cut from {cut[0]} to {cut[1]} bytes"
        n.damage, n.damaged_round = what, self.round
        n.proc.start()
        return text

    def byzantine(self):
        live = self.running()
        if not live:
            return "byzantine: no running node"
        n = self.rng.choice(live)
        kind = self.rng.choice(BYZANTINE_KINDS)
        ip = f"127.0.0.{self.next_byz}"
        self.next_byz = 2 + (self.next_byz - 1) % 250
        self.byz_ips.add(ip)
        entry = {"round": self.round, "node": n.i, "from": ip, "kind": kind}
        try:
            tip = n("getbestblockhash")
            tip_raw = bytes.fromhex(n("getblock", tip, 0))
            height = n("getblockcount")
            if height >= 1:
                parent_height = height
                anchor_time = struct.unpack_from("<Q", self.header_of(n, 1), 100)[0]
                expected = asert_bits(self.net, parent_height, struct.unpack_from("<Q", tip_raw, 100)[0],
                                      anchor_time)
            else:
                expected = NETWORKS[self.net]["genesis_bits"]
            command, payload = byzantine_payload(kind, self.net, tip_raw, tip, expected, self.rng)
            peer = RawPeer(ip, n.p2pport, NETWORKS[self.net]["magic"])
            if not peer.handshake(n.p2pport):
                peer.close()
                entry["result"] = "handshake failed"
                self.violation(f"byzantine {kind} from {ip}: node{n.i} did not complete the handshake")
                self.report["byzantine"].append(entry)
                return f"byzantine {kind} from {ip} to node{n.i}: no handshake"
            peer.send(command, payload)
            closed = False
            end = time.time() + 15
            while time.time() < end and not closed:
                closed = "CLOSED" in peer.read(1)
            peer.close()
            banned = False
            end = time.time() + 10
            while time.time() < end and not banned:
                banned = any(b["address"].split("/")[0] == ip for b in n("listbanned"))
                if not banned:
                    time.sleep(0.5)
            again = RawPeer(ip, n.p2pport, NETWORKS[self.net]["magic"])
            again.send("version", version_payload(n.p2pport))
            reply = again.read(5)
            again.close()
            refused = "CLOSED" in reply and "verack" not in reply
        except (OSError, RpcError, RuntimeError) as e:
            entry["result"] = f"error: {e}"
            self.report["byzantine"].append(entry)
            self.violation(f"byzantine {kind} from {ip} to node{n.i}: {e}")
            return f"byzantine {kind}: {e}"
        entry.update({"disconnected": closed, "banned": banned, "reconnect_refused": refused})
        self.report["byzantine"].append(entry)
        if not (closed and banned and refused):
            self.violation(f"byzantine {kind} from {ip} to node{n.i}: disconnected {closed}, "
                           f"banned {banned}, reconnection refused {refused}")
        return (f"byzantine {kind} from {ip} to node{n.i}: disconnected {closed}, banned {banned}, "
                f"reconnection refused {refused}")

    def header_of(self, n, height):
        return bytes.fromhex(n("getblock", n("getblockhash", height), 0))[:120]

    # ---- damaged nodes ---------------------------------------------------------------------

    def refused_cleanly(self, n):
        """A damaged node that exited by itself: clean if it exited with an error status (not a signal)
        and its log since the start has no panic."""
        code = n.proc.p.returncode
        log = n.proc.log_since_start()
        if "panicked" in log or code is None or code <= 0:
            return False, f"exit {code}{', panicked' if 'panicked' in log else ''}"
        errors = [l for l in log.splitlines() if "ERROR" in l or "error" in l.lower()]
        return True, (errors[-1].strip()[-300:] if errors else f"exit {code}, no error line")

    def wipe(self, n, why):
        n.proc.kill(signal.SIGTERM, wait=60)
        shutil.rmtree(n.dir / self.net, ignore_errors=True)
        n.proc.start()
        self.say(f"node{n.i}: wiped ({why}); it syncs again from its peers")
        n.damage = None

    def record_damage(self, n, outcome, detail):
        entry = dict(n.damage or {})
        entry.update({"round": n.damaged_round, "outcome": outcome, "detail": detail})
        self.report["damage"].append(entry)
        self.say(f"node{n.i} ({entry.get('kind')} {entry.get('file')}): {outcome}: {detail}")

    def scan_blocks(self, n):
        """Every block of n's active chain against node 0's bytes. ('same', h) | ('refused', msg) |
        ('different', msg). Only an error answer of n itself is a refusal; no answer at all (OSError: a
        timeout, a refused or reset connection) is raised to the caller, and so is any error of node 0."""
        ref = self.nodes[0]
        try:
            height = n("getblockcount")
        except RpcError as e:
            return "refused", f"getblockcount: {e}"
        for h in range(height + 1):
            try:
                hsh = n("getblockhash", h)
                mine = n("getblock", hsh, 0, timeout=60)
            except RpcError as e:
                return "refused", f"getblock at height {h}: {e}"
            theirs = ref("getblock", hsh, 0, timeout=60)
            if mine != theirs:
                return "different", f"block {hsh} at height {h}: other bytes than node 0's"
            if sha256d(bytes.fromhex(mine)[:120]).hex() != hsh:
                return "different", f"block {hsh} at height {h}: its header does not hash to it"
        return "same", height

    # ---- healing ---------------------------------------------------------------------------

    def heal(self):
        for n in self.nodes:
            # A node that stopped on its full disk is the diskfull fault's, not the damage's.
            if (not n.proc.alive() and n.damage is not None and not n.proc.expected_down
                    and not n.proc.stopped_on_full_disk()):
                self.judge_damaged_exit(n)
                continue
            # Dead (killed, or stopped by its full disk) or still capped: start it plainly.
            if not n.proc.alive() or self._capped(n):
                n.proc.kill(signal.SIGTERM, wait=60)
                n.proc.start()
        for n in self.nodes:
            try:
                self.wait(f"node{n.i} up after healing", 120, n.up)
            except TimeoutError:
                if n.damage is None:
                    raise
                self.record_damage(n, "VIOLATION", "no RPC answer for 120 s after the damage (hung)")
                self.violation(f"node{n.i} damaged by {n.damage['kind']} hung")
                self.wipe(n, "hung")
                self.wait(f"node{n.i} up after wiping", 120, n.up)
            if n.isolated:
                n("setnetworkactive", True)
                n.isolated = False
        if not self.wallet.alive():
            self.violation("the wallet service died")
            self.wallet.start()

    def judge_damaged_exit(self, n):
        """A damaged node that exited by itself: a refusal if clean, else a violation; wiped either way."""
        clean, detail = self.refused_cleanly(n)
        if clean:
            self.record_damage(n, "refused (stopped with an error)", detail)
        else:
            self.record_damage(n, "VIOLATION", f"stopped without a clean error: {detail}")
            self.violation(f"node{n.i} damaged by {n.damage['kind']} stopped uncleanly: {detail}")
        self.wipe(n, "refused")

    def check_exits(self, when, final=False):
        """Invariant 4 at a moment no fault is in flight: before each fault (which could kill or restart a
        node that had died, hiding the death) and after the last round. A damaged node's exit is judged as
        in heal(); a full-disk stop is the diskfull fault's own outcome."""
        for n in self.nodes:
            if n.proc.alive() or n.proc.expected_down or n.proc.stopped_on_full_disk():
                continue
            if n.damage is not None:
                self.judge_damaged_exit(n)
            else:
                self.violation(f"node{n.i} died on its own {when} (exit {n.proc.p.returncode})")
        if final and not self.wallet.alive() and not self.wallet.expected_down:
            self.violation(f"the wallet service died {when}")

    def _capped(self, n):
        try:
            limit = Path(f"/proc/{n.proc.p.pid}/limits").read_text()
            line = next(l for l in limit.splitlines() if l.startswith("Max file size"))
            return "unlimited" not in line
        except (OSError, StopIteration):
            return False

    def check_damaged(self):
        """After convergence: each node damaged this round is scanned against node 0 (invariant 6)."""
        for n in self.nodes:
            if n.damage is None or n.damaged_round != self.round:
                continue
            if self.utxo.get(n.i) != self.utxo.get(0):
                # The same tip with another UTXO set, and the node running as if nothing happened.
                self.record_damage(n, "VIOLATION", f"silent wrong state: the tip of the others, a different UTXO "
                                   f"set ({self.utxo.get(n.i, ('', ''))[1][:16]} against node 0's "
                                   f"{self.utxo.get(0, ('', ''))[1][:16]}), no error")
                continue
            try:
                verdict, detail = self.scan_blocks(n)
            except OSError as e:
                # No answer (a timeout, a refused or reset connection): never a refusal by itself
                # (invariant 6). Dead: judged by its exit, as in heal(). Running: it hangs, a violation.
                if n.proc.settled_alive():
                    verdict, detail = "hung", f"no answer while scanning its blocks ({type(e).__name__}: {e})"
                else:
                    verdict, detail = "stopped", None
            if verdict == "stopped":
                before = len(self.report["violations"])
                self.judge_damaged_exit(n)   # records and wipes
                if len(self.report["violations"]) == before:
                    self.wait(f"node{n.i} up after wiping", 120, n.up)
                    if self.converge() is None:
                        return
            elif verdict == "same":
                # Recovered as far as anything can see now. Undo data and database pages no RPC reads can
                # still be damaged, so the node stays marked: a later clean stop with an error is a refusal.
                self.record_damage(n, "recovered", f"all {detail + 1} blocks identical to node 0's, same UTXO set")
            elif verdict == "refused":
                self.record_damage(n, "refused (on read)", detail)
                self.wipe(n, "refused on read")
                self.wait(f"node{n.i} up after wiping", 120, n.up)
                if self.converge() is None:
                    return
            elif verdict == "hung":
                self.record_damage(n, "VIOLATION", detail)
                self.violation(f"node{n.i} damaged by {n.damage['kind']} hung: {detail}")
                self.wipe(n, "hung")
            else:
                self.record_damage(n, "VIOLATION", detail)
                self.violation(f"node{n.i} serves a wrong block after {n.damage['kind']}: {detail}")

    # ---- invariants ------------------------------------------------------------------------

    def violation(self, text):
        self.say(f"VIOLATION: {text}")
        self.report["violations"].append(text)

    def converge(self, start=False):
        """All nodes on one tip. Two branches of equal work stay split by design ([CHAIN-1]: the
        first seen wins a tie), so if they have not met after 15 s one more block breaks the tie."""
        t0 = time.time()
        one_tip = lambda: len({n("getbestblockhash") for n in self.nodes}) == 1   # noqa: E731
        try:
            while True:
                try:
                    self.wait("one tip", min(15, self.a.converge), one_tip)
                    break
                except TimeoutError:
                    if time.time() - t0 > self.a.converge:
                        raise
                    miner = self.rng.choice(self.nodes)
                    try:
                        self.mine_one(miner)
                    except (OSError, RpcError, TimeoutError) as e:
                        # A node that cannot mine is itself a finding; keep waiting for one tip.
                        self.say(f"tie-break block on node{miner.i} failed: {e}")
                        self.report.setdefault("tie_break_errors", []).append(f"node{miner.i}: {e}")
                        continue
                    self.report["tie_breaks"] = self.report.get("tie_breaks", 0) + 1
        except TimeoutError:
            tips = {}
            for n in self.nodes:
                try:
                    tips[f"node{n.i}"] = (n("getblockcount"), n("getbestblockhash")[:16])
                except Exception as e:
                    tips[f"node{n.i}"] = str(e)
            self.violation(f"no single tip after {self.a.converge} s: {tips}")
            return None
        took = time.time() - t0
        infos = [n("gettxoutsetinfo", timeout=120) for n in self.nodes]
        self.utxo = {n.i: (i["bestblock"], i["hash_serialized"]) for n, i in zip(self.nodes, infos)}
        if len(set(self.utxo.values())) != 1:
            self.violation("UTXO sets differ: " + ", ".join(
                f"node{n.i} {i['height']} {i['hash_serialized'][:16]}" for n, i in zip(self.nodes, infos)))
        for n in self.nodes:
            banned = [b for b in n("listbanned") if b["address"].split("/")[0] not in self.byz_ips]
            if banned:
                self.violation(f"node{n.i} banned {banned}")
        if self.net != "regtest":
            self.check_asert()
        return {"converged_s": round(took, 1), "height": infos[0]["height"], "txouts": infos[0]["txouts"]}

    def check_asert(self):
        """Invariant 8: each block's bits against asert_bits, on node 0's active chain."""
        n = self.nodes[0]
        height = n("getblockcount")
        if height < 1:
            return
        headers = {}

        def hdr(h):
            if h not in headers:
                hsh = n("getblockhash", h)
                j = n("getblockheader", hsh)
                headers[h] = (hsh, j["time"], int(j["bits"], 16) if isinstance(j["bits"], str) else j["bits"])
            return headers[h]

        anchor_time = hdr(1)[1]
        stats = self.report.setdefault("asert", {"blocks_checked": 0, "bits_seen": []})
        for h in range(1, height + 1):
            hsh, _, bits = hdr(h)
            if self.asert_checked.get(hsh) == bits:
                continue
            want = NETWORKS[self.net]["genesis_bits"] if h == 1 else asert_bits(self.net, h - 1, hdr(h - 1)[1],
                                                                                anchor_time)
            if bits != want:
                self.violation(f"block {hsh} at height {h}: bits {bits:08x}, ASERT gives {want:08x}")
                return
            self.asert_checked[hsh] = bits
            stats["blocks_checked"] += 1
            if f"{bits:08x}" not in stats["bits_seen"]:
                stats["bits_seen"].append(f"{bits:08x}")
        first, last = hdr(1), hdr(height)
        stats["height"] = height
        stats["difficulty_vs_genesis_ppm"] = (target_from_compact(NETWORKS[self.net]["genesis_bits"]) * 10 ** 6
                                              // target_from_compact(last[2]))
        if height > 1:
            stats["mean_block_time_s"] = round((last[1] - first[1]) / (height - 1), 1)

    def logs_clean(self):
        self.report["write_failures"] = 0
        for f in self.dir.glob("*.log"):
            text = f.read_text(errors="replace")
            self.report["write_failures"] += text.count("os error 27")
            if "panicked" in text:
                self.violation(f"{f.name} contains a panic")
        stops = self.report.get("fatal_stops", 0)
        if self.report["write_failures"] > 200 * max(stops, 1):
            self.violation(f"{self.report['write_failures']} failed writes for {stops} fatal stops: "
                           "a failed write is being retried")

    # ---- run -------------------------------------------------------------------------------

    def run(self):
        self.setup()
        deadline = time.time() + 60 * self.a.minutes
        while (time.time() < deadline or self.plan) and not self.report["violations"]:
            self.check_exits("between rounds")
            if self.report["violations"]:
                break
            self.round += 1
            r = self.round
            kind = self.plan.pop(0) if self.plan else self.rng.choice(self.a.faults)
            what = self.fault(kind)
            self.report["faults"][kind] = self.report["faults"].get(kind, 0) + 1
            self.say(f"round {r}: {what}")
            try:
                self.round_body(what)
            except (OSError, RpcError, TimeoutError, KeyError) as e:
                self.violation(f"round {r}: the network did not recover: {type(e).__name__}: {e}")
        if not self.report["violations"]:   # a failed run stopped where it failed; nothing to add
            self.check_exits("after the last round", final=True)
        self.logs_clean()
        return not self.report["violations"]

    def round_body(self, what):
        """Activity, then the checks of the module notes."""
        r = self.round
        self.activity(self.rng.uniform(5, 20))
        for n in self.nodes:
            if n.proc.stopped_on_full_disk():
                self.report["fatal_stops"] = self.report.get("fatal_stops", 0) + 1
            elif not n.proc.alive() and not n.proc.expected_down and n.damage is None:
                self.violation(f"node{n.i} died on its own (exit {n.proc.p.returncode})")
        self.heal()
        result = self.converge()
        if result:
            self.check_damaged()
            self.say(f"round {r}: converged in {result['converged_s']} s at height {result['height']}, "
                     f"{result['txouts']} coins, same UTXO set everywhere")
            self.report["rounds"].append({"fault": what, **result})
        else:
            for n in self.nodes:
                if n.damage is not None and n.damaged_round == r:
                    self.record_damage(n, "VIOLATION", "running, but the nodes did not reach one tip with it")

    def stop(self):
        self.stop_miners()
        for p in [self.wallet] + [n.proc for n in self.nodes]:
            p.kill(signal.SIGTERM, wait=60)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--minutes", type=float, default=20)
    ap.add_argument("--nodes", type=int, default=5)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--network", choices=sorted(NETWORKS), default="regtest")
    ap.add_argument("--faults", default=",".join(ALL_FAULTS),
                    help=f"comma-separated faults to draw from (default: all of {','.join(ALL_FAULTS)})")
    ap.add_argument("--each-fault-once", action="store_true",
                    help="the first rounds inject every listed fault once (order fixed by --seed), and the run "
                    "goes on past --minutes until they all ran; random draws follow")
    ap.add_argument("--corrupt-files", choices=["all", "flat"], default="all",
                    help="corrupt: all = block and undo files and chain.redb; flat = block and undo files only")
    ap.add_argument("--miners", type=int, default=2, help="devnet: ltr-miner processes while mining")
    ap.add_argument("--miner-threads", type=int, default=1, help="devnet: threads per ltr-miner")
    ap.add_argument("--miner-bin", help="devnet: the ltr-miner to run (default: BIN/ltr-miner; a release "
                    "build: an unoptimised one is far too slow for devnet difficulty)")
    ap.add_argument("--bin", default=str(ROOT / "target" / "debug"))
    ap.add_argument("--dir", default=str(ROOT / "target" / "chaos"))
    # Below Linux's ephemeral range (32768–60999): an outgoing connection can hold a port in it.
    ap.add_argument("--base-port", type=int, default=28500)
    ap.add_argument("--log", default="info", help="the nodes' log filter, e.g. debug,redb=info")
    ap.add_argument("--converge", type=float, default=120, help="seconds allowed to agree after a fault")
    a = ap.parse_args()
    a.faults = [f.strip() for f in a.faults.split(",") if f.strip()]
    unknown = [f for f in a.faults if f not in ALL_FAULTS]
    if unknown or not a.faults:
        ap.error(f"unknown faults {unknown}; choose from {','.join(ALL_FAULTS)}")
    if a.nodes < 3:
        ap.error("--nodes must be at least 3")
    if a.network == "devnet" and a.converge < 300:
        a.converge = 300   # a tie-break block takes a real miner tens of seconds
    c = Chaos(a)
    ok = False
    try:
        ok = c.run()
    finally:
        c.stop()
        r = c.report
        r["passed"] = ok
        (c.dir / "report.json").write_text(json.dumps(r, indent=2) + "\n")
        outcomes = {}
        for d in r["damage"]:
            outcomes[d["outcome"]] = outcomes.get(d["outcome"], 0) + 1
        c.say(f"{'PASSED' if ok else 'FAILED'}: {len(r['rounds'])} rounds, faults {r['faults']}, "
              f"{r['blocks_mined']} blocks mined, {r['payments']} payments, damage outcomes {outcomes}, "
              f"{len(r['byzantine'])} byzantine peers; report {c.dir / 'report.json'}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
