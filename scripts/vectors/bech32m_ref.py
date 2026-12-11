"""Independent Bech32/Bech32m reference (transcribed from BIP173/BIP350 reference code).

Produces cross-check vectors for crates/ltr-primitives/src/address.rs, and with `--check [wal8.json]`
checks the shared address vectors (packages/sdk/vectors/wal8.json) with its own decoder.
"""
import json
import sys

CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
BECH32, BECH32M = 1, 0x2BC830A3


def polymod(values):
    gen = [0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3]
    chk = 1
    for v in values:
        b = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ v
        for i in range(5):
            chk ^= gen[i] if ((b >> i) & 1) else 0
    return chk


def hrp_expand(hrp):
    return [ord(x) >> 5 for x in hrp] + [0] + [ord(x) & 31 for x in hrp]


def create_checksum(hrp, data, const):
    values = hrp_expand(hrp) + data
    pm = polymod(values + [0] * 6) ^ const
    return [(pm >> 5 * (5 - i)) & 31 for i in range(6)]


def convertbits(data, frombits, tobits, pad=True):
    acc = bits = 0
    ret = []
    maxv = (1 << tobits) - 1
    for value in data:
        acc = (acc << frombits) | value
        bits += frombits
        while bits >= tobits:
            bits -= tobits
            ret.append((acc >> bits) & maxv)
    if pad and bits:
        ret.append((acc << (tobits - bits)) & maxv)
    return ret


def encode(hrp, version, program, const):
    data = [version] + convertbits(program, 8, 5)
    return hrp + "1" + "".join(CHARSET[d] for d in data + create_checksum(hrp, data, const))


def decode(addr, active_versions=()):
    """Decode a Lataris address ([ADDR-1], ADR 0020) as a reason code or (hrp, version, program).

    Written from BIP173/BIP350 and SPEC alone, in the order the SDKs check: length and characters,
    case, separator, checksum and its variant, version (3 and 4 only when `active_versions` names
    them), padding, program length, prefix.
    """
    if not addr or len(addr) > 90 or any(not 33 <= ord(c) <= 126 for c in addr):
        return "encoding"
    if addr.lower() != addr and addr.upper() != addr:
        return "case"
    addr = addr.lower()
    pos = addr.rfind("1")
    if pos < 1 or len(addr) - pos - 1 < 6:
        return "encoding"
    hrp = addr[:pos]
    if any(c not in CHARSET for c in addr[pos + 1:]):
        return "encoding"
    data = [CHARSET.find(c) for c in addr[pos + 1:]]
    pm = polymod(hrp_expand(hrp) + data)
    if pm == BECH32:
        return "variant"
    if pm != BECH32M:
        return "checksum"
    payload = data[:-6]
    if not payload or payload[0] not in (1, 2, 3, 4, 5) or (payload[0] == 5 and 5 not in active_versions):
        return "version"
    version = payload[0]
    if version in (3, 4) and version not in active_versions:
        return "inactive"
    program = convertbits(payload[1:], 5, 8, pad=False)
    groups = len(payload) - 1
    leftover = groups * 5 % 8
    if leftover >= 5 or (payload[-1] & ((1 << leftover) - 1) if groups else 0):
        return "padding"
    if len(program) != 32:
        return "length"
    if hrp not in ("lt", "tlt", "rlt"):
        return "prefix"
    return hrp, version, bytes(program)


def check(path):
    """Check every address vector of a wal8.json file with this decoder; return the problems."""
    with open(path, encoding="utf-8") as f:
        doc = json.load(f)
    hrps = {"main": "lt", "devnet": "tlt", "regtest": "rlt"}
    kinds = {1: "p2pqh", 2: "p2pqms", 3: "p2slh", 4: "p2hyb", 5: "p2pt"}
    problems, n = [], 0
    for v in doc["address_vectors"]["valid"]:
        n += 1
        got = decode(v["address"], v.get("active_versions", []))
        want = (hrps[v["network"]], v["kind"], v["program"])
        if isinstance(got, str) or (got[0], kinds[got[1]], got[2].hex()) != want:
            problems.append(f"valid {v['address']}: {got}")
        elif encode(got[0], got[1], list(got[2]), BECH32M) != v["address"]:
            problems.append(f"valid {v['address']}: does not encode back")
        elif got[1] in (3, 4) and decode(v["address"]) != "inactive":
            problems.append(f"valid {v['address']}: accepted without active_versions")
    for v in doc["address_vectors"]["invalid"]:
        n += 1
        got = decode(v["address"], v.get("active_versions", []))
        if got != v["reason"]:
            problems.append(f"invalid {v['address']} ({v['why']}): {got}, file says {v['reason']}")
    # Version 5 (ADR 0019): opt-in, so a decoder without it says `version`, as for an unknown version.
    for v in doc["policy_tree_vectors"]["valid"]:
        n += 1
        got = decode(v["address"], v["active_versions"])
        want = (hrps[v["network"]], v["kind"], v["program"])
        if isinstance(got, str) or (got[0], kinds[got[1]], got[2].hex()) != want:
            problems.append(f"valid {v['address']}: {got}")
        elif encode(got[0], got[1], list(got[2]), BECH32M) != v["address"]:
            problems.append(f"valid {v['address']}: does not encode back")
        elif decode(v["address"]) != "version":
            problems.append(f"valid {v['address']}: accepted without active_versions")
    for v in doc["policy_tree_vectors"]["invalid"]:
        n += 1
        got = decode(v["address"], v.get("active_versions", []))
        if got != v["reason"]:
            problems.append(f"invalid {v['address']} ({v['why']}): {got}, file says {v['reason']}")
    return n, problems


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--check":
        target = sys.argv[2] if len(sys.argv) > 2 else "packages/sdk/vectors/wal8.json"
        count, found = check(target)
        for line in found:
            print(line)
        print(f"{target}: {count} address vectors, {len(found)} problems")
        sys.exit(1 if found else 0)
    prog = list(range(32))
    out = {
        "main_v1_0to31": encode("lt", 1, prog, BECH32M),
        "devnet_v2_0to31": encode("tlt", 2, prog, BECH32M),
        "regtest_v1_7s": encode("rlt", 1, [7] * 32, BECH32M),
        "regtest_v1_7s_plain_bech32": encode("rlt", 1, [7] * 32, BECH32),
        # ADR 0020, option A: savings addresses, versions 3 and 4 under the same HRPs.
        "main_v3_0to31": encode("lt", 3, prog, BECH32M),
        "main_v4_0to31": encode("lt", 4, prog, BECH32M),
        "regtest_v3_0to31": encode("rlt", 3, prog, BECH32M),
        "devnet_v4_0to31": encode("tlt", 4, prog, BECH32M),
        "regtest_v4_20_zero_bytes": encode("rlt", 4, [0] * 20, BECH32M),
        "regtest_v4_31_sevens": encode("rlt", 4, [7] * 31, BECH32M),
        "regtest_v5_zeros": encode("rlt", 5, [0] * 32, BECH32M),
        "main_v5_0to31": encode("lt", 5, prog, BECH32M),
    }
    json.dump(out, sys.stdout, indent=1)
