"""Independent reference implementation of SPEC §1–§5 (encoding, ids, weight, merkle, sighash).

Written from docs/SPEC.md alone, without reading the Rust code. Its output,
testdata/consensus/primitives.json, is checked byte-for-byte by
crates/ltr-primitives/tests/spec_vectors.rs. Run with: python3 -I scripts/vectors/spec_ref.py
"""
import hashlib
import json
import pathlib
import struct


def sha256(b):
    return hashlib.sha256(b).digest()


def tagged(tag, msg):
    """[HASH-1]."""
    t = sha256(tag.encode())
    return sha256(t + t + msg)


def u32(n):
    return struct.pack("<I", n)


def u64(n):
    return struct.pack("<Q", n)


def compact(n):
    """[SER-1]: the minimal encoding."""
    if n < 0xFD:
        return bytes([n])
    if n <= 0xFFFF:
        return b"\xfd" + struct.pack("<H", n)
    if n <= 0xFFFFFFFF:
        return b"\xfe" + u32(n)
    return b"\xff" + u64(n)


def var_bytes(b):
    return compact(len(b)) + b


def enc_lock(lock):
    return bytes([lock["version"]]) + var_bytes(bytes.fromhex(lock["program"]))


def enc_out(o):
    return u64(o["value"]) + enc_lock(o)


def enc_outpoint(i):
    return bytes.fromhex(i["txid"]) + u32(i["vout"])


def enc_base(tx):
    b = u32(tx["version"]) + compact(len(tx["inputs"]))
    for i in tx["inputs"]:
        b += enc_outpoint(i) + u32(i["sequence"])
    b += compact(len(tx["outputs"]))
    for o in tx["outputs"]:
        b += enc_out(o)
    return b + u64(tx["lock_time"])


def enc_wire(tx):
    w = enc_base(tx)
    for i in tx["inputs"]:
        items = [bytes.fromhex(x) for x in i["witness"]]
        w += compact(len(items)) + b"".join(var_bytes(x) for x in items)
    return w


def merkle(leaves):
    """[HASH-4]."""
    level = list(leaves)
    while len(level) > 1:
        nxt = []
        for k in range(0, len(level), 2):
            pair = level[k:k + 2]
            nxt.append(tagged("LTR/merkle", pair[0] + pair[1]) if len(pair) == 2 else pair[0])
        level = nxt
    return level[0]


def sighash(tx, spent, genesis, index):
    h = lambda parts: sha256(b"".join(parts))
    msg = (bytes.fromhex(genesis) + bytes([1]) + u32(tx["version"]) + u64(tx["lock_time"])
           + h(enc_outpoint(i) for i in tx["inputs"])
           + h(u64(s["value"]) for s in spent)
           + h(enc_lock(s) for s in spent)
           + h(u32(i["sequence"]) for i in tx["inputs"])
           + h(enc_out(o) for o in tx["outputs"])
           + u32(index))
    return tagged("LTR/sighash", msg)


def describe(tx, spent=None, genesis=None):
    base, wire = enc_base(tx), enc_wire(tx)
    expect = {
        "base_hex": base.hex(), "wire_hex": wire.hex(),
        "txid": tagged("LTR/txid", base).hex(), "wtxid": tagged("LTR/wtxid", wire).hex(),
        "weight": 4 * len(base) + (len(wire) - len(base)),
    }
    if spent is not None:
        expect["sighash"] = [sighash(tx, spent, genesis, k).hex() for k in range(len(tx["inputs"]))]
    return expect


def main():
    H = lambda b: b.hex()
    GENESIS = sha256(b"vector-genesis").hex()

    coinbase = {
        "version": 1,
        "inputs": [{"txid": "00" * 32, "vout": 0xFFFFFFFF, "sequence": 0xFFFFFFFF, "witness": ["0102"]}],
        "outputs": [{"value": 5_000_000_000, "version": 1, "program": H(bytes(range(32)))},
                    {"value": 0, "version": 0, "program": H(b"hello")}],
        "lock_time": 7,
    }
    spend = {
        "version": 2,
        "inputs": [
            {"txid": H(sha256(b"a")), "vout": 0, "sequence": 0xFFFFFFFE, "witness": [H(b"\x11" * 1952), H(b"\x22" * 3309)]},
            {"txid": H(sha256(b"b")), "vout": 3, "sequence": 144, "witness": []},
        ],
        "outputs": [{"value": 123_456_789, "version": 2, "program": H(b"\x33" * 32)},
                    {"value": 1, "version": 9, "program": ""}],
        "lock_time": 500_000_001,
    }
    big_counts = {  # exercises 3-byte CompactSize for the output count and a 3-byte witness length
        "version": 1,
        "inputs": [{"txid": H(sha256(b"c")), "vout": 1, "sequence": 0, "witness": [H(b"\x44" * 300)]}],
        "outputs": [{"value": k, "version": 1, "program": H(bytes([k % 256]) * 32)} for k in range(253)],
        "lock_time": 0,
    }
    spent_for_spend = [{"value": 200_000_000, "version": 1, "program": H(b"\x55" * 32)},
                       {"value": 7, "version": 2, "program": H(b"\x66" * 32)}]

    leaves = [sha256(bytes([k])) for k in range(7)]
    merkle_cases = [{"leaves": [H(l) for l in leaves[:n]], "root": H(merkle(leaves[:n]))} for n in range(1, 8)]

    header = {"version": 1, "prev_hash": H(sha256(b"prev")), "merkle_root": H(sha256(b"m")),
              "witness_root": H(sha256(b"w")), "time": 1_765_000_000, "bits": 0x207FFFFF, "nonce": 42}
    hb = (u32(header["version"]) + bytes.fromhex(header["prev_hash"]) + bytes.fromhex(header["merkle_root"])
          + bytes.fromhex(header["witness_root"]) + u64(header["time"]) + u32(header["bits"]) + u64(header["nonce"]))
    assert len(hb) == 120

    out = {
        "_comment": "Generated by scripts/vectors/spec_ref.py, an independent Python implementation of SPEC §1-§5.",
        "genesis": GENESIS,
        "tagged_hash": {tag: tagged(tag, b"abc").hex() for tag in  # [HASH-2]: every tag in use
                        ["LTR/txid", "LTR/wtxid", "LTR/merkle", "LTR/sighash", "LTR/p2pqh", "LTR/p2pqms",
                         "LTR/addrman", "LTR/sigcache", "LTR/p2pid", "LTR/p2pauth", "LTR/cmpct",
                         "LTR/presync", "LTR/cfilter", "LTR/cfheader", "LTR/p2slh", "LTR/p2hyb",
                         "LTR/ptleaf", "LTR/ptbranch", "LTR/ptsig", "LTR/swappre", "LTR/swapmemo",
                         "LTR/swapterms"]},
        "transactions": [
            {"name": "coinbase", "tx": coinbase, "expect": describe(coinbase)},
            {"name": "two-input spend", "tx": spend, "spent": spent_for_spend,
             "expect": describe(spend, spent_for_spend, GENESIS)},
            {"name": "253 outputs", "tx": big_counts, "expect": describe(big_counts)},
        ],
        "merkle": merkle_cases,
        "header": {"fields": header, "hex": hb.hex(), "hash": sha256(sha256(hb)).hex()},
    }
    path = pathlib.Path(__file__).resolve().parents[2] / "testdata" / "consensus" / "primitives.json"
    path.write_text(json.dumps(out, indent=1) + "\n")
    print("wrote", path, path.stat().st_size, "bytes")


if __name__ == "__main__":
    main()
