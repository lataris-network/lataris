"""Independent reference for SPEC §6: compact targets, ASERT ([DIFF-1]), subsidy, MTP and genesis.

Written from docs/SPEC.md alone. Output: testdata/consensus/consensus.json, checked by
crates/ltr-consensus/tests/consensus_vectors.rs. Run with: python3 -I scripts/vectors/consensus_ref.py
"""
import importlib.util
import json
import pathlib

HERE = pathlib.Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("spec_ref", HERE / "spec_ref.py")
ref = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ref)


def target_from_compact(bits):
    size, word = bits >> 24, bits & 0x007FFFFF
    if size <= 3:
        word >>= 8 * (3 - size)
        target = word
    else:
        target = word << (8 * (size - 3))
    if word and bits & 0x00800000:
        return None  # negative
    if word and (size > 34 or (word > 0xFF and size > 33) or (word > 0xFFFF and size > 32)):
        return None  # overflow
    if target == 0 or target >= 1 << 256:
        return None
    return target


def compact_from_target(t):
    size = (t.bit_length() + 7) // 8
    compact = (t << (8 * (3 - size))) if size <= 3 else (t >> (8 * (size - 3)))
    compact &= 0xFFFFFFFF
    if compact & 0x00800000:
        compact >>= 8
        size += 1
    return (compact & 0x007FFFFF) | (size << 24)


def trunc_div(a, b):
    """Signed division truncating toward zero (as SPEC [DIFF-1] requires)."""
    q = abs(a) // abs(b)
    return q if (a >= 0) == (b > 0) else -q


def asert(anchor_target, pow_limit, anchor_time, spacing, half_life, parent_height, parent_time, anchor_height=1):
    """Target for the block after a parent at parent_height >= anchor_height; the anchor block is at
    anchor_height (block 1, or the end of a launch period) with time anchor_time."""
    assert parent_height >= anchor_height >= 1
    time_delta = parent_time - anchor_time
    exponent = trunc_div((time_delta - spacing * (parent_height - anchor_height)) * 65536, half_life)
    shifts = exponent >> 16          # Python >> on negatives is floor, as required
    frac = exponent & 0xFFFF
    factor = 65536 + ((195766423245049 * frac + 971821376 * frac ** 2 + 5127 * frac ** 3 + 2 ** 47) >> 48)
    t = anchor_target * factor
    t = t << shifts if shifts >= 0 else t >> -shifts
    t >>= 16
    if t == 0:
        return 1
    return min(t, pow_limit)


# [SUBSIDY-1], SPEC §6.1 (ADR 0011): name -> (initial subsidy in units, halving interval).
SCHEDULE = {
    "main": (5 * 10 ** 8, 2_100_000),
    "devnet": (5 * 10 ** 8, 2_100_000),
    "regtest": (50 * 10 ** 8, 210_000),
}
# The launch period, SPEC §6.1 (ADR 0013): name -> (free blocks, launch half-life, launch end).
LAUNCH = {
    "main": (4_320, 3_600, 43_200),
    "devnet": (0, 0, 0),
    "regtest": (0, 0, 0),
}


def subsidy(h, network="regtest"):
    initial, interval = SCHEDULE[network]
    free = LAUNCH[network][0]
    if 1 <= h <= free:
        return 0
    halvings = h // interval
    return 0 if halvings >= 64 else initial >> halvings


def total_supply(network):
    """Summed block by block over the free period, then era by era (each era is constant).
    Height 0, the genesis block, issues nothing ([GEN-1]), so the first era has interval - 1 paying heights."""
    initial, interval = SCHEDULE[network]
    free = LAUNCH[network][0]
    first_era = sum(subsidy(h, network) for h in range(1, free + 1)) + (interval - 1 - free) * initial
    return first_era + sum(interval * (initial >> i) for i in range(1, 64))


def anchor_height(network, parent_height):
    """[DIFF-1]: block 1, or the end of the launch period once the parent has reached it."""
    end = LAUNCH[network][2]
    return end if end and parent_height >= end else 1


def half_life_after(network, parent_height):
    free, launch_l, end = LAUNCH[network]
    return launch_l if end and parent_height < end else NETS[network][4]


def mtp(times):
    """Median of up to the last 11 times, element n // 2 of the sorted list."""
    window = sorted(times[-11:])
    return window[len(window) // 2]


# SPEC §6.1, [GEN-1]: main's genesis is the launch block, with its own time and message; the test networks
# (devnet and regtest) share theirs.
MAIN_GENESIS_TIME = 1_797_292_800  # 2026-12-15T00:00:00Z, the launch
MAIN_MESSAGE = b"Lataris genesis 2026-12-15: post-quantum sound money, every coin mined"
TEST_GENESIS_TIME = 1_796_428_800  # 2026-12-05T00:00:00Z
TEST_MESSAGE = b"Lataris genesis 2026-12-06: post-quantum sound money, ML-DSA-65 + SHA-256"
GENESIS = {  # name: (time, message)
    "main": (MAIN_GENESIS_TIME, MAIN_MESSAGE),
    "devnet": (TEST_GENESIS_TIME, TEST_MESSAGE),
    "regtest": (TEST_GENESIS_TIME, TEST_MESSAGE),
}


def genesis_time(name):
    return GENESIS[name][0]


NETS = {  # name: (pow_limit_bits, genesis_bits, nonce, spacing, half_life) -- SPEC §6.1 (ADR 0022)
    "main": (0x1F00FFFF, 0x1F00FFFF, 0, 60, 172_800),
    "devnet": (0x1F3FFFFF, 0x1F00FFFF, 0, 30, 1_800),
    "regtest": (0x207FFFFF, 0x207FFFFF, 0, 600, 172_800),
}


RANDOMX = {"main": (4_096, 128), "devnet": (2_048, 64), "regtest": (64, 8)}  # E, G: SPEC §6.1, [POW-2]


def seed_height(network, h):
    """[POW-2]: the height of the block whose id keys a block at height h."""
    e, g = RANDOMX[network]
    return 0 if h <= e + g else (h - g - 1) // e * e


def genesis_hash(name, bits, nonce):
    time, message = GENESIS[name]
    cb = {"version": 1,
          "inputs": [{"txid": "00" * 32, "vout": 0xFFFFFFFF, "sequence": 0xFFFFFFFF, "witness": [name.encode().hex()]}],
          "outputs": [{"value": 0, "version": 0, "program": message.hex()}], "lock_time": 0}
    txid = ref.tagged("LTR/txid", ref.enc_base(cb))
    wtxid = ref.tagged("LTR/wtxid", ref.enc_wire(cb))
    header = (ref.u32(1) + bytes(32) + txid + wtxid + ref.u64(time) + ref.u32(bits) + ref.u64(nonce))
    # The block id ([HASH-3]). Genesis is exempt from proof of work ([GEN-1]): its nonce is 0, not mined.
    return ref.sha256(ref.sha256(header)).hex()


def main():
    compact_cases = []
    for bits in [0x1D00FFFF, 0x1E00FFFF, 0x1F00FFFF, 0x207FFFFF, 0x1B0404CB, 0x03008000, 0x01123456,
                 0x02123456, 0x04800001, 0x23000001, 0x22010000, 0x00000000, 0x01007FFF, 0x2100FFFF]:
        t = target_from_compact(bits)
        compact_cases.append({"bits": bits, "target": None if t is None else format(t, "064x"),
                              "recompact": None if t is None else compact_from_target(t)})

    asert_cases = []
    for name, (limit_bits, gbits, _, spacing, half_life) in NETS.items():
        if name == "regtest":
            continue
        anchor, limit = target_from_compact(gbits), target_from_compact(limit_bits)
        g_time = genesis_time(name)
        # Block 1 is mined some time after genesis; the schedule starts there.
        anchor_time = g_time + 31_536_000 + 12_345
        # A parent at height 0 means the block is block 1: genesis bits.
        asert_cases.append({"network": name, "parent_height": 0, "parent_time": g_time,
                            "anchor_height": 1, "anchor_time": g_time, "anchor_bits": gbits,
                            "target": format(anchor, "064x"),
                            "bits": compact_from_target(anchor)})
        # A made-up block at the end of the launch period, for the later anchor.
        end_time, end_bits = anchor_time + 7 * 86_400, 0x1C123456
        for parent_height in [1, 2, 3, 10, 100, 1000, 43_199, 43_200, 43_201, 50_000, 1_000_000]:
            a_height = anchor_height(name, parent_height)
            a_time, a_bits = (anchor_time, gbits) if a_height == 1 else (end_time, end_bits)
            hl = half_life_after(name, parent_height)
            for offset in [-10 * hl, -hl, -1234, -1, 0, 1, 777, hl, 3 * hl + 5, 400 * hl]:
                parent_time = a_time + spacing * (parent_height - a_height) + offset
                if parent_time < 0:
                    continue
                t = asert(target_from_compact(a_bits), limit, a_time, spacing, hl, parent_height, parent_time,
                          a_height)
                asert_cases.append({"network": name, "parent_height": parent_height, "parent_time": parent_time,
                                    "anchor_height": a_height, "anchor_time": a_time, "anchor_bits": a_bits,
                                    "target": format(t, "064x"), "bits": compact_from_target(t)})

    out = {
        "_comment": "Generated by scripts/vectors/consensus_ref.py, an independent Python implementation of SPEC §6.",
        "compact": compact_cases,
        "asert": asert_cases,
        "subsidy": [{"network": net, "height": h, "units": subsidy(h, net)}
                    for net, heights in [
                        ("regtest", [0, 1, 209_999, 210_000, 420_000, 630_000, 6_930_000, 13_230_000,
                                     13_440_000, 4_294_967_295]),
                        ("main", [0, 1, 4_320, 4_321, 2_099_999, 2_100_000, 4_200_000, 16_799_999, 16_800_000,
                                  58_799_999, 58_800_000, 60_899_999, 60_900_000, 134_400_000,
                                  4_294_967_295]),
                        ("devnet", [0, 2_100_000])]
                    for h in heights],
        "supply": {net: total_supply(net) for net in SCHEDULE},
        "mtp": [{"times": ts, "mtp": mtp(ts)} for ts in
                [[5], [5, 1], [3, 1, 2], list(range(20)), [9, 1, 8, 2, 7, 3, 6, 4, 5, 0, 10, 100]]],
        "genesis": {name: genesis_hash(name, gbits, nonce) for name, (_, gbits, nonce, _, _) in NETS.items()},
        "seed_height": [{"network": net, "height": h, "seed_height": seed_height(net, h)}
                        for net, (e, g) in RANDOMX.items()
                        for h in sorted({0, 1, e - 1, e, e + g, e + g + 1, 2 * e + g, 2 * e + g + 1,
                                         5 * e + g, 5 * e + g + 1, 1_000_003, 4_294_967_295})],
    }
    path = HERE.parents[1] / "testdata" / "consensus" / "consensus.json"
    path.write_text(json.dumps(out, indent=1) + "\n")
    print("wrote", path, len(asert_cases), "asert cases")


if __name__ == "__main__":
    main()
