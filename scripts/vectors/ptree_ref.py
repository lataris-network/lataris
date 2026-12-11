#!/usr/bin/env python3
"""Reference vectors for policy-tree outputs (output version 0x05): SPEC [PT-TREE], [PT-LEAF],
[PT-HASH], [PT-TIME] and [PT-SIG] (ADR 0019).

Written from docs/SPEC.md alone, without reading the Rust code. For byte strings chosen here it
computes whether a leaf is valid and its fields ([PT-LEAF]); the leaf hash
TaggedHash("LTR/ptleaf", leaf); inner nodes B(a, b) = TaggedHash("LTR/ptbranch", min(a, b) || max(a, b));
the fold of a path from a leaf hash to a root ([PT-TREE]); the message a tree signature signs,
TaggedHash("LTR/ptsig", sighash || leaf_hash) ([PT-SIG]); whether one input meets its leaf's locks
([PT-TIME]); and whether a preimage opens a hash lock ([PT-HASH]). The Python reference cannot sign:
signed spends are block vectors in testdata/consensus/rules.json, which rules_check.py checks with
this module's functions and mldsa_ref.py. Output: testdata/consensus/ptree.json, for a second
implementation to check.

    python3 -I scripts/vectors/ptree_ref.py           # writes testdata/consensus/ptree.json
    python3 -I scripts/vectors/ptree_ref.py --check   # recomputes it, compares, and runs the self-checks

Both exit with status 1 if a self-check fails (and the first then writes nothing).
"""
import importlib.util
import json
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "testdata" / "consensus" / "ptree.json"


def _load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


ref = _load("spec_ref")
sha256, tagged, u32, u64 = ref.sha256, ref.tagged, ref.u32, ref.u64

PK_LEN, SIG_LEN = 1952, 3309               # ML-DSA-65 public key and signature ([LOCK-2], [SIG-3])
KEY_TYPE_MLDSA65 = 0x01                    # [PT-LEAF]: the only key type
MAX_KEYS = 16                              # [PT-LEAF]: 1 <= m <= n <= 16
MAX_PATH = 8 * 32                          # [PT-TREE]: 0 to 8 sibling hashes
TIME_FLAG = 1 << 22                        # [PT-LEAF], [TX-9]: a time-based relative lock
DISABLE_FLAG = 1 << 31                     # [TX-9]: no relative lock on this input
RELATIVE_BITS = 0xFFFF | TIME_FLAG         # [PT-LEAF]: the only bits a relative lock may set
LOCKTIME_THRESHOLD = 500_000_000           # [TX-8]: below, a height; at or above, a Unix time
SEQUENCE_FINAL = 0xFFFF_FFFF
TREE_CONTEXT = b"LATARIS/tree/v1"          # [PT-SIG]: 15 bytes
MAX_FILE = 700_000                         # bytes: the file stays small enough to read


# ---- the rules ------------------------------------------------------------------------------
def leaf_length(version, n):
    """[PT-LEAF]: 15 + 1,953 n bytes for version 0, 47 + 1,953 n for version 1."""
    return 3 + n * (1 + PK_LEN) + 4 + 8 + (32 if version == 1 else 0)


def valid_relative(relative):
    """[PT-LEAF]: only bits 0-15 and 22, and a time-based lock (bit 22) of at least one unit."""
    return not relative & ~RELATIVE_BITS and not (relative & TIME_FLAG and not relative & 0xFFFF)


def parse_leaf(leaf):
    """[PT-LEAF]: the fields of a valid leaf, or None for an invalid one."""
    if len(leaf) < 3 or leaf[0] not in (0, 1):                 # the leaf version is 0 or 1
        return None
    version, m, n = leaf[0], leaf[1], leaf[2]
    if not 1 <= m <= n <= MAX_KEYS:
        return None
    if len(leaf) != leaf_length(version, n):                    # exactly the length version and n give
        return None
    keys, at = [], 3
    for _ in range(n):
        if leaf[at] != KEY_TYPE_MLDSA65:
            return None
        keys.append(leaf[at + 1:at + 1 + PK_LEN])
        at += 1 + PK_LEN
    if len(set(keys)) != n:                                     # no key twice, adjacent or not ([LOCK-3])
        return None
    relative = int.from_bytes(leaf[at:at + 4], "little")       # [CONV-1]
    absolute = int.from_bytes(leaf[at + 4:at + 12], "little")
    if not valid_relative(relative):
        return None
    return {"version": version, "m": m, "n": n, "keys": keys, "relative": relative,
            "absolute": absolute, "hash_lock": leaf[at + 12:at + 44] if version == 1 else None}


def encode_leaf(f):
    """The inverse of parse_leaf, for the self-check: one encoding per leaf."""
    return (bytes([f["version"], f["m"], f["n"]])
            + b"".join(bytes([KEY_TYPE_MLDSA65]) + pk for pk in f["keys"])
            + u32(f["relative"]) + u64(f["absolute"]) + (f["hash_lock"] or b""))


def leaf_hash(leaf):
    """[PT-TREE], [HASH-2]: computed for any byte string, valid leaf or not."""
    return tagged("LTR/ptleaf", leaf)


def branch(a, b):
    """[PT-TREE]: B(a, b). Python compares equal-length bytes byte by byte as unsigned values."""
    return tagged("LTR/ptbranch", min(a, b) + max(a, b))


def fold(start, path):
    """[PT-TREE]: h <- B(h, s) for each 32-byte s of the path, from h = start; None for a path whose
    length is not a multiple of 32 or is above 256 bytes. An empty path gives the leaf hash itself."""
    if len(path) % 32 or len(path) > MAX_PATH:
        return None
    h = start
    for k in range(0, len(path), 32):
        h = branch(h, path[k:k + 32])
    return h


def tree_message(sighash, lhash):
    """[PT-SIG]: m_tree(i) = TaggedHash("LTR/ptsig", sighash(i) || leaf_hash)."""
    return tagged("LTR/ptsig", sighash + lhash)


def time_ok(tx_version, lock_time, sequence, relative, absolute):
    """[PT-TIME] for one input against its leaf. Zero means no lock. [TX-8] and [TX-9] then enforce
    the wait itself; this is only the check that the transaction asks them to."""
    if relative:
        if tx_version < 2 or sequence & DISABLE_FLAG:
            return False
        if sequence & TIME_FLAG != relative & TIME_FLAG:
            return False
        if sequence & 0xFFFF < relative & 0xFFFF:
            return False
    if absolute:
        if (lock_time < LOCKTIME_THRESHOLD) != (absolute < LOCKTIME_THRESHOLD):
            return False
        if lock_time < absolute or sequence == SEQUENCE_FINAL:
            return False
    return True


def hash_lock_ok(preimage, hash_lock):
    """[PT-HASH]: exactly 32 bytes, and plain SHA-256 (not a tagged hash) gives the hash lock."""
    return len(preimage) == 32 and sha256(preimage) == hash_lock


# ---- the vectors ----------------------------------------------------------------------------
def key(k):
    """A stand-in for an ML-DSA-65 public key: 1,952 distinct bytes from SHA-256 of a counter. The
    leaf rules check only the key type, the length and that no key appears twice."""
    return b"".join(sha256(b"ptree key" + u32(k) + bytes([j])) for j in range(PK_LEN // 32))


K = [key(k) for k in range(17)]
PREIMAGE = sha256(b"ptree preimage")
HASH_LOCK = sha256(PREIMAGE)


def raw_leaf(version, m, n, keys, relative=0, absolute=0, hash_lock=b"", types=None):
    types = types or [KEY_TYPE_MLDSA65] * len(keys)
    return (bytes([version, m, n]) + b"".join(bytes([t]) + pk for t, pk in zip(types, keys))
            + u32(relative) + u64(absolute) + hash_lock)


def v0(m, keys, **kw):
    return raw_leaf(0, m, len(keys), keys, **kw)


def v1(m, keys, **kw):
    return raw_leaf(1, m, len(keys), keys, hash_lock=HASH_LOCK, **kw)


def leaf_cases():
    """(comment, leaf, expected validity): the expectation is written down here from the SPEC and
    checked against parse_leaf."""
    last_byte_twin = K[1][:-1] + bytes([K[1][-1] ^ 1])
    base0, base1 = v0(1, K[:1]), v1(1, K[:1])
    return [
        ("version 0, 1-of-1, no locks (1,968 bytes)", base0, True),
        ("version 1, 1-of-1, no locks, a hash lock (2,000 bytes)", base1, True),
        ("version 0, 1-of-2 (m < n)", v0(1, K[:2]), True),
        ("version 0, 2-of-2", v0(2, K[:2]), True),
        ("version 1, 2-of-3 (m < n)", v1(2, K[:3]), True),
        ("version 1, 16-of-16, the largest leaf (31,295 bytes), relative 144 blocks, absolute 1,000,000",
         v1(16, K[:16], relative=144, absolute=1_000_000), True),
        ("version 0, 3-of-16 (31,263 bytes)", v0(3, K[:16]), True),
        ("two keys that differ only in their last byte are distinct", v0(2, [K[1], last_byte_twin]), True),
        ("relative = 1 (one block)", v0(1, K[:1], relative=1), True),
        ("relative = 0xFFFF (65,535 blocks)", v0(1, K[:1], relative=0xFFFF), True),
        ("relative = 0x0040_0001 (512 s)", v0(1, K[:1], relative=0x0040_0001), True),
        ("relative = 0x0040_FFFF (65,535 x 512 s)", v1(1, K[:1], relative=0x0040_FFFF), True),
        ("absolute = 1 (height 1)", v0(1, K[:1], absolute=1), True),
        ("absolute = 499,999,999 (the largest height)", v0(1, K[:1], absolute=499_999_999), True),
        ("absolute = 500,000,000 (the smallest time)", v1(1, K[:1], absolute=500_000_000), True),
        ("absolute = 2^64 - 1", v0(1, K[:1], absolute=2 ** 64 - 1), True),
        ("version 1 with both locks: relative 0x0040_00A8 (168 x 512 s) and absolute 1,700,000,000",
         v1(1, [K[1]], relative=0x0040_00A8, absolute=1_700_000_000), True),
        ("leaf version 2 (a version 0 body)", raw_leaf(2, 1, 1, K[:1]), False),
        ("leaf version 0xFF (a version 1 body)", raw_leaf(0xFF, 1, 1, K[:1], hash_lock=HASH_LOCK), False),
        ("version byte 1 on a version 0 body (32 bytes short of version 1)", raw_leaf(1, 1, 1, K[:1]), False),
        ("version byte 0 on a version 1 body (32 bytes too long for version 0)",
         raw_leaf(0, 1, 1, K[:1], hash_lock=HASH_LOCK), False),
        ("m = 0", v0(0, K[:1]), False),
        ("m = 0 on a version 1 leaf", v1(0, K[:2]), False),
        ("m > n (m = 2, n = 1)", v0(2, K[:1]), False),
        ("m > n (m = 3, n = 2)", v1(3, K[:2]), False),
        ("n = 0 and m = 0, at the 15 bytes the formula gives for n = 0", raw_leaf(0, 0, 0, []), False),
        ("n = 0 and m = 1, at 15 bytes", raw_leaf(0, 1, 0, []), False),
        ("n = 17, at the length 17 keys give (33,216 bytes)", v0(1, K[:17]), False),
        ("n = 255 with a body of one key", raw_leaf(0, 1, 255, K[:1]), False),
        ("one byte short", base0[:-1], False),
        ("one trailing byte", base0 + b"\x00", False),
        ("version 1, one byte short (the hash lock is 31 bytes)", base1[:-1], False),
        ("version 1, one trailing byte", base1 + b"\x00", False),
        ("empty", b"", False),
        ("1 byte long (the version)", b"\x00", False),
        ("2 bytes long (version and m)", b"\x00\x01", False),
        ("3 bytes long (version, m = 1, n = 1, nothing else)", b"\x00\x01\x01", False),
        ("key_type 0x00", raw_leaf(0, 1, 1, K[:1], types=[0x00]), False),
        ("key_type 0x02 on the second key", raw_leaf(0, 1, 2, K[:2], types=[0x01, 0x02]), False),
        ("key_type 0x03 on the first key", raw_leaf(1, 1, 2, K[:2], types=[0x03, 0x01], hash_lock=HASH_LOCK),
         False),
        ("duplicate keys, adjacent (2-of-2 of one key)", v0(2, [K[0], K[0]]), False),
        ("duplicate keys, adjacent (keys 2 and 3 of 3)", v0(1, [K[0], K[1], K[1]]), False),
        ("duplicate keys, not adjacent (keys 1 and 3 of 3)", v1(1, [K[0], K[1], K[0]]), False),
        ("relative with bit 16 set (0x0001_0001)", v0(1, K[:1], relative=0x0001_0001), False),
        ("relative with bit 21 set (0x0020_0001)", v0(1, K[:1], relative=0x0020_0001), False),
        ("relative with bit 23 set (0x0080_0001)", v0(1, K[:1], relative=0x0080_0001), False),
        ("relative with bit 31 set (0x8000_0001)", v0(1, K[:1], relative=0x8000_0001), False),
        ("relative with bits 22 and 16 set (0x0041_0001)", v1(1, K[:1], relative=0x0041_0001), False),
        ("relative with bit 22 set and its low 16 bits zero (0x0040_0000)",
         v0(1, K[:1], relative=0x0040_0000), False),
        ("relative = 0xFFFF_FFFF", v0(1, K[:1], relative=0xFFFF_FFFF), False),
    ]


def leaves(problems):
    out = []
    for comment, leaf, expect in leaf_cases():
        f = parse_leaf(leaf)
        if (f is not None) != expect:
            problems.append(f"leaf '{comment}': valid is {f is not None}, the case says {expect}")
        e = {"comment": comment, "leaf": leaf.hex(), "valid": f is not None, "leaf_hash": leaf_hash(leaf).hex()}
        if f is not None:
            if encode_leaf(f) != leaf or len(leaf) != leaf_length(f["version"], f["n"]):
                problems.append(f"leaf '{comment}': does not re-encode to itself")
            e.update({"version": f["version"], "m": f["m"], "n": f["n"], "relative": f["relative"],
                      "absolute": f["absolute"],
                      "hash_lock": None if f["hash_lock"] is None else f["hash_lock"].hex()})
        out.append(e)
    largest = max(len(bytes.fromhex(e["leaf"])) for e in out if e["valid"])
    if largest != 31_295 or leaf_length(1, MAX_KEYS) != 31_295 or leaf_length(0, 1) != 1_968:
        problems.append(f"the largest valid leaf is {largest} bytes, not 31,295")
    # The largest spend fits the witness caps of §3: 20 items of at most 40,000 bytes.
    if 3 + MAX_KEYS > 20 or leaf_length(1, MAX_KEYS) > 40_000:
        problems.append("the largest policy-tree witness does not fit the witness caps")
    return out


def h32(label, k=0):
    return sha256(b"ptree " + label.encode() + u32(k))


def branches(problems):
    x = h32("branch")
    a, b = h32("a"), h32("b")
    pairs = [
        (a, b), (b, a),                                          # one pair in both orders
        (a, a),                                                  # equal children
        (x[:31] + b"\x00", x[:31] + b"\x01"), (x[:31] + b"\x01", x[:31] + b"\x00"),   # differ in the last byte
        (b"\x7f" + x[1:], b"\x80" + x[1:]), (b"\x80" + x[1:], b"\x7f" + x[1:]),     # unsigned byte order
        (bytes(32), b"\xff" * 32), (b"\xff" * 32, bytes(32)),
        (bytes(32), bytes(32)),
    ]
    out = []
    for p, q in pairs:
        hsh = branch(p, q)
        if hsh != branch(q, p) or hsh != tagged("LTR/ptbranch", (p + q) if p <= q else (q + p)):
            problems.append(f"branch {p.hex()} {q.hex()}: B(a, b) != B(b, a)")
        out.append({"a": p.hex(), "b": q.hex(), "hash": hsh.hex()})
    if branch(b"\x7f" + x[1:], b"\x80" + x[1:]) != tagged("LTR/ptbranch", b"\x7f" + x[1:] + b"\x80" + x[1:]):
        problems.append("byte 0x7f does not sort before 0x80")
    return out


def tree_root(node):
    """A tree as nested pairs of leaf hashes, hashed from the bottom: a second way to the root."""
    return node if isinstance(node, bytes) else branch(tree_root(node[0]), tree_root(node[1]))


def tree_paths(node):
    """(leaf hash, path) for every leaf of a tree, each path from the leaf up."""
    if isinstance(node, bytes):
        return [(node, b"")]
    left, right = node
    return ([(lh, p + tree_root(right)) for lh, p in tree_paths(left)]
            + [(lh, p + tree_root(left)) for lh, p in tree_paths(right)])


def paths(problems):
    start = leaf_hash(v0(1, K[:1]))
    sib = [h32("sibling", k) for k in range(10)]
    cases = [
        ("length 0: a tree of one leaf, whose root is the leaf hash", start, b""),
        ("length 32: one sibling", start, sib[0]),
        ("length 32: the sibling equals the leaf hash", start, start),
        ("length 64: two siblings", start, sib[0] + sib[1]),
        ("length 64: the same two siblings in the other order give another root", start, sib[1] + sib[0]),
        ("length 96: three siblings", start, b"".join(sib[:3])),
        ("length 256: eight siblings, the most a path may have", start, b"".join(sib[:8])),
        ("length 288: nine siblings, one too many", start, b"".join(sib[:9])),
        ("length 320: ten siblings", start, b"".join(sib[:10])),
        ("length 31: not a multiple of 32", start, sib[0][:31]),
        ("length 33: not a multiple of 32", start, sib[0] + b"\x00"),
        ("length 1", start, b"\x00"),
        ("length 255: eight siblings less one byte", start, b"".join(sib[:8])[:-1]),
        ("length 257: eight siblings and one byte", start, b"".join(sib[:8]) + b"\x00"),
    ]
    expect_root = {0, 32, 64, 96, 256}
    out = []
    for comment, lh, path in cases:
        root = fold(lh, path)
        if (root is not None) != (len(path) in expect_root):
            problems.append(f"path '{comment}': root {root}")
        out.append({"comment": comment, "leaf_hash": lh.hex(), "path": path.hex(),
                    "root": None if root is None else root.hex()})
    # Real trees: every leaf's path folds to the root hashed from the bottom, whatever side it is on.
    five = [leaf_hash(leaf) for _, leaf, valid in leaf_cases() if valid][:5]
    deep = h32("deep leaf", 0)
    for k in range(1, 9):
        deep = (deep, h32("deep leaf", k))
    for name, tree in [("((L0, L1), (L2, (L3, L4))), five valid leaves above", ((five[0], five[1]),
                                                                                  (five[2], (five[3], five[4])))),
                       ("a 9-leaf tree, each leaf one level above the last", deep)]:
        root = tree_root(tree)
        for k, (lh, path) in enumerate(tree_paths(tree)):
            if fold(lh, path) != root:
                problems.append(f"tree {name}: leaf {k} folds elsewhere")
            if name.startswith("a 9-leaf") and k not in (0, 1):
                continue                                         # the two deepest leaves are enough
            out.append({"comment": f"leaf {k} of the tree {name}: {len(path) // 32} siblings",
                        "leaf_hash": lh.hex(), "path": path.hex(), "root": root.hex()})
    return out


def messages():
    s, lh = h32("sighash"), leaf_hash(v1(2, K[:3]))
    pairs = [(bytes(32), bytes(32)), (s, lh), (lh, s), (s, leaf_hash(v0(1, K[:1]))), (b"\xff" * 32, lh)]
    return [{"sighash": a.hex(), "leaf_hash": b.hex(), "message": tree_message(a, b).hex()} for a, b in pairs]


def time_cases():
    """(comment, tx_version, lock_time, sequence, relative, absolute, expected): one input against its leaf."""
    T = TIME_FLAG
    F = SEQUENCE_FINAL
    return [
        ("no locks: version 1, lock_time 0, final sequence", 1, 0, F, 0, 0, True),
        ("no locks: version 2, any lock_time and sequence", 2, 777, 0x8000_0005, 0, 0, True),
        ("no locks: version 0", 0, 600_000_000, 0, 0, 0, True),
        # relative, height-based
        ("relative 10 blocks: version 1 transaction", 1, 0, 10, 10, 0, False),
        ("relative 10 blocks: version 2, sequence 10 (equal)", 2, 0, 10, 10, 0, True),
        ("relative 10 blocks: version 3 (at least 2)", 3, 0, 10, 10, 0, True),
        ("relative 10 blocks: sequence 9 (below)", 2, 0, 9, 10, 0, False),
        ("relative 10 blocks: sequence 11 (above)", 2, 0, 11, 10, 0, True),
        ("relative 10 blocks: sequence with bit 31 set", 2, 0, DISABLE_FLAG | 10, 10, 0, False),
        ("relative 10 blocks: final sequence", 2, 0, F, 10, 0, False),
        ("relative 10 blocks: sequence time-based (bit 22 set), 10 units", 2, 0, T | 10, 10, 0, False),
        ("relative 10 blocks: sequence 0x00BF_000A, bits 16-21 and 23 set (not looked at)",
         2, 0, 0x00BF_000A, 10, 0, True),
        ("relative 0xFFFF blocks: sequence 0xFFFF", 2, 0, 0xFFFF, 0xFFFF, 0, True),
        ("relative 0xFFFF blocks: sequence 0xFFFE", 2, 0, 0xFFFE, 0xFFFF, 0, False),
        ("relative 1 block: sequence 0 (below)", 2, 0, 0, 1, 0, False),
        # relative, time-based
        ("relative 10 x 512 s: sequence 0x0040_000A (equal)", 2, 0, T | 10, T | 10, 0, True),
        ("relative 10 x 512 s: sequence 0x0040_0009 (below)", 2, 0, T | 9, T | 10, 0, False),
        ("relative 10 x 512 s: sequence 0x0040_000B (above)", 2, 0, T | 11, T | 10, 0, True),
        ("relative 10 x 512 s: sequence 10, height-based (bit 22 clear)", 2, 0, 10, T | 10, 0, False),
        ("relative 10 x 512 s: version 1 transaction", 1, 0, T | 10, T | 10, 0, False),
        ("relative 10 x 512 s: bit 31 set too", 2, 0, DISABLE_FLAG | T | 10, T | 10, 0, False),
        ("relative 0x0040_FFFF: sequence 0x0040_FFFF", 2, 0, T | 0xFFFF, T | 0xFFFF, 0, True),
        # absolute, height-based
        ("absolute height 1,000: lock_time 1,000 (equal)", 2, 1_000, 0xFFFF_FFFE, 0, 1_000, True),
        ("absolute height 1,000: lock_time 999 (below)", 2, 999, 0xFFFF_FFFE, 0, 1_000, False),
        ("absolute height 1,000: lock_time 1,001 (above)", 2, 1_001, 0xFFFF_FFFE, 0, 1_000, True),
        ("absolute height 1,000: lock_time 0", 2, 0, 0xFFFF_FFFE, 0, 1_000, False),
        ("absolute height 1,000: lock_time 1,000, final sequence 0xFFFF_FFFF", 2, 1_000, F, 0, 1_000, False),
        ("absolute height 1,000: version 1 transaction (no version needed)", 1, 1_000, 0, 0, 1_000, True),
        ("absolute height 1,000: lock_time 600,000,000, a time", 2, 600_000_000, 0, 0, 1_000, False),
        ("absolute height 1: lock_time 1", 1, 1, 0xFFFF_FFFE, 0, 1, True),
        # absolute, time-based
        ("absolute time 600,000,000: lock_time 600,000,000 (equal)", 2, 600_000_000, 0, 0, 600_000_000, True),
        ("absolute time 600,000,000: lock_time 599,999,999 (below)", 2, 599_999_999, 0, 0, 600_000_000, False),
        ("absolute time 600,000,000: lock_time 600,000,001 (above)", 2, 600_000_001, 0, 0, 600_000_000, True),
        ("absolute time 600,000,000: lock_time 1,000, a height", 2, 1_000, 0, 0, 600_000_000, False),
        ("absolute time 600,000,000: final sequence", 2, 600_000_000, F, 0, 600_000_000, False),
        ("absolute 2^64 - 1: lock_time 2^64 - 1", 2, 2 ** 64 - 1, 0xFFFF_FFFE, 0, 2 ** 64 - 1, True),
        # the 500,000,000 boundary
        ("absolute 499,999,999 (height): lock_time 499,999,999", 2, 499_999_999, 0, 0, 499_999_999, True),
        ("absolute 499,999,999 (height): lock_time 500,000,000, a time although larger",
         2, 500_000_000, 0, 0, 499_999_999, False),
        ("absolute 500,000,000 (time): lock_time 500,000,000", 2, 500_000_000, 0, 0, 500_000_000, True),
        ("absolute 500,000,000 (time): lock_time 499,999,999, a height", 2, 499_999_999, 0, 0, 500_000_000, False),
        # both locks
        ("relative 144 blocks and absolute height 1,000: both met", 2, 1_000, 144, 144, 1_000, True),
        ("relative 144 blocks and absolute height 1,000: lock_time 999", 2, 999, 144, 144, 1_000, False),
        ("relative 144 blocks and absolute height 1,000: sequence 143", 2, 1_000, 143, 144, 1_000, False),
        ("relative 144 blocks and absolute height 1,000: version 1", 1, 1_000, 144, 144, 1_000, False),
        ("relative 0x0040_00A8 and absolute time 1,700,000,000: both met",
         2, 1_700_000_000, T | 0xA8, T | 0xA8, 1_700_000_000, True),
        ("relative 0x0040_00A8 and absolute time 1,700,000,000: sequence height-based",
         2, 1_700_000_000, 0xA8, T | 0xA8, 1_700_000_000, False),
    ]


def time_vectors(problems):
    out = []
    for comment, ver, lt, seq, rel, ab, expect in time_cases():
        ok = time_ok(ver, lt, seq, rel, ab)
        if ok != expect or not valid_relative(rel):
            problems.append(f"time '{comment}': ok is {ok}, the case says {expect}")
        out.append({"comment": comment, "tx_version": ver, "lock_time": lt, "sequence": seq,
                    "relative": rel, "absolute": ab, "ok": ok})
    return out


def hash_lock_vectors(problems):
    p31, p33 = PREIMAGE[:31], PREIMAGE + b"\x00"
    cases = [
        ("the right 32-byte preimage", PREIMAGE, HASH_LOCK, True),
        ("31 bytes, with the hash lock SHA256 of those 31 bytes: the length alone fails", p31, sha256(p31), False),
        ("33 bytes, with the hash lock SHA256 of those 33 bytes: the length alone fails", p33, sha256(p33), False),
        ("a wrong 32-byte preimage", sha256(b"ptree wrong preimage"), HASH_LOCK, False),
        ("empty, with the hash lock SHA256 of nothing", b"", sha256(b""), False),
        ("empty, against the leaf's hash lock", b"", HASH_LOCK, False),
        ("the right preimage against SHA256d of it", PREIMAGE, sha256(HASH_LOCK), False),
        ("the right preimage against a tagged hash of it (plain SHA-256 is required)", PREIMAGE,
         tagged("LTR/ptleaf", PREIMAGE), False),
    ]
    out = []
    for comment, pre, lock, expect in cases:
        ok = hash_lock_ok(pre, lock)
        if ok != expect:
            problems.append(f"hash lock '{comment}': ok is {ok}, the case says {expect}")
        out.append({"comment": comment, "preimage": pre.hex(), "hash_lock": lock.hex(), "ok": ok})
    return out


COMMENT = [
    "Policy-tree vectors (output version 0x05): SPEC [PT-TREE], [PT-LEAF], [PT-HASH], [PT-TIME], [PT-SIG] (ADR 0019).",
    "Generated by scripts/vectors/ptree_ref.py, an independent Python implementation written from docs/SPEC.md alone.",
    "Hex is lowercase in natural byte order ([CONV-2]); integers are JSON numbers; leaf integers are little-endian.",
    "leaves: leaf_hash = TaggedHash(\"LTR/ptleaf\", leaf) for every entry; version, m, n, relative, absolute and",
    "  hash_lock (null for version 0) only for a valid leaf ([PT-LEAF]). Keys are stand-ins: 1,952 bytes from SHA-256",
    "  of a counter, since the leaf rules check only key type, length and distinctness.",
    "branches: hash = B(a, b) = TaggedHash(\"LTR/ptbranch\", min(a, b) || max(a, b)), compared byte by byte, unsigned.",
    "paths: root = h after h <- B(h, s) for each 32-byte s of path in order, from h = leaf_hash; null when the path",
    "  length is not a multiple of 32 or is above 256 bytes ([PT-TREE]).",
    "messages: message = TaggedHash(\"LTR/ptsig\", sighash || leaf_hash), the message ML-DSA-65 signs with the",
    "  context \"LATARIS/tree/v1\" ([PT-SIG]).",
    "time: whether one input (the transaction's version and lock_time, the input's sequence) meets its leaf's",
    "  relative and absolute locks ([PT-TIME]); only valid relative values.",
    "hash_locks: whether a preimage opens a hash lock: exactly 32 bytes and plain SHA256(preimage) = hash_lock ([PT-HASH]).",
]


def build():
    problems = []
    if len(TREE_CONTEXT) != 15:
        problems.append("the tree context is not 15 bytes")
    doc = {
        "_comment": COMMENT,
        "leaves": leaves(problems),
        "branches": branches(problems),
        "paths": paths(problems),
        "messages": messages(),
        "time": time_vectors(problems),
        "hash_locks": hash_lock_vectors(problems),
    }
    text = json.dumps(doc, indent=1) + "\n"
    if len(text) > MAX_FILE:
        problems.append(f"the file is {len(text)} bytes, above {MAX_FILE}")
    return doc, text, problems


def main():
    doc, text, problems = build()
    counts = ", ".join(f"{len(v)} {k}" for k, v in doc.items() if k != "_comment")
    if "--check" in sys.argv:
        if not OUT.exists() or OUT.read_text() != text:
            problems.append(f"{OUT} differs from the reference: run python3 -I scripts/vectors/ptree_ref.py")
    elif not problems:
        OUT.write_text(text)
        print(f"wrote {OUT} ({len(text)} bytes)")
    for p in problems:
        print(f"PTREE: {p}", file=sys.stderr)
    if not problems:
        print(f"policy-tree vectors: {counts} agree with the reference")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
