"""Independent check of testdata/consensus/rules.json against SPEC §3–§6 (ticket T-2).

Written from docs/SPEC.md, not from the Rust code. For every step it decodes the block, validates
it in three stages (context-free; the header against its parent; connecting it to the UTXO set),
follows chain selection ([CHAIN-1]), and compares the outcome, the rule of a rejection and the
resulting tip with the file. It checks the address vectors ([ADDR-1]) with its own Bech32m decoder.
Without an argument it also decides testdata/consensus/savings_heights.json: savings outputs (versions 0x03
and 0x04) spent below, at and above an activation height ([LOCK-5]–[LOCK-7]), on every network's genesis.

Proof of work ([POW-1]–[POW-4]): the compact target and the limit are checked here, and so is the key
schedule ([POW-2]): the key of each block is computed from this check's own index. The RandomX-LTR outputs
themselves come from testdata/consensus/pow_oracle.json, which only go-randomx writes
(scripts/randomx_cross.sh --write-oracle), never the Rust code: a RandomX in Python is impractical (Argon2d
over 256 MiB, then about 60 million emulated operations per hash). A file that says
"pow": "sha256d-stand-in" (the differential walks of scripts/diff.sh) was mined with the tests' stand-in
engine, SHA256d of the header: this check then computes that itself and needs no oracle.

Signatures are verified with mldsa_ref.py, a plain-Python ML-DSA-65 verifier written from FIPS 204
(review finding R-09), and slhdsa_ref.py, a plain-Python SLH-DSA-SHA2-128s verifier written from
FIPS 205 (ADR 0016), over a sighash computed here from SPEC §4. Policy-tree spends (output version
0x05, [PT-TREE]–[PT-SIG]) use the leaf, path, lock and message functions of ptree_ref.py, which is
written from the SPEC too and checks them against its own vectors.

Run with: python3 -I scripts/vectors/rules_check.py [rules.json]   (exit status 1 on any disagreement)
"""
import importlib.util
import json
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
_spec = importlib.util.spec_from_file_location("consensus_ref", HERE / "consensus_ref.py")
cref = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(cref)
ref = cref.ref
_spec = importlib.util.spec_from_file_location("mldsa_ref", HERE / "mldsa_ref.py")
mldsa = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mldsa)
_spec = importlib.util.spec_from_file_location("slhdsa_ref", HERE / "slhdsa_ref.py")
slhdsa = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(slhdsa)
_spec = importlib.util.spec_from_file_location("ptree_ref", HERE / "ptree_ref.py")
ptree = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ptree)
TX_CONTEXT = b"LATARIS/tx/v1"                                                # [SIG-2], [SIG-5]

MAX_MONEY = 21_000_000 * 10 ** 8
NULL_TXID, NULL_VOUT, SEQUENCE_FINAL = bytes(32), 0xFFFFFFFF, 0xFFFFFFFF
MAX_BLOCK_WEIGHT = 16_000_000
COINBASE_MATURITY = 100
POW_LIMIT_BITS = 0x207FFFFF           # regtest, which has no_retarget
PK_LEN, SIG_LEN = 1952, 3309                                                 # [SIG-3]
SLH_PK_LEN, SLH_SIG_LEN = 32, 7856                                           # [SIG-5]
SLH_DSA_ACTIVATION = 0                # regtest's slh_dsa_activation (§6.1): [LOCK-6], [LOCK-7]
SLH_VERIFIED = [0]                    # SLH-DSA signatures checked, for the report
# Each network's policy_tree_activation (§6.1): [PT-TREE] applies from genesis on main, devnet and regtest.
POLICY_TREE_ACTIVATION_OF = {"main": 0, "devnet": 0, "regtest": 0}
POLICY_TREE_ACTIVATION = POLICY_TREE_ACTIVATION_OF["regtest"]    # the blocks of the scenarios are regtest's
TREE_VERIFIED = [0]                   # policy-tree (ML-DSA) signatures checked, for the report
MAX_FUTURE = 7200
RANDOMX_EPOCH, RANDOMX_LAG = 64, 8    # regtest's E and G (§6.1): [POW-2]
ORACLE = {}                           # (key hex, header hex) -> RandomX-LTR output, from go-randomx
POW_STAND_IN = [False]                # the file's proof of work is the tests' SHA256d stand-in


class MissingOracle(Exception):
    pass


def seed_height(h):                                                         # [POW-2]
    return 0 if h <= RANDOMX_EPOCH + RANDOMX_LAG else (h - RANDOMX_LAG - 1) // RANDOMX_EPOCH * RANDOMX_EPOCH


class DecodeError(Exception):
    pass


class Reader:
    def __init__(self, b):
        self.b, self.i = b, 0

    def take(self, n):
        if self.i + n > len(self.b):
            raise DecodeError("truncated")
        v = self.b[self.i:self.i + n]
        self.i += n
        return v

    def uint(self, n):
        return int.from_bytes(self.take(n), "little")                      # [CONV-1]

    def compact(self):
        """[SER-1], rejecting a non-minimal encoding ([SER-2])."""
        first = self.uint(1)
        if first < 0xFD:
            return first
        size = {0xFD: 2, 0xFE: 4, 0xFF: 8}[first]
        v = self.uint(size)
        if v < {2: 0xFD, 4: 0x10000, 8: 0x100000000}[size]:
            raise DecodeError("non-minimal CompactSize")
        return v

    def length(self, cap):
        """[SER-4]: the cap is checked before anything is read or allocated."""
        n = self.compact()
        if n > cap:
            raise DecodeError("length above its cap")
        return n

    def var_bytes(self, cap):
        return self.take(self.length(cap))                                   # [SER-3]


class Tx:
    pass


def decode_tx(r):
    tx, start = Tx(), r.i
    tx.version = r.uint(4)
    tx.inputs = [{"txid": r.take(32), "vout": r.uint(4), "sequence": r.uint(4)}
                 for _ in range(r.length(100_000))]
    tx.outputs = [{"value": r.uint(8), "version": r.uint(1), "program": r.var_bytes(80)}
                  for _ in range(r.length(100_000))]
    tx.lock_time = r.uint(8)
    base_end = r.i
    for i in tx.inputs:
        i["witness"] = [r.var_bytes(40_000) for _ in range(r.length(20))]
    base, wire = r.b[start:base_end], r.b[start:r.i]
    tx.txid = ref.tagged("LTR/txid", base)                                  # [TX-1]
    tx.wtxid = ref.tagged("LTR/wtxid", wire)
    tx.weight = 4 * len(base) + (len(wire) - len(base))                     # [TX-2]
    return tx


def decode_block(b):
    r = Reader(b)
    header = r.take(120)
    h = Reader(header)
    blk = {"version": h.uint(4), "prev": h.take(32), "merkle": h.take(32), "wroot": h.take(32),
           "time": h.uint(8), "bits": h.uint(4), "nonce": h.uint(8)}
    blk["hash"] = ref.sha256(ref.sha256(header))                            # [HASH-3]
    blk["header"] = header
    blk["txs"] = [decode_tx(r) for _ in range(r.length(100_000))]
    if r.i != len(b):
        raise DecodeError("trailing bytes")                                 # [SER-5]
    return blk


def is_coinbase_shaped(tx):
    return len(tx.inputs) == 1 and tx.inputs[0]["txid"] == NULL_TXID and tx.inputs[0]["vout"] == NULL_VOUT


def null_prevout(i):
    return i["txid"] == NULL_TXID and i["vout"] == NULL_VOUT


def check_tx(tx):
    """Context-free transaction rules; the set of rules broken. Any version is valid ([TX-10])."""
    f = set()
    if not tx.inputs or not tx.outputs:
        f.add("TX-3")
    total = 0
    for o in tx.outputs:
        total += o["value"]
        if o["value"] > MAX_MONEY or total > MAX_MONEY:
            f.add("TX-4")
        if o["version"] == 0 and o["value"] != 0:
            f.add("LOCK-1")
        if o["version"] in (1, 2) and len(o["program"]) != 32:
            f.add("LOCK-4")
    ops = [(i["txid"], i["vout"]) for i in tx.inputs]
    if len(set(ops)) != len(ops):
        f.add("TX-5")
    if is_coinbase_shaped(tx):
        i = tx.inputs[0]
        if i["sequence"] != SEQUENCE_FINAL or len(i["witness"]) != 1 or len(i["witness"][0]) > 100:
            f.add("TX-6")
    elif any(null_prevout(i) for i in tx.inputs):
        f.add("TX-6")
    return f


def check_block(blk):
    """Stage 1, context-free ([POW-1], [BLK-2]–[BLK-5] and the transaction rules)."""
    f = set()
    target, limit = cref.target_from_compact(blk["bits"]), cref.target_from_compact(POW_LIMIT_BITS)
    if target is None or target > limit:                                     # [POW-1]
        f.add("POW-1")
    txs = blk["txs"]
    # [HASH-5]: a block without transactions has no merkle root and is invalid.
    if not txs or not is_coinbase_shaped(txs[0]) or any(is_coinbase_shaped(t) for t in txs[1:]):
        f.add("BLK-2")
    for tx in txs:
        f |= check_tx(tx)
    if txs and (ref.merkle([t.txid for t in txs]) != blk["merkle"]
                or ref.merkle([t.wtxid for t in txs]) != blk["wroot"]):
        f.add("BLK-3")
    if 4 * (120 + len(ref.compact(len(txs)))) + sum(t.weight for t in txs) > MAX_BLOCK_WEIGHT:
        f.add("BLK-4")
    if len({t.txid for t in txs}) != len(txs):
        f.add("BLK-5")
    return f


class Entry:
    def __init__(self, blk, height, parent, work, mtp):
        self.blk, self.height, self.parent, self.work, self.mtp = blk, height, parent, work, mtp
        self.utxo = None        # the UTXO set after this block, once connected
        self.invalid = False


def mtp_of(index, h):
    times = []
    while h is not None and len(times) < 11:
        e = index[h]
        times.append(e.blk["time"])
        h = e.parent
    return cref.mtp(times)


def final(tx, height, parent_mtp):                                          # [TX-8]
    lt = tx.lock_time
    if lt == 0 or all(i["sequence"] == SEQUENCE_FINAL for i in tx.inputs):
        return True
    return lt < height if lt < 500_000_000 else lt < parent_mtp


def enc_lock(o):
    return bytes([o["version"]]) + ref.compact(len(o["program"])) + o["program"]


def sighash(tx, spent, genesis, index):
    """[SIG-1]: SPEC §4's sighash of input `index`."""
    h = lambda parts: ref.sha256(b"".join(parts))
    msg = (genesis + bytes([1]) + ref.u32(tx.version) + ref.u64(tx.lock_time)
           + h(i["txid"] + ref.u32(i["vout"]) for i in tx.inputs)
           + h(ref.u64(c["value"]) for c in spent)
           + h(enc_lock(c) for c in spent)
           + h(ref.u32(i["sequence"]) for i in tx.inputs)
           + h(ref.u64(o["value"]) + enc_lock(o) for o in tx.outputs)
           + ref.u32(index))
    return ref.tagged("LTR/sighash", msg)


def slh_verify(pk, digest, sig):
    """[SIG-5]: SLH-DSA-SHA2-128s, pure mode, the transaction context."""
    SLH_VERIFIED[0] += 1
    return slhdsa.verify(pk, digest, TX_CONTEXT, sig)


def check_tree_spend(program, witness, digest, tx, index):
    """[PT-TREE]–[PT-SIG]: the checks in the SPEC's order; a failure names the rule of the first check
    that fails. (rules broken, signatures verified)."""
    # (1) [PT-LEAF]: item 0 exists and is a valid leaf.
    leaf = ptree.parse_leaf(witness[0]) if witness else None
    if leaf is None:
        return {"PT-LEAF"}, 0
    # (2) [PT-TREE]: item 1, the path (0 to 8 hashes), folds from the leaf hash to the program.
    leaf_hash = ptree.leaf_hash(witness[0])
    if len(witness) < 2 or ptree.fold(leaf_hash, witness[1]) != program:
        return {"PT-TREE"}, 0
    # (3) [PT-TIME]: the leaf's locks against this transaction and this input ([TX-8], [TX-9] wait).
    if not ptree.time_ok(tx.version, tx.lock_time, tx.inputs[index]["sequence"],
                         leaf["relative"], leaf["absolute"]):
        return {"PT-TIME"}, 0
    # (4) [PT-HASH]: a version 1 leaf's item 2 is a 32-byte preimage of its hash lock (plain SHA-256).
    first_slot = 2
    if leaf["version"] == 1:
        if len(witness) < 3 or not ptree.hash_lock_ok(witness[2], leaf["hash_lock"]):
            return {"PT-HASH"}, 0
        first_slot = 3
    # (5) [PT-LEAF]: exactly n signature slots, each empty or 3,309 bytes, exactly m of them filled.
    slots = witness[first_slot:]
    if (len(slots) != leaf["n"] or any(len(s) not in (0, SIG_LEN) for s in slots)
            or sum(1 for s in slots if s) != leaf["m"]):
        return {"PT-LEAF"}, 0
    # (6) [PT-SIG]: slot j verifies under key j, ML-DSA-65 pure mode ([SIG-4] strict decoding), over
    # TaggedHash("LTR/ptsig", sighash(i) || leaf_hash) with the context "LATARIS/tree/v1".
    message, verified = ptree.tree_message(digest, leaf_hash), 0
    for pk, s in zip(leaf["keys"], slots):
        if s:
            verified += 1
            TREE_VERIFIED[0] += 1
            if not mldsa.verify(pk, message, ptree.TREE_CONTEXT, s):
                return {"PT-SIG"}, verified
    return set(), verified


def check_spend(coin, witness, digest, height, tx=None, index=None, tree_activation=POLICY_TREE_ACTIVATION,
                slh_activation=SLH_DSA_ACTIVATION):
    """[LOCK-2], [LOCK-3], [LOCK-5]–[LOCK-7], [PT-TREE]–[PT-SIG], [SIG-2], [SIG-5]: (rules broken,
    signatures verified). `tx` and `index`, the spending transaction and the input's position in it,
    are needed only for a policy-tree spend ([PT-TIME]); `tree_activation` is the network's
    policy_tree_activation and `slh_activation` its slh_dsa_activation, None for no height (regtest's
    unless given)."""
    v, prog = coin["version"], coin["program"]
    savings = slh_activation is not None and height >= slh_activation
    if v == 5 and len(prog) == 32 and height >= tree_activation:            # [PT-TREE]
        if tx is None or index is None:
            raise ValueError("[PT-TIME] needs the spending transaction and the input index")
        return check_tree_spend(prog, witness, digest, tx, index)
    # Version 0x05 with a program that is not 32 bytes (or below the activation) stays [LOCK-5] below.
    if v == 3 and savings:                                                   # [LOCK-6]
        # A program that is not 32 bytes never equals the 32-byte hash: unspendable once active.
        if (len(witness) != 2 or len(witness[0]) != SLH_PK_LEN or len(witness[1]) != SLH_SIG_LEN
                or ref.tagged("LTR/p2slh", witness[0]) != prog):
            return {"LOCK-6"}, 0
        return (set() if slh_verify(witness[0], digest, witness[1]) else {"SIG-5"}), 1
    if v == 4 and savings:                                                   # [LOCK-7]
        sizes = [PK_LEN, SLH_PK_LEN, SIG_LEN, SLH_SIG_LEN]
        if ([len(w) for w in witness] != sizes
                or ref.tagged("LTR/p2hyb", witness[0] + witness[1]) != prog):
            return {"LOCK-7"}, 0
        # Both must verify over the same digest; the ML-DSA one is checked first.
        if not mldsa.verify(witness[0], digest, TX_CONTEXT, witness[2]):
            return {"SIG-2"}, 1
        return (set() if slh_verify(witness[1], digest, witness[3]) else {"SIG-5"}), 2
    if v == 1:
        if (len(witness) != 2 or len(witness[0]) != PK_LEN or len(witness[1]) != SIG_LEN
                or ref.tagged("LTR/p2pqh", witness[0]) != prog):
            return {"LOCK-2"}, 0
        # [SIG-4]: mldsa_ref decodes strictly per FIPS 204 (a malformed hint does not verify).
        if not mldsa.verify(witness[0], digest, TX_CONTEXT, witness[1]):
            return {"SIG-2"}, 1
        return set(), 1
    if v == 2:
        if not witness:
            return {"LOCK-3"}, 0
        policy = witness[0]
        if len(policy) < 2:
            return {"LOCK-3"}, 0
        m, n = policy[0], policy[1]
        if (not 1 <= m <= n <= 16 or len(policy) != 2 + n * PK_LEN
                or ref.tagged("LTR/p2pqms", policy) != prog or len(witness) != 1 + n
                or any(len(s) not in (0, SIG_LEN) for s in witness[1:])
                or sum(1 for s in witness[1:] if s) != m):
            return {"LOCK-3"}, 0
        keys = [policy[2 + j * PK_LEN:2 + (j + 1) * PK_LEN] for j in range(n)]
        if len(set(keys)) != n:                                              # no key twice
            return {"LOCK-3"}, 0
        if not all(mldsa.verify(pk, digest, TX_CONTEXT, s) for pk, s in zip(keys, witness[1:]) if s):
            return {"SIG-2"}, m
        return set(), m
    return set(), 0                                                          # [LOCK-5]


def connect(index, entry, utxo, genesis):
    """Stage 3: apply the block to a copy of `utxo`; (new UTXO set, rules broken, signatures verified)."""
    blk, height = entry.blk, entry.height
    parent_mtp = index[entry.parent].mtp
    utxo, fees, unverified = dict(utxo), 0, 0
    for k, tx in enumerate(blk["txs"]):
        f = set()
        if k == 0:
            if tx.lock_time != height:                                      # [TX-7]
                f.add("TX-7")
        else:
            if not final(tx, height, parent_mtp):                           # [BLK-9]
                f.add("TX-8")
            spent = []
            for i in tx.inputs:
                coin = utxo.get((i["txid"], i["vout"]))
                if coin is None or (coin["coinbase"] and height < coin["height"] + COINBASE_MATURITY):
                    f.add("BLK-10")
                    continue
                spent.append(coin)
                seq = i["sequence"]
                if tx.version >= 2 and not seq & (1 << 31):                 # [TX-9]
                    value = seq & 0xFFFF
                    if seq & (1 << 22):
                        if parent_mtp < coin["mtp_before"] + value * 512:
                            f.add("TX-9")
                    elif height < coin["height"] + value:
                        f.add("TX-9")
            if f:
                return None, f, unverified
            for n, (i, coin) in enumerate(zip(tx.inputs, spent)):
                broken, sigs = check_spend(coin, i["witness"], sighash(tx, spent, genesis, n),
                                           height, tx, n)                   # [BLK-12]
                f |= broken
                unverified += sigs
            if f:
                return None, f, unverified
            ins = sum(c["value"] for c in spent)
            outs = sum(o["value"] for o in tx.outputs)
            if ins > MAX_MONEY or ins < outs:                               # [BLK-11]
                return None, {"BLK-11"}, unverified
            fees += ins - outs
            for i in tx.inputs:
                del utxo[(i["txid"], i["vout"])]
        if f:
            return None, f, unverified
        for vout, o in enumerate(tx.outputs):
            if o["version"] == 0:
                continue                                                    # [LOCK-1]
            if (tx.txid, vout) in utxo:
                return None, {"BLK-13"}, unverified
            utxo[(tx.txid, vout)] = dict(o, height=height, coinbase=(k == 0), mtp_before=parent_mtp)
    if sum(o["value"] for o in blk["txs"][0].outputs) > cref.subsidy(height) + fees:
        return None, {"BLK-11"}, unverified                                 # [SUBSIDY-1]
    return utxo, set(), unverified


class Chain:
    def __init__(self, genesis_hash):
        g = {"time": cref.genesis_time("regtest"), "bits": POW_LIMIT_BITS, "hash": genesis_hash}
        e = Entry(g, 0, None, self.work(POW_LIMIT_BITS), cref.genesis_time("regtest"))
        e.utxo = {}                                                          # [GEN-1]
        self.index, self.tip = {genesis_hash: e}, genesis_hash
        self.genesis = genesis_hash

    @staticmethod
    def work(bits):
        return (1 << 256) // (cref.target_from_compact(bits) + 1)

    def active(self):
        out, h = set(), self.tip
        while h is not None:
            out.add(h)
            h = self.index[h].parent
        return out

    def key_for_child(self, prev):
        """[POW-2]: the id of `prev`'s ancestor at the child's seed height."""
        e, h = self.index[prev], prev
        s = seed_height(e.height + 1)
        while e.height > s:
            h = e.parent
            e = self.index[h]
        return h

    def submit(self, blk, now):
        """('tip' | 'stored' | 'invalid', rules broken, signatures verified)."""
        parent = self.index[blk["prev"]]
        f = check_block(blk)
        if "POW-1" not in f and POW_STAND_IN[0]:                             # the stand-in: SHA256d
            if int.from_bytes(ref.sha256(ref.sha256(blk["header"])), "big") > cref.target_from_compact(blk["bits"]):
                f.add("POW-3")
        elif "POW-1" not in f:                                               # [POW-3]
            key = self.key_for_child(blk["prev"]).hex()
            out = ORACLE.get((key, blk["header"].hex()))
            if out is None:
                raise MissingOracle(f"no RandomX output for key {key} and header {blk['header'].hex()}")
            # [CONV-3]: the proof-of-work hash is read as a big-endian number.
            if int.from_bytes(out, "big") > cref.target_from_compact(blk["bits"]):
                f.add("POW-3")
        if f:
            return "invalid", f, 0
        if blk["bits"] != POW_LIMIT_BITS:                                    # [BLK-6], [DIFF-1]
            f.add("BLK-6")
        if blk["time"] <= parent.mtp:                                        # [BLK-7]
            f.add("BLK-7")
        if blk["time"] > now + MAX_FUTURE:                                   # [BLK-8]
            f.add("BLK-8")
        if f:
            return "invalid", f, 0
        e = Entry(blk, parent.height + 1, blk["prev"], parent.work + self.work(blk["bits"]), 0)
        self.index[blk["hash"]] = e
        e.mtp = mtp_of(self.index, blk["hash"])
        if e.work <= self.index[self.tip].work:                               # [CHAIN-1]
            return "stored", set(), 0
        active, path, h = self.active(), [], blk["hash"]
        while h not in active:
            path.append(h)
            h = self.index[h].parent
        utxo, unverified = self.index[h].utxo, 0
        for h in reversed(path):
            utxo, f, sigs = connect(self.index, self.index[h], utxo, self.genesis)
            unverified += sigs
            if f:
                del self.index[blk["hash"]]
                return "invalid", f, unverified
            self.index[h].pending = utxo
        return "tip", set(), unverified

    def commit(self, blk):
        """Make the block the tip, after the outcome was compared with the file."""
        h = blk["hash"]
        while h is not None and self.index[h].utxo is None:
            self.index[h].utxo = self.index[h].pending
            h = self.index[h].parent
        self.tip = blk["hash"]

    def forget(self, blk):
        """The file rejects a block this check could not (an unverified signature)."""
        self.index.pop(blk["hash"], None)


def block_bytes(step):
    if "block" in step:
        return bytes.fromhex(step["block"])
    out = bytearray()
    for part in step["block_rle"]:
        out += bytes(part) if isinstance(part, int) else bytes.fromhex(part)
    return bytes(out)


# ---- [PT-TREE] on every network (§6.1) ---------------------------------------------------------
def decode_txout(b):
    r = Reader(b)
    o = {"value": r.uint(8), "version": r.uint(1), "program": r.var_bytes(80)}
    if r.i != len(b):
        raise DecodeError("trailing bytes")                                 # [SER-5]
    return o


def check_tree_spends(doc, problems):
    """`tree_spends`: a transaction spending policy-tree outputs, checked with the network's own
    activation at the entry's height and the network's own genesis hash (the sighash commits to it,
    [SIG-1]). Returns how many entries agree."""
    agreed = 0
    for v in doc.get("tree_spends", []):
        at = f"tree spend {v['comment']!r} at height {v['height']}"
        net = v["network"]
        _, gbits, nonce, _, _ = cref.NETS[net]
        genesis = bytes.fromhex(cref.genesis_hash(net, gbits, nonce))
        raw = bytes.fromhex(v["tx"])
        r = Reader(raw)
        tx = decode_tx(r)
        spent = [decode_txout(bytes.fromhex(o)) for o in v["spent"]]
        if r.i != len(raw) or len(spent) != len(tx.inputs):
            problems.append(f"{at}: the transaction or its spent outputs do not decode")
            continue
        broken = set()
        for n, (i, coin) in enumerate(zip(tx.inputs, spent)):
            f, _ = check_spend(coin, i["witness"], sighash(tx, spent, genesis, n), v["height"], tx, n,
                               POLICY_TREE_ACTIVATION_OF[net])
            if f:
                broken = f                                                  # the first input that fails
                break
        want = set() if v["expect"] == "valid" else {v["error"]}
        if broken == want:
            agreed += 1
        else:
            problems.append(f"{at}: file says {v['expect']} {v.get('error', '')}, this check says {sorted(broken)}")
    return agreed


# ---- savings outputs around an activation height (§6.1) ----------------------------------------
def check_savings_heights(doc, problems):
    """savings_heights.json: transactions spending version 0x03 and 0x04 outputs, each judged at several
    heights, with an activation height the entry gives (null: none) and its network's genesis hash.
    Returns how many judgements agree."""
    agreed = 0
    for v in doc["spends"]:
        raw = bytes.fromhex(v["tx"])
        r = Reader(raw)
        tx = decode_tx(r)
        spent = [decode_txout(bytes.fromhex(o)) for o in v["spent"]]
        if r.i != len(raw) or len(spent) != len(tx.inputs):
            problems.append(f"{v['comment']!r}: the transaction or its spent outputs do not decode")
            continue
        for a in v["at"]:
            _, gbits, nonce, _, _ = cref.NETS[a["network"]]
            genesis = bytes.fromhex(cref.genesis_hash(a["network"], gbits, nonce))
            broken = set()
            for n, (i, coin) in enumerate(zip(tx.inputs, spent)):
                broken, _ = check_spend(coin, i["witness"], sighash(tx, spent, genesis, n), a["height"],
                                        slh_activation=a["activation"])
                if broken:                                                  # the first input that fails
                    break
            if broken == (set() if a["expect"] == "valid" else {a["error"]}):
                agreed += 1
            else:
                problems.append(f"{v['comment']!r} at {a}: this check says {sorted(broken) or 'valid'}")
    return agreed


# ---- [ADDR-1] -------------------------------------------------------------------------------
CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
BECH32M = 0x2BC830A3
HRP = {"main": "lt", "devnet": "tlt", "regtest": "rlt"}


def polymod(values):
    gen = [0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3]
    chk = 1
    for v in values:
        top = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ v
        for i in range(5):
            if (top >> i) & 1:
                chk ^= gen[i]
    return chk


def parse_address(s, network):
    if s.lower() != s and s.upper() != s:
        return None                                                          # mixed case
    s = s.lower()
    pos = s.rfind("1")
    hrp, data = s[:pos], [CHARSET.find(c) for c in s[pos + 1:]]
    if pos < 1 or hrp != HRP[network] or -1 in data or len(data) < 7:
        return None
    if polymod([ord(c) >> 5 for c in hrp] + [0] + [ord(c) & 31 for c in hrp] + data) != BECH32M:
        return None
    acc = bits = 0
    program = []
    for v in data[1:-6]:
        acc, bits = (acc << 5) | v, bits + 5
        while bits >= 8:
            bits -= 8
            program.append((acc >> bits) & 0xFF)
    if bits >= 5 or (acc << (8 - bits)) & 0xFF:
        return None                                                          # padding
    if data[0] not in (1, 2) or len(program) != 32:
        return None
    return data[0], bytes(program)


def main():
    path = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "testdata/consensus/rules.json"
    doc = json.loads(path.read_text())
    genesis = cref.genesis_hash("regtest", POW_LIMIT_BITS, cref.NETS["regtest"][2])
    problems, agreed, signatures = [], 0, 0
    POW_STAND_IN[0] = doc.get("pow") == "sha256d-stand-in"
    oracle = {"entries": []} if POW_STAND_IN[0] else json.loads((path.parent / "pow_oracle.json").read_text())
    for e in oracle["entries"]:
        if len(e["hash"]) != 64:
            problems.append(f"pow_oracle.json: no hash for header {e['header'][:16]}… (run randomx_cross.sh)")
            continue
        ORACLE[(e["seed"], e["header"])] = bytes.fromhex(e["hash"])
    if doc["genesis"] != genesis:
        problems.append(f"genesis {doc['genesis']} != {genesis}")
    for sc in doc["scenarios"]:
        chain = Chain(bytes.fromhex(genesis))
        for n, step in enumerate(sc["steps"]):
            at = f"{sc['name']} step {n} ({step['comment']})"
            try:
                blk = decode_block(block_bytes(step))
            except DecodeError as e:
                if step["expect"] == "decode":
                    agreed += 1
                else:
                    problems.append(f"{at}: does not decode here ({e})")
                continue
            try:
                outcome, rules, verified = chain.submit(blk, step["now"])
            except MissingOracle as e:
                problems.append(f"{at}: {e}")
                break
            signatures += verified
            expect = step["expect"]
            if outcome == expect and (expect != "invalid" or step["error"] in rules):
                agreed += 1
            else:
                problems.append(f"{at}: file says {expect} {step.get('error', '')}, "
                                f"this check says {outcome} {sorted(rules)}")
            if expect in ("tip", "stored"):
                if outcome == "tip":
                    chain.commit(blk)
            else:
                chain.forget(blk)
            if chain.tip.hex() != step["tip"]:                               # [CONV-2]
                problems.append(f"{at}: tip {chain.tip.hex()} != {step['tip']}")
                break
    addresses = 0
    for a in doc["addresses"]:
        got = parse_address(a["address"], a["network"])
        want = (a["version"], bytes.fromhex(a["program"])) if a["valid"] else None
        if got != want:
            problems.append(f"address {a['address']} ({a['comment']}): {got} != {want}")
        addresses += 1
    if not POW_STAND_IN[0] and not doc.get("tree_spends"):
        problems.append("no tree_spends: [PT-TREE] from genesis on main, devnet and regtest is unchecked")
    trees = check_tree_spends(doc, problems)
    if len(sys.argv) == 1:
        heights = json.loads((ROOT / "testdata/consensus/savings_heights.json").read_text())
        judged = check_savings_heights(heights, problems)
        if not judged:
            problems.append("savings_heights.json: nothing was checked")
        print(f"savings_heights.json: {judged} spends around an activation height agree")
    print(f"rules.json: {agreed} block steps agree; {addresses} addresses checked; {trees} tree spends agree")
    print(f"{signatures} signatures checked with the Python verifiers, {SLH_VERIFIED[0]} of them SLH-DSA")
    print(f"{TREE_VERIFIED[0]} of them policy-tree signatures ([PT-SIG], ML-DSA-65)")
    if mldsa.check_acvp(ROOT / "testdata/acvp/ml-dsa-65.json"):
        problems.append("mldsa_ref.py disagrees with the ACVP vectors")
    if mldsa.check_keygen(ROOT / "testdata/acvp/ml-dsa-65.json"):
        problems.append("mldsa_ref.py key generation disagrees with the ACVP vectors")
    if slhdsa.check_acvp(ROOT / "testdata/acvp/slh-dsa-sha2-128s.json"):
        problems.append("slhdsa_ref.py disagrees with the ACVP vectors")
    for p in problems:
        print(f"DISAGREES: {p}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
