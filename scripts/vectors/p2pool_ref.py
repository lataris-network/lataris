#!/usr/bin/env python3
"""Independent reference for the share chain of docs/design/p2pool.md (Stage 1, section 18.10) and for the messages
of its network (Stage 2, section 8.2; testdata/p2pool/messages.json, checked by tests/messages.rs).

Written from the design document alone (sections 5, 6 and 17), not from the Rust code of crates/ltr-p2pool. The
chain's primitives it needs come from the other references here: encodings and the merkle tree from spec_ref.py,
compact targets and ASERT from consensus_ref.py. Its output, testdata/p2pool/p2pool.json, is checked by
crates/ltr-p2pool/tests/vectors.rs; where the two disagree, one of them misreads the document.

    python3 -I scripts/vectors/p2pool_ref.py           # writes testdata/p2pool/p2pool.json
    python3 -I scripts/vectors/p2pool_ref.py --check   # recomputes it, compares, and runs the self-tests

The design is a proposal, not a rule of Lataris: nothing here is a consensus rule.
"""
import hashlib
import importlib.util
import json
import pathlib
import struct
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "testdata" / "p2pool" / "p2pool.json"
OUT_NET = ROOT / "testdata" / "p2pool" / "messages.json"


def _load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


spec = _load("spec_ref")
cons = _load("consensus_ref")

tagged, compact, var_bytes, u32, u64 = spec.tagged, spec.compact, spec.var_bytes, spec.u32, spec.u64


def i32(n):
    return n.to_bytes(4, "little", signed=True)


def u8(n):
    return bytes([n])


def u16(n):
    return struct.pack("<H", n)


# ---------------------------------------------------------------------------------------------------------------
# Section 17: parameters, their encoding and the chain id
# ---------------------------------------------------------------------------------------------------------------

FLOOR_BITS = 0x1F00FFFF
LOCK_VERSIONS = [0x01, 0x02, 0x05]
MAX_TXS = 4_096
MAX_BRANCH = 12
MAX_MESSAGE = 1_219            # the largest share
MIN_ITEM, MAX_ITEM = 37, 100   # the coinbase witness item
MAX_UNCLES = 4
MEDIAN_SHARES = 11
K_STEPS = [4, 2]


def params(genesis_bits):
    return {"version": 3, "spacing": 10, "half_life": 1_800, "gap_limit": 1_800, "ahead_limit": 86_400,
            "floor_bits": FLOOR_BITS, "genesis_bits": genesis_bits, "window": 4_320, "median_shares": MEDIAN_SHARES, "max_uncles": 4, "uncle_depth": 3,
            "penalty_divisor": 5, "k": 64, "k_steps": K_STEPS, "pot_floor": 50_000, "future_limit": 60,
            "main_parent_depth": 10, "lock_versions": LOCK_VERSIONS, "start": None}


def encode_params(p):
    return (u8(p["version"]) + u32(p["spacing"]) + u32(p["half_life"]) + u32(p["gap_limit"])
            + u32(p["ahead_limit"]) + u32(p["floor_bits"]) + u32(p["genesis_bits"]) + u64(most_behind(p)) + u32(p["window"])
            + u8(p["median_shares"]) + u8(p["max_uncles"]) + u8(p["uncle_depth"]) + u8(p["penalty_divisor"])
            + u16(p["k"]) + bytes(p["k_steps"]) + u64(p["pot_floor"]) + u32(p["future_limit"])
            + u8(p["main_parent_depth"]) + u16(MAX_TXS) + var_bytes(bytes(p["lock_versions"]))
            + (u8(0) if p["start"] is None else u8(1) + u32(p["start"][0]) + p["start"][1]))


def chain_id(network_genesis, p):
    return tagged("LTR/p2pchain", network_genesis + encode_params(p))


def genesis_bits_for_rate(r0):
    """Section 5.3: compact(floor(2^256 / (10 R0)) - 1), or the floor below 6,554 H/s."""
    floor = cons.target_from_compact(FLOOR_BITS)
    if r0 < 6_554:
        return FLOOR_BITS
    t = (1 << 256) // (10 * r0) - 1
    return FLOOR_BITS if t > floor else cons.compact_from_target(t)


# ---------------------------------------------------------------------------------------------------------------
# Section 5.1 and 5.2: encodings, the commitment and the witness item
# ---------------------------------------------------------------------------------------------------------------

def enc_lock(version, program):
    """A payout lock's 34-byte encoding: version, length 0x20, program."""
    return u8(version) + var_bytes(program)


def enc_share_data(d):
    return (u8(d["version"]) + d["parent"] + u64(d["height"]) + compact(len(d["uncles"])) + b"".join(d["uncles"])
            + d["payout"] + u64(d["coinbase_value"]) + u32(d["share_bits"]) + i32(d["behind"])
            + u64(d["latest_time"]))


def enc_header(h):
    return (u32(h["version"]) + h["prev"] + h["merkle_root"] + h["witness_root"] + u64(h["time"]) + u32(h["bits"])
            + u64(h["nonce"]))


def enc_share(s):
    return (enc_header(s["header"]) + enc_share_data(s["data"]) + var_bytes(s["cb_witness"])
            + compact(len(s["txid_branch"])) + b"".join(s["txid_branch"])
            + compact(len(s["wtxid_branch"])) + b"".join(s["wtxid_branch"]))


def commitment(cid, data_bytes):
    return tagged("LTR/p2pshare", cid + data_bytes)


def witness_item(cid, data_bytes, extranonce):
    return b"LTRP" + b"\x01" + commitment(cid, data_bytes) + extranonce


class Bad(Exception):
    pass


class Rd:
    def __init__(self, b):
        self.b, self.i = b, 0

    def take(self, n):
        if self.i + n > len(self.b):
            raise Bad("short")
        out = self.b[self.i:self.i + n]
        self.i += n
        return out

    def int(self, n):
        return int.from_bytes(self.take(n), "little")

    def cs(self):
        first = self.int(1)
        if first < 0xFD:
            return first
        n, low = {0xFD: (2, 0xFD), 0xFE: (4, 0x10000), 0xFF: (8, 0x100000000)}[first]
        v = self.int(n)
        if v < low:
            raise Bad("non-minimal compact size")
        return v


def dec_share_data(r):
    d = {"version": r.int(1)}
    if d["version"] != 1:
        raise Bad("version")
    d["parent"] = r.take(32)
    d["height"] = r.int(8)
    n = r.cs()
    if n > MAX_UNCLES:
        raise Bad("uncles")
    d["uncles"] = [r.take(32) for _ in range(n)]
    if any(a >= b for a, b in zip(d["uncles"], d["uncles"][1:])):
        raise Bad("uncles not ascending")
    version = r.int(1)
    if version not in LOCK_VERSIONS:
        raise Bad("lock version")
    if r.cs() != 32:
        raise Bad("program length")
    d["payout"] = u8(version) + b"\x20" + r.take(32)
    d["coinbase_value"] = r.int(8)
    if d["coinbase_value"] == 0:
        raise Bad("coinbase value")
    d["share_bits"] = r.int(4)
    d["behind"] = int.from_bytes(r.take(4), "little", signed=True)
    d["latest_time"] = r.int(8)
    return d


def dec_share(b):
    if len(b) > MAX_MESSAGE:
        raise Bad("message too large")
    r = Rd(b)
    hb = r.take(120)
    h = {"version": int.from_bytes(hb[0:4], "little"), "prev": hb[4:36], "merkle_root": hb[36:68],
         "witness_root": hb[68:100], "time": int.from_bytes(hb[100:108], "little"),
         "bits": int.from_bytes(hb[108:112], "little"), "nonce": int.from_bytes(hb[112:120], "little")}
    s = {"header": h, "data": dec_share_data(r)}
    n = r.cs()
    if not MIN_ITEM <= n <= MAX_ITEM:
        raise Bad("witness item length")
    s["cb_witness"] = r.take(n)
    branches = []
    for _ in range(2):
        n = r.cs()
        if n > MAX_BRANCH:
            raise Bad("branch length")
        branches.append([r.take(32) for _ in range(n)])
    if len(branches[0]) != len(branches[1]):
        raise Bad("branches differ")
    s["txid_branch"], s["wtxid_branch"] = branches
    if r.i != len(b):
        raise Bad("trailing bytes")
    return s


# ---------------------------------------------------------------------------------------------------------------
# Section 5.3: the share target and a share's weight
# ---------------------------------------------------------------------------------------------------------------

def weight(bits):
    return (1 << 256) // (cons.target_from_compact(bits) + 1)


_BEHIND = {}


def most_behind(p):
    """D: the least whole number of seconds behind the schedule at which section 5.3's formula gives the floor's target."""
    key = (p["genesis_bits"], p["floor_bits"], p["half_life"])
    if key not in _BEHIND:
        genesis, floor = cons.target_from_compact(key[0]), cons.target_from_compact(key[1])
        d = 0
        while cons.asert(genesis, floor, 0, p["spacing"], p["half_life"], 1, d) < floor:
            d += 1
        _BEHIND[key] = d
    return _BEHIND[key]


def limits(p):
    """Section 5.3: -A and D, the least and the most that a share above height 1 can be behind its schedule."""
    return -p["ahead_limit"], most_behind(p)


def first_carries(p, time):
    """What the share at height 1 carries, with its own header's time."""
    return p["spacing"], time


def schedule_after(p, carried, height, time, header_bits):
    """The (behind, latest_time) of a child, from its parent's, the parent's height and its header's time and bits."""
    behind, before = carried
    latest = max(before, time)
    alone, _ = asert_and_share_bits(p, carried, height, header_bits)
    at_the_ceiling = cons.target_from_compact(alone) < cons.target_from_compact(header_bits)
    behind += min(latest - before, p["gap_limit"]) - (0 if at_the_ceiling else p["spacing"])
    least, most = limits(p)
    return max(least, min(most, behind)), latest


def share_bits(p, carried, height, header_bits):
    return asert_and_share_bits(p, carried, height, header_bits)[1]


def asert_and_share_bits(p, carried, height, header_bits):
    """For the share at `height`, which carries (behind, latest_time): ASERT's bits (after the floor) and the share's bits
    (after the ceiling)."""
    if height == 1:
        asert_bits = p["genesis_bits"]
    else:
        # time_delta is how far it is behind, and height_delta 0.
        t = cons.asert(cons.target_from_compact(p["genesis_bits"]), cons.target_from_compact(p["floor_bits"]),
                       0, p["spacing"], p["half_life"], 1, carried[0], 1)
        asert_bits = cons.compact_from_target(t)
    # The ceiling, after the floor, at every height (the first share included).
    if cons.target_from_compact(asert_bits) < cons.target_from_compact(header_bits):
        return asert_bits, header_bits
    return asert_bits, asert_bits


def median_time(times):
    """Section 5.6: P and its up to 10 ancestors of height 1 or more; of n sorted values, element n / 2."""
    s = sorted(times[-MEDIAN_SHARES:])
    return s[len(s) // 2]


# ---------------------------------------------------------------------------------------------------------------
# Section 5.4 and 6.1: credits and the window
# ---------------------------------------------------------------------------------------------------------------

def credits(lock, w, uncles, divisor):
    """What one main-line share adds to every window that holds it: its weight, and for each uncle (lock, w)
    w - floor(w / divisor) to the uncle's lock and floor(w / divisor) to the naming share's lock."""
    out = [(lock, w)]
    for ulock, uw in uncles:
        out.append((ulock, uw - uw // divisor))
        out.append((lock, uw // divisor))
    return out


def window(main_line, divisor):
    acc = {}
    for s in main_line:
        for lock, w in credits(s["lock"], s["weight"], s["uncles"], divisor):
            acc[lock] = acc.get(lock, 0) + w
    return acc


# ---------------------------------------------------------------------------------------------------------------
# Section 6.2 to 6.4: K_eff, the split and the lottery
# ---------------------------------------------------------------------------------------------------------------

def k_eff(k, blocks, mh_parent, mh_oldest):
    m = max(1, mh_parent - mh_oldest + 1)
    if K_STEPS[0] * blocks <= m:
        return k
    if K_STEPS[1] * blocks <= m:
        return k // 2
    return k // 4


def split(cid, parent_id, win, finder, w_s, v, keff, pot_floor):
    """Returns the outputs [(lock, amount)] in their order, and the intermediate values."""
    info = {}
    if win is None:                                    # the parent is the genesis
        return [(finder, v)], info
    w_par = sum(win.values())
    big_w = w_par + w_s
    amt = {finder: v * w_s // big_w}
    direct = sorted(l for l, w in win.items() if w * keff >= w_par)
    for l in direct:
        amt[l] = amt.get(l, 0) + v * win[l] // big_w
    pot = sorted(l for l in win if l not in direct)
    w_p = sum(win[l] for l in pot)
    p_pot = v - sum(amt.values())
    assert p_pot >= 0
    info.update(w_par=w_par, w=big_w, direct=len(direct), pot=len(pot), w_p=w_p, p_pot=p_pot)
    if not pot or p_pot < pot_floor:
        amt[finder] += p_pot
    else:
        k = -(-w_p * keff // w_par)
        seed = tagged("LTR/p2plottery", cid + parent_id)
        u = int.from_bytes(seed, "big") % w_p
        order = sorted(pot, key=lambda l: (tagged("LTR/p2plotorder", seed + l), l))
        info.update(k=k, seed=seed.hex(), u=u)
        starts, c = [], 0
        for l in order:
            starts.append((c, c + win[l], l))
            c += win[l]
        for j in range(k):
            pos = (j * w_p + u) // k
            pay = p_pot * (j + 1) // k - p_pot * j // k
            lock = next(l for a, b, l in starts if a <= pos < b)
            amt[lock] = amt.get(lock, 0) + pay
    outs = sorted(((l, a) for l, a in amt.items() if a > 0), key=lambda o: (-o[1], o[0]))
    assert sum(a for _, a in outs) == v
    return outs, info


# ---------------------------------------------------------------------------------------------------------------
# Section 5.2, 6.2 and 6.3: the coinbase, the branches and template trimming
# ---------------------------------------------------------------------------------------------------------------

def value_is_enough(network, mh, value):
    """Section 5.7, rule 5: the block at main height `mh` pays at least its subsidy ([SUBSIDY-1])."""
    return value >= cons.subsidy(mh, network)


def coinbase(outputs, item, mh):
    return {"version": 1,
            "inputs": [{"txid": "00" * 32, "vout": 0xFFFFFFFF, "sequence": 0xFFFFFFFF, "witness": [item.hex()]}],
            "outputs": [{"value": a, "version": l[0], "program": l[2:].hex()} for l, a in outputs],
            "lock_time": mh}


def tx_weight(tx):
    base, wire = spec.enc_base(tx), spec.enc_wire(tx)
    return 3 * len(base) + len(wire)


def branch(leaves):
    """The first leaf's path to the root under the odd-carry tree: one sibling per level."""
    level, path = list(leaves), []
    while len(level) > 1:
        path.append(level[1])
        nxt = []
        for k in range(0, len(level), 2):
            pair = level[k:k + 2]
            nxt.append(tagged("LTR/merkle", pair[0] + pair[1]) if len(pair) == 2 else pair[0])
        level = nxt
    return path


def fold(leaf, path):
    h = leaf
    for s in path:
        h = tagged("LTR/merkle", h + s)
    return h


def trim(weights, coinbase_weight, max_weight):
    """How many of the template's transactions (in order) are kept."""
    total = coinbase_weight
    kept = 0
    for w in weights:
        n = kept + 2                                     # the coinbase, those kept, and this one
        if n > MAX_TXS or 4 * (120 + len(compact(n))) + total + w > max_weight:
            break
        total += w
        kept += 1
    return kept


# ---------------------------------------------------------------------------------------------------------------
# Deterministic inputs
# ---------------------------------------------------------------------------------------------------------------

class Gen:
    """Numbers from SHA-256 of a label and a counter: the same on every Python."""

    def __init__(self, label):
        self.label, self.n = label.encode(), 0

    def bytes(self, k):
        out = b""
        while len(out) < k:
            out += hashlib.sha256(self.label + self.n.to_bytes(8, "little")).digest()
            self.n += 1
        return out[:k]

    def below(self, m):
        return int.from_bytes(self.bytes(40), "big") % m

    def lock(self):
        return enc_lock(LOCK_VERSIONS[self.below(3)], self.bytes(32))


GENESIS = {"main": bytes.fromhex("75f5b57a0d93c2923dcaae0871db05f7d66de283978a38fb13a77ddd51df3278"),
           "testnet": bytes.fromhex("dbcd246cb4b8a7b5b1858684ec328938f49e3db4377e05397bdfd246aaeb9f66")}
TEST_R0 = 1_000_000           # the main chain's genesis_bits in these vectors only: R0 is not decided
PARAMS = {"main": params(genesis_bits_for_rate(TEST_R0)), "testnet": params(FLOOR_BITS)}


def h32(x):
    return x.hex()


def sample_data(g, uncles, cid_parent=None):
    us = sorted(g.bytes(32) for _ in range(uncles))
    return {"version": 1, "parent": cid_parent or g.bytes(32), "height": 1 + g.below(10 ** 6), "uncles": us,
            "payout": g.lock(), "coinbase_value": 1 + g.below(2 ** 63), "share_bits": 0x1F00FFFF,
            "behind": g.below(100_000) - 86_400, "latest_time": 1_798_300_000 + g.below(10 ** 6)}


def sample_share(g, uncles, depth, item_len=45):
    return {"header": {"version": 1, "prev": g.bytes(32), "merkle_root": g.bytes(32), "witness_root": g.bytes(32),
                       "time": 1_797_300_000 + g.below(10 ** 6), "bits": 0x1E00FFFF, "nonce": g.below(2 ** 64)},
            "data": sample_data(g, uncles), "cb_witness": g.bytes(item_len),
            "txid_branch": [g.bytes(32) for _ in range(depth)], "wtxid_branch": [g.bytes(32) for _ in range(depth)]}


def j_data(d):
    return {"version": d["version"], "parent": h32(d["parent"]), "height": d["height"],
            "uncles": [h32(u) for u in d["uncles"]], "payout": h32(d["payout"]),
            "coinbase_value": d["coinbase_value"], "share_bits": d["share_bits"], "behind": d["behind"],
            "latest_time": d["latest_time"]}


def schedule_steps():
    """Single steps of the schedule, from a parent to its child: where a limit or the gap begins to matter, one second to
    either side, and generated ones."""
    main, now, a = genesis_bits_for_rate(TEST_R0), 1_800_000_000, 86_400
    d = most_behind(params(main))
    hardest, easiest = 0x03000001, 0x2100FFFF
    rows = []

    def add(name, bits, height, behind, time, header_bits=hardest, latest=now):
        child = schedule_after(params(bits), (behind, latest), height, time, header_bits)
        rows.append({"name": name, "genesis_bits": bits, "header_bits": header_bits, "parent_height": height,
                     "behind": behind, "latest_time": latest, "time": time, "child": list(child)})
    h = 50_000
    for by in (-1, 0, 1):
        add(f"a gap of 1,800 s and {by}", main, h, 0, now + 1_800 + by)
        # The parent is so near its own limit that its child is at it, or a second to one side.
        add(f"as far behind as the floor needs and {by}", main, h, d - 10, now + 20 + by)
        add(f"a day ahead and {by}", main, h, 10 - a, now + by)
    # An older time than the latest one, with the parent at each limit: the latest one counts.
    add("an older time, as far behind as can be", main, h, d, now - 40)
    add("an older time, a day ahead", main, h, -a, now - 40)
    add("an older time, nine seconds from a day ahead", main, h, 9 - a, now - 40)
    add("a pause from a day ahead", main, h, -a, now + 200_000)
    add("a pause from as far behind as can be", main, h, d, now + 200_000)
    add("the floor from the first share on", FLOOR_BITS, h, 0, now + 33)
    # The first share is as far behind as the one that is due itself, whatever the limits of the others are.
    for bits, name in ((main, "the first share"), (FLOOR_BITS, "the first share at the floor")):
        add(f"{name}, its child", bits, 1, 10, now)
        add(f"{name}, at the ceiling", bits, 1, 10, now, easiest)
        add(f"{name}, at the ceiling, half an hour later", bits, 1, 10, now + 1_800, easiest)
    # The parent's main target against what its schedule alone asks for.
    alone = asert_and_share_bits(params(main), (700, now), h, hardest)[0]
    for by in (-1, 0, 1):
        add(f"main asks for what the schedule does, and {by}", main, h, 700, now + 10, alone + by)
        add(f"the first share, main asks for its target and {by}", main, 1, 10, now, main + by)
    for name, behind in (("on time", 0), ("a day ahead", -a), ("as far behind as can be", d)):
        add(f"at the ceiling, {name}", main, h, behind, now, easiest)
        add(f"at the ceiling, {name}, ten seconds later", main, h, behind, now + 10, easiest)
        add(f"at the ceiling, {name}, an older time", main, h, behind, now - 40, easiest)
        add(f"at the ceiling, {name}, after a pause", main, h, behind, now + 5_000, easiest)
    add("at the ceiling, at the floor from the first share on", FLOOR_BITS, h, 0, now + 33, easiest)
    add("the largest numbers", main, 2 ** 64 - 1, d, 2 ** 64 - 1, latest=2 ** 64 - 1)
    add("the longest gap", main, 2 ** 64 - 1, 0, 2 ** 64 - 1, latest=0)
    g = Gen("schedule steps")
    for i in range(60):
        bits = [FLOOR_BITS, main, 0x1E7FFFFF, 0x1C00FFFF][g.below(4)]
        height = [2, 3, 9_000, 200_000, 10 ** 8, 2 ** 40][g.below(6)] + g.below(5)
        lo, hi = limits(params(bits))
        behind = [lo, min(hi, lo + g.below(100)), hi, max(lo, hi - g.below(100)), lo + g.below(hi - lo + 1)][g.below(5)]
        time = now + [0, -g.below(9_000), 1, g.below(60), 1_800, 1_801 + g.below(100_000)][g.below(6)]
        own = asert_and_share_bits(params(bits), (behind, now), height, hardest)[0]
        above = own + (1 if own & 0x7FFFFF < 0x7FFFFF else -1)
        add(f"generated {i}", bits, height, behind, time, [hardest, own, above, easiest, 0x1E0FFFFF][g.below(5)])
    return rows


def vectors():
    out = {"_comment": "Generated by scripts/vectors/p2pool_ref.py from docs/design/p2pool.md alone. A design "
                       "proposal, not a rule of Lataris."}

    # 2. Identifiers.
    ids = []
    started = dict(PARAMS["testnet"], start=(123_456, Gen("ids/start").bytes(32)))
    for name, p in [*PARAMS.items(), ("testnet", started)]:
        cid = chain_id(GENESIS[name], p)
        g = Gen(f"ids/{name}")
        data = sample_data(g, 2, cid_parent=cid)
        data["height"] = 1
        db = enc_share_data(data)
        en = g.bytes(8)
        start = p["start"] and {"height": p["start"][0], "hash": h32(p["start"][1])}
        ids.append({"chain": name, "network_genesis": h32(GENESIS[name]), "genesis_bits": p["genesis_bits"],
                    "start": start,
                    "params": h32(encode_params(p)), "chain_id": h32(cid), "data": j_data(data),
                    "data_hex": h32(db), "commitment": h32(commitment(cid, db)), "extranonce": h32(en),
                    "witness_item": h32(witness_item(cid, db, en))})
    out["identifiers"] = ids
    out["genesis_bits"] = [{"r0": r, "bits": genesis_bits_for_rate(r)}
                           for r in [0, 1, 6_553, 6_554, 6_555, 65_537, TEST_R0, 10 ** 9, 10 ** 15]]

    # 1. Encodings: round trips (hex) and refusals.
    enc = []
    g = Gen("encodings")
    for uncles, depth, item in [(0, 0, 37), (4, 12, 100), (1, 1, 45), (2, 3, 45), (3, 2, 63)]:
        s = sample_share(g, uncles, depth, item)
        b = enc_share(s)
        assert enc_share(dec_share(b)) == b
        enc.append({"hex": h32(b), "id": h32(spec.sha256(spec.sha256(b[:120]))), "data": j_data(s["data"]),
                    "len": len(b)})
    out["encodings"] = enc

    bad = []
    base = sample_share(Gen("bad"), 2, 2)

    def refuse(name, mutate, raw=None):
        s = json.loads(json.dumps(base, default=lambda x: x.hex()))   # a deep copy, bytes as hex
        s = _unhex(s)
        mutate(s)
        b = raw(enc_share(s)) if raw else enc_share(s)
        try:
            dec_share(b)
        except Bad:
            bad.append({"name": name, "hex": h32(b)})
            return
        raise AssertionError(f"{name} decoded")

    refuse("version 2", lambda s: s["data"].__setitem__("version", 2))
    refuse("version 0", lambda s: s["data"].__setitem__("version", 0))
    refuse("5 uncles", lambda s: s["data"].__setitem__("uncles", sorted(Gen("u5").bytes(32) for _ in range(5))))
    refuse("uncles descending", lambda s: s["data"].__setitem__("uncles", sorted(s["data"]["uncles"])[::-1]))
    refuse("an uncle twice", lambda s: s["data"].__setitem__("uncles", [s["data"]["uncles"][0]] * 2))
    for v in [0x00, 0x03, 0x04, 0x06, 0xFF]:
        refuse(f"lock version {v:#04x}", lambda s, v=v: s["data"].__setitem__("payout", u8(v) + s["data"]["payout"][1:]))
    refuse("program of 31 bytes", lambda s: s["data"].__setitem__("payout", b"\x01\x1f" + bytes(31)))
    refuse("program of 33 bytes", lambda s: s["data"].__setitem__("payout", b"\x01\x21" + bytes(33)))
    refuse("coinbase_value 0", lambda s: s["data"].__setitem__("coinbase_value", 0))
    refuse("witness item of 36 bytes", lambda s: s.__setitem__("cb_witness", bytes(36)))
    refuse("witness item of 101 bytes", lambda s: s.__setitem__("cb_witness", bytes(101)))
    refuse("branches of 13", lambda s: (s.__setitem__("txid_branch", [bytes(32)] * 13),
                                        s.__setitem__("wtxid_branch", [bytes(32)] * 13)))
    refuse("branches of 2 and 3", lambda s: s.__setitem__("wtxid_branch", [bytes(32)] * 3))
    refuse("trailing byte", lambda s: None, raw=lambda b: b + b"\x00")
    refuse("one byte short", lambda s: None, raw=lambda b: b[:-1])
    refuse("non-minimal uncle count", lambda s: None,
           raw=lambda b: b[:120 + 41] + b"\xfd\x02\x00" + b[120 + 42:])
    out["refused"] = bad

    # 3. Share targets on generated chains.
    chains = []
    for name, (gbits, header_bits, step) in {
        "on schedule": (FLOOR_BITS, 0x1E00FFFF, lambda g, i: 10),
        "fast then slow": (0x1E7FFFFF, 0x1D00FFFF, lambda g, i: 1 if i < 60 else 40),
        "random": (0x1E0FFFFF, 0x1C0FFFFF, lambda g, i: g.below(31)),
        "stalls": (0x1E0FFFFF, 0x1B0FFFFF, lambda g, i: 3_600 * 24 if i % 7 == 3 else 2),
        "back and forth": (0x1E0FFFFF, 0x1B0FFFFF, lambda g, i: -5_000 if i % 4 == 1 else 3_000),
        "main easier than the floor": (FLOOR_BITS, 0x1F3FFFFF, lambda g, i: 10),
        "ceiling": (0x1E00FFFF, 0x1E0FFFFF, lambda g, i: 1 + g.below(5)),
        "below the floor, then stronger": (FLOOR_BITS, 0x1B0FFFFF, lambda g, i: 33 if i < 100 else 1),
        "far below the floor from a harder start": (0x1E00FFFF, 0x1B0FFFFF, lambda g, i: 610 if i < 100 else 1),
    }.items():
        g = Gen(f"chain/{name}")
        p = params(gbits)
        t, rows, carried = 1_797_300_000, [], first_carries(p, 1_797_300_000)
        for i in range(200):
            bits = share_bits(p, carried, i + 1, header_bits)
            rows.append({"time": t, "behind": carried[0], "latest_time": carried[1], "share_bits": bits,
                         "weight": str(weight(bits))})
            carried = schedule_after(p, carried, i + 1, t, header_bits)
            t += step(g, i)
        # Keep the vector small: the first 40 rows and every 10th after.
        chains.append({"name": name, "genesis_bits": gbits, "header_bits": header_bits,
                       "shares": [dict(r, height=k + 1) for k, r in enumerate(rows) if k < 40 or k % 10 == 0
                                  or k == len(rows) - 1],
                       "times": [r["time"] for r in rows]})
    out["targets"] = chains
    # ASERT at its edges, called directly: far ahead of the schedule the target is 1, far behind it is the floor.
    edges = []
    for gbits, hbits, behind in [(0x1E00FFFF, 0x1B00FFFF, -999_990), (0x1E00FFFF, 0x1B00FFFF, 10 ** 9 - 10),
                                 (FLOOR_BITS, 0x1B00FFFF, 0), (0x1E00FFFF, 0x1B00FFFF, 1), (0x1E00FFFF, 0x1B00FFFF, -1),
                                 (0x1E00FFFF, 0x1F3FFFFF, -999_990),
                                 (0x1E00FFFF, 0x1B00FFFF, -2 ** 31), (0x1E00FFFF, 0x1B00FFFF, 2 ** 31 - 1)]:
        asert_bits, bits = asert_and_share_bits(params(gbits), (behind, 0), 2, hbits)
        edges.append({"genesis_bits": gbits, "header_bits": hbits, "behind": behind, "asert_bits": asert_bits,
                      "share_bits": bits})
    out["target_edges"] = edges
    out["schedule_steps"] = schedule_steps()
    out["most_behind"] = [{"genesis_bits": b, "seconds": most_behind(params(b))} for b in
                          [FLOOR_BITS, 0x1F00FFFE, 0x1F008000, 0x1F007FFF, 0x1E7FFFFF, 0x1E00FFFF, 0x1D00FFFF,
                           0x1B00FFFF, genesis_bits_for_rate(TEST_R0), genesis_bits_for_rate(10 ** 9)]]
    out["weights"] = [{"bits": b, "weight": str(weight(b))} for b in
                      [FLOOR_BITS, 0x1E00FFFF, 0x1D00FFFF, 0x207FFFFF, 0x1F3FFFFF, 0x03000001, 0x01010000]]
    out["medians"] = [{"times": ts, "median": median_time(ts)} for ts in
                      [[5], [5, 1], [3, 1, 2], [4, 3, 2, 1], list(range(11)), list(range(20)),
                       [9, 1, 8, 2, 7, 3, 6, 4, 5, 0, 10, 100], [7] * 11]]

    # 4. Credits and windows.
    wins = []
    for case in range(6):
        g = Gen(f"window/{case}")
        locks = [g.lock() for _ in range(3 + case)]
        line = []
        for _ in range(5 + 3 * case):
            us = [(locks[g.below(len(locks))], 1 + g.below(2 ** (16 + 30 * case))) for _ in range(g.below(5))]
            line.append({"lock": locks[g.below(len(locks))], "weight": 1 + g.below(2 ** (16 + 30 * case)),
                         "uncles": us})
        w = window(line, 5)
        wins.append({"divisor": 5,
                     "shares": [{"lock": h32(s["lock"]), "weight": str(s["weight"]),
                                 "uncles": [{"lock": h32(l), "weight": str(x)} for l, x in s["uncles"]]}
                                for s in line],
                     "window": [{"lock": h32(l), "weight": str(x)} for l, x in sorted(w.items())]})
    out["windows"] = wins

    # 9. K_eff on either side of each threshold.
    keff = []
    for m in [1, 2, 3, 4, 8, 9, 720, 721]:
        for b in sorted({0, m // 4, (m + 3) // 4, m // 2, (m + 1) // 2, m}):
            keff.append({"k": 64, "blocks": b, "mh_parent": 1_000 + m - 1, "mh_oldest": 1_000, "k_eff": k_eff(64, b, 1_000 + m - 1, 1_000)})
    for mh_p, mh_o in [(990, 1_000), (1_000, 1_000), (995, 1_005)]:
        for b in [0, 1]:
            keff.append({"k": 64, "blocks": b, "mh_parent": mh_p, "mh_oldest": mh_o, "k_eff": k_eff(64, b, mh_p, mh_o)})
    out["k_eff"] = keff

    # 7 and 8. Splits.
    splits = []
    cid = chain_id(GENESIS["testnet"], PARAMS["testnet"])

    def add_split(name, win, finder, w_s, v, keff_, parent_id, pot_floor=50_000):
        outs, info = split(cid, parent_id, win, finder, w_s, v, keff_, pot_floor)
        splits.append({"name": name, "chain_id": h32(cid), "parent": h32(parent_id),
                       "window": None if win is None else [{"lock": h32(l), "weight": str(x)} for l, x in sorted(win.items())],
                       "finder": h32(finder), "w_s": str(w_s), "v": v, "k_eff": keff_, "pot_floor": pot_floor,
                       "outputs": [{"lock": h32(l), "value": a} for l, a in outs],
                       "info": {k: (str(x) if isinstance(x, int) else x) for k, x in info.items()}})

    g = Gen("splits")
    add_split("the genesis' child", None, g.lock(), 65_537, 500_000_000, 64, cid)
    locks = [g.lock() for _ in range(100)]
    add_split("100 equal locks, finder absent", {l: 65_537 for l in locks}, g.lock(), 65_537, 500_000_000, 64,
              g.bytes(32))
    add_split("100 equal locks, K_eff 32", {l: 65_537 for l in locks}, g.lock(), 65_537, 500_000_000, 32, g.bytes(32))
    add_split("100 equal locks, K_eff 16", {l: 65_537 for l in locks}, g.lock(), 65_537, 500_000_000, 16, g.bytes(32))
    big, small = g.lock(), [g.lock() for _ in range(40)]
    win = {big: 10 ** 6}
    win.update({l: 10_000 + 7 * i for i, l in enumerate(small)})
    add_split("finder in the direct set", win, big, 70_000, 500_000_000, 64, g.bytes(32))
    add_split("finder in the pot", win, small[3], 70_000, 500_000_000, 64, g.bytes(32))
    add_split("finder absent", win, g.lock(), 70_000, 500_000_000, 64, g.bytes(32))
    add_split("pot under the floor", win, g.lock(), 70_000, 100_000, 64, g.bytes(32))
    add_split("V = 1", win, g.lock(), 70_000, 1, 64, g.bytes(32))
    add_split("V = 2^63", win, small[0], 70_000, 2 ** 63, 64, g.bytes(32))
    add_split("only the finder's lock", {big: 5 * 65_537}, big, 65_537, 500_000_000, 64, g.bytes(32))
    for case in range(24):
        gg = Gen(f"split/{case}")
        nlocks = 1 + gg.below(48)
        top = 2 ** (17 + gg.below(184))                     # weights up to 2^200
        pool = [gg.lock() for _ in range(nlocks)]
        win = {l: 1 + gg.below(top >> gg.below(12)) for l in pool}
        where = gg.below(3)
        finder = pool[gg.below(nlocks)] if where < 2 else gg.lock()
        v = 1 + gg.below(2 ** (1 + gg.below(63)))
        keff_ = [64, 32, 16][gg.below(3)]
        add_split(f"generated {case}", win, finder, 1 + gg.below(top), v, keff_, gg.bytes(32))
    out["splits"] = splits

    # Section 5.7, rule 5: what a block pays at least, around every height at which the subsidy changes.
    values = []
    for network, (initial, interval) in cons.SCHEDULE.items():
        free = cons.LAUNCH[network][0]
        for mh in sorted({1, free, free + 1, interval - 1, interval, 28 * interval, 64 * interval} - {0}):
            least = cons.subsidy(mh, network)
            for value in sorted({1, least - 1, least, initial}):
                if 1 <= value and mh < 2 ** 32:
                    values.append({"network": network, "mh": mh, "value": value, "least": least,
                                   "enough": value_is_enough(network, mh, value)})
    out["values"] = values

    # 10. Coinbases and branches.
    cbs = []
    g = Gen("coinbase")
    for n_out in [1, 2, 65]:
        outs = [(g.lock(), 1 + g.below(10 ** 8)) for _ in range(n_out)]
        outs.sort(key=lambda o: (-o[1], o[0]))
        item = witness_item(cid, g.bytes(90), g.bytes(8))
        mh = 4_321 + g.below(10 ** 6)
        tx = coinbase(outs, item, mh)
        cbs.append({"outputs": [{"lock": h32(l), "value": a} for l, a in outs], "item": h32(item), "mh": mh,
                    "txid": h32(tagged("LTR/txid", spec.enc_base(tx))),
                    "wtxid": h32(tagged("LTR/wtxid", spec.enc_wire(tx))), "weight": tx_weight(tx),
                    "hex": h32(spec.enc_wire(tx))})
    out["coinbases"] = cbs
    trees = []
    for n in [1, 2, 3, 4, 5, 7, 8, 9, 4_095, 4_096]:
        leaves = [hashlib.sha256(b"leaf" + i.to_bytes(4, "little")).digest() for i in range(n)]
        path = branch(leaves)
        root = spec.merkle(leaves)
        assert fold(leaves[0], path) == root and len(path) == (n - 1).bit_length()
        trees.append({"n": n, "branch": [h32(x) for x in path], "root": h32(root)})
    out["branches"] = trees

    # 11. Trimming.
    trims = []
    g = Gen("trim")
    for name, weights, cbw, maxw in [
        ("empty template", [], 11_183, 800_000),
        ("all fit", [5_820] * 10, 11_183, 800_000),
        ("full blocks", [5_820] * 200, 11_183, 800_000),
        ("the 253rd transaction adds two count bytes", [3_000] * 300, 431, 756_922),
        ("the same with 8 WU more", [3_000] * 300, 431, 756_930),
        ("at the 4,096 cap", [400] * 5_000, 11_183, 16_000_000),
        ("one heavy transaction", [900_000, 10], 431, 800_000),
        ("random", [1_000 + g.below(20_000) for _ in range(150)], 11_183, 800_000),
    ]:
        trims.append({"name": name, "weights": weights, "coinbase_weight": cbw, "max_weight": maxw,
                      "kept": trim(weights, cbw, maxw)})
    out["trim"] = trims
    return out


def _unhex(s):
    """Undo the hex of refuse()'s deep copy."""
    def b(x):
        return bytes.fromhex(x)
    s["header"] = {k: (b(v) if isinstance(v, str) else v) for k, v in s["header"].items()}
    d = s["data"]
    d["parent"], d["payout"], d["uncles"] = b(d["parent"]), b(d["payout"]), [b(u) for u in d["uncles"]]
    s["cb_witness"] = b(s["cb_witness"])
    for k in ("txid_branch", "wtxid_branch"):
        s[k] = [b(x) for x in s[k]]
    return s


# ---------------------------------------------------------------------------------------------------------------
# Section 8.2: the messages of the share network
# ---------------------------------------------------------------------------------------------------------------

MAX_SHAREINV, MAX_ANSWER, MAX_LOCATOR, MAX_MAIN_HEADERS = 256, 500, 101, 32


def enc_ids(ids):
    return compact(len(ids)) + b"".join(ids)


def enc_block(header, txs):
    return enc_header(header) + compact(len(txs)) + b"".join(spec.enc_wire(t) for t in txs)


def dec_ids(r, cap):
    n = r.cs()
    if n > cap:
        raise Bad("too many ids")
    return [r.take(32) for _ in range(n)]


def dec_message(command, b):
    """Refuses a payload of ids that section 8.2 does not allow; share and block payloads are checked elsewhere."""
    r = Rd(b)
    if command == "shareinv":
        dec_ids(r, MAX_SHAREINV)
    elif command == "shares":
        dec_ids(r, MAX_ANSWER)
    elif command == "getshares":
        dec_ids(r, MAX_LOCATOR)
        r.take(32)
    elif command in ("getfullblock", "getmainblock"):
        r.take(32)
    elif command == "getmainhdrs":
        r.take(32)
        if not 1 <= r.take(1)[0] <= MAX_MAIN_HEADERS:
            raise Bad("number of headers")
    elif command == "mainhdrs":
        r.take(32)
        there = r.take(1)[0]
        if there > 1:
            raise Bad("neither an answer nor none")
        n = r.cs() if there else 0
        if n > MAX_MAIN_HEADERS:
            raise Bad("too many headers")
        for _ in range(n):
            r.take(120)
    if r.i != len(b):
        raise Bad("trailing bytes")


def share_no(i):
    """The i-th id of the lists below: SHA-256 of "id" and i."""
    return hashlib.sha256(b"id" + u32(i)).digest()


def messages():
    out = {"_comment": "Generated by scripts/vectors/p2pool_ref.py from section 8.2 of docs/design/p2pool.md. An id "
                       "list is given by its length: id i is SHA-256(\"id\" and i as u32)."}
    lists = []

    def add(command, n, stop=None):
        ids = [share_no(i) for i in range(n)]
        b = enc_ids(ids) + (stop or b"")
        dec_message(command, b)
        lists.append({"command": command, "ids": n, "stop": h32(stop) if stop else None, "len": len(b),
                      "sha256": h32(hashlib.sha256(b).digest()), "hex": h32(b) if n < 4 else None})

    for n in (0, 1, 3, 252, 253, MAX_SHAREINV):
        add("shareinv", n)
    for n in (0, 1, 3, 253, MAX_ANSWER):
        add("shares", n)
    for n in (0, 1, 3, MAX_LOCATOR):
        add("getshares", n, bytes(32))
        add("getshares", n, share_no(1_000))
    out["lists"] = lists

    whole = []
    g = Gen("messages")
    cid = chain_id(GENESIS["testnet"], PARAMS["testnet"])
    for n_out in (1, 3):
        s = sample_share(g, 1, 1)
        txs = []
        for i in range(2):
            outs = [(g.lock(), 1 + g.below(10 ** 8)) for _ in range(n_out)]
            txs.append(coinbase(outs, witness_item(cid, g.bytes(90), g.bytes(8)), 5 + i))
        share, block = enc_share(s), enc_block(s["header"], txs)
        whole.append({"id": h32(spec.sha256(spec.sha256(share[:120]))), "share": h32(share), "block": h32(block),
                      "fullblock": h32(share + block)})
    out["whole"] = whole

    asks, answers = [], []
    for most in (1, MAX_MAIN_HEADERS):
        b = share_no(most) + bytes([most])
        dec_message("getmainhdrs", b)
        asks.append({"last": h32(share_no(most)), "most": most, "hex": h32(b)})
    for n in (0, 1, 2, MAX_MAIN_HEADERS):
        headers = [enc_header(sample_share(g, 0, 0)["header"]) for _ in range(n)]
        ids = [spec.sha256(spec.sha256(h)) for h in headers]
        last = ids[-1] if ids else share_no(0)
        b = last + b"\x01" + compact(n) + b"".join(headers)
        dec_message("mainhdrs", b)
        answers.append({"last": h32(last), "ids": [h32(i) for i in ids], "hex": h32(b)})
    b = share_no(1) + b"\x00"
    dec_message("mainhdrs", b)
    answers.append({"last": h32(share_no(1)), "ids": None, "hex": h32(b)})
    out["getmainhdrs"], out["mainhdrs"] = asks, answers

    refused = []

    def refuse(command, name, b):
        try:
            dec_message(command, b)
        except Bad:
            refused.append({"command": command, "name": name, "hex": h32(b)})
            return
        raise AssertionError(f"{command}: {name} decoded")

    for command, cap in [("shareinv", MAX_SHAREINV), ("shares", MAX_ANSWER), ("getshares", MAX_LOCATOR)]:
        tail = bytes(32) if command == "getshares" else b""
        refuse(command, "one id more than the cap", enc_ids([share_no(i) for i in range(cap + 1)]) + tail)
        refuse(command, "a count over the cap and nothing else", compact(cap + 1))
        refuse(command, "a count of 2^64 - 1", b"\xff" * 9)
        refuse(command, "a count in more bytes than it needs", b"\xfd\x01\x00" + share_no(0) + tail)
        refuse(command, "a byte too many", enc_ids([share_no(0)]) + tail + b"\x00")
        refuse(command, "a byte too few", (enc_ids([share_no(0)]) + tail)[:-1])
        refuse(command, "nothing at all", b"")
    refuse("getshares", "no stop id", enc_ids([share_no(0)]))
    refuse("getfullblock", "31 bytes", bytes(31))
    refuse("getfullblock", "33 bytes", bytes(33))
    refuse("getmainblock", "31 bytes", bytes(31))
    refuse("getmainblock", "33 bytes", bytes(33))
    refuse("getmainhdrs", "no headers", bytes(33))
    refuse("getmainhdrs", "one header more than the cap", bytes(32) + bytes([MAX_MAIN_HEADERS + 1]))
    refuse("getmainhdrs", "no number", bytes(32))
    refuse("getmainhdrs", "a byte too many", bytes(32) + b"\x01\x00")
    there = bytes(32) + b"\x01"
    refuse("mainhdrs", "one header more than the cap",
           there + compact(MAX_MAIN_HEADERS + 1) + bytes(120 * (MAX_MAIN_HEADERS + 1)))
    refuse("mainhdrs", "a count over the cap and nothing else", there + compact(MAX_MAIN_HEADERS + 1))
    refuse("mainhdrs", "a byte too many", there + compact(1) + bytes(121))
    refuse("mainhdrs", "a byte too few", there + compact(1) + bytes(119))
    refuse("mainhdrs", "not now, and yet a list", bytes(33) + compact(0))
    refuse("mainhdrs", "neither an answer nor none", bytes(32) + b"\x02" + compact(0))
    refuse("mainhdrs", "an answer without its list", there)
    refuse("mainhdrs", "nothing at all", b"")
    out["refused"] = refused
    return out


# ---------------------------------------------------------------------------------------------------------------
# Self-tests: properties of the design the vectors alone do not show
# ---------------------------------------------------------------------------------------------------------------

def self_test():
    # Sizes of section 5.1.
    g = Gen("sizes")
    assert len(encode_params(PARAMS["main"])) == 65
    assert len(encode_params(dict(PARAMS["main"], start=(1, bytes(32))))) == 101
    assert len(enc_share(sample_share(g, 4, 12, 100))) == MAX_MESSAGE == 1_219
    try:
        dec_share(bytes(MAX_MESSAGE + 1))
        raise AssertionError("a message of 1,220 bytes, one more than the largest share, decoded")
    except Bad as e:
        assert str(e) == "message too large"
    # The floor's work and the coinbase weights of section 6.3.
    assert weight(FLOOR_BITS) == 65_537
    item = bytes(45)
    lock = enc_lock(1, bytes(32))
    assert tx_weight(coinbase([(lock, 1)], item, 5_000)) == 431
    assert tx_weight(coinbase([(lock, 1)] * 65, item, 5_000)) == 11_183
    # The lottery's expectation, over every offset (section 18.10, item 8): for small windows, each pot lock's
    # mean amount over u in [0, W_p) is P_pot * w / W_p within one unit.
    for case in range(12):
        gg = Gen(f"lottery/{case}")
        n = 2 + gg.below(6)
        locks = sorted(gg.lock() for _ in range(n))
        ws = {l: 1 + gg.below(60) for l in locks}
        w_p = sum(ws.values())
        k = 1 + gg.below(6)
        p_pot = 50_000 + gg.below(10 ** 7)
        order = sorted(locks, key=lambda l: gg.bytes(1) + l)    # any order: the mean does not depend on it
        totals = {l: 0 for l in locks}
        for u in range(w_p):
            c, starts = 0, []
            for l in order:
                starts.append((c, c + ws[l], l))
                c += ws[l]
            paid = 0
            for j in range(k):
                pos = (j * w_p + u) // k
                pay = p_pot * (j + 1) // k - p_pot * j // k
                assert pay >= p_pot // k
                paid += pay
                totals[next(l for a, b, l in starts if a <= pos < b)] += pay
            assert paid == p_pot
        for l in locks:
            exact = p_pot * ws[l] / w_p
            assert abs(totals[l] / w_p - exact) <= 1, (case, totals[l] / w_p, exact)
    print("p2pool_ref.py: self-tests passed")


USAGE = """usage: python3 -I scripts/vectors/p2pool_ref.py [--check]

Without an option the vectors are computed and written to testdata/p2pool/. With --check they are compared with the files
there, and nothing is written."""


def main():
    if sys.argv[1:] in (["-h"], ["--help"]):
        print(USAGE)
        return
    if sys.argv[1:] not in ([], ["--check"]):
        sys.exit(USAGE)
    check = bool(sys.argv[1:])
    files = [(OUT, vectors()), (OUT_NET, messages())]
    if check:
        self_test()
    for out, data in files:
        text = json.dumps(data, indent=1) + "\n"
        if not check:
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(text)
            print("wrote", out.relative_to(ROOT))
            continue
        if out.read_text() != text:
            sys.exit(f"p2pool_ref.py: {out.relative_to(ROOT)} differs from what the reference computes")
        count = sum(len(v) for v in data.values() if isinstance(v, list))
        print(f"p2pool_ref.py: {out.relative_to(ROOT)} matches ({count} vectors)")
    if not check:
        self_test()


if __name__ == "__main__":
    main()
