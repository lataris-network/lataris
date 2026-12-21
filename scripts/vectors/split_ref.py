#!/usr/bin/env python3
"""Split recovery words ([WAL-16], docs/WALLET.md, "Split recovery words"): an independent SLIP-39 reference.

SLIP-39 (https://github.com/satoshilabs/slips/blob/master/slip-0039.md) splits a secret into N member shares,
any T of which restore it; each share is written as words from its own 1,024-word list. A Lataris wallet
splits the 32 bytes of BIP39 entropy behind its 24 recovery words ([WAL-1]): one group (group threshold 1,
group count 1), T of N members, extendable backup flag 1, iteration exponent 1, an empty SLIP-39 passphrase.
Each sheet has 33 words.

This script is written from the specification with Python's standard library alone, no Rust code. It checks

  - the SLIP-39 word list (crates/ltr-wallet/src/slip39-english.txt): its SHA-256 and the properties the
    specification states (1,024 words, sorted, 4 to 8 letters, unique in their first four letters);
  - every official test vector (testdata/wallet/slip39_vectors.json, from trezor/python-shamir-mnemonic,
    passphrase "TREZOR"): a valid set restores its master secret, an invalid one is refused;

and writes testdata/wallet/split.json: Lataris splits of fixed entropies with recorded randomness, so the
Rust code (crates/ltr-wallet/src/split.rs) must produce the very same sheets from the same random bytes and
restore the entropy, and therefore the same 24 words, from any T of them.

Random bytes are drawn in this order: the identifier (2 bytes, big-endian, top bit cleared); then, for
T >= 2, the digest's random part R (n - 4 bytes) and the T - 2 random share values (n bytes each).

    python3 -I scripts/vectors/split_ref.py           # writes testdata/wallet/split.json
    python3 -I scripts/vectors/split_ref.py --check   # recomputes it and compares, and checks the above
"""
import hashlib
import hmac
import itertools
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
WORDLIST = ROOT / "crates" / "ltr-wallet" / "src" / "slip39-english.txt"
BIP39 = ROOT / "crates" / "ltr-wallet" / "src" / "bip39-english.txt"
OFFICIAL = ROOT / "testdata" / "wallet" / "slip39_vectors.json"
OUT = ROOT / "testdata" / "wallet" / "split.json"

WORDLIST_SHA256 = "bcc4555340332d169718aed8bf31dd9d5248cb7da6e5d355140ef4f1e601eec3"
OFFICIAL_SHA256 = "13ebecebdd869dd2bc2cdf69e7ce3a158cf106cac76c39d17682b1c6cdabbdc4"

RADIX_BITS = 10
METADATA_WORDS = 7  # 4 words of fields, 3 of checksum
MIN_WORDS = 20
DIGEST_LEN = 4
SECRET_INDEX = 255
DIGEST_INDEX = 254
CS = b"shamir"
CS_EXTENDABLE = b"shamir_extendable"
GEN = [0xE0E040, 0x1C1C080, 0x3838100, 0x7070200, 0xE0E0009, 0x1C0C2412, 0x38086C24, 0x3090FC48, 0x21B1F890,
       0x3F3F120]


class Refused(Exception):
    pass


# --- GF(256), Rijndael polynomial x^8 + x^4 + x^3 + x + 1, with log tables (generator 3). ---
EXP = [0] * 255
LOG = [0] * 256
_v = 1
for _i in range(255):
    EXP[_i] = _v
    LOG[_v] = _i
    _v ^= (_v << 1) ^ (0x11B if _v & 0x80 else 0)
    _v &= 0xFF


def gf_mul(a: int, b: int) -> int:
    if a == 0 or b == 0:
        return 0
    return EXP[(LOG[a] + LOG[b]) % 255]


def gf_div(a: int, b: int) -> int:
    if b == 0:
        raise ZeroDivisionError
    if a == 0:
        return 0
    return EXP[(LOG[a] - LOG[b]) % 255]


def interpolate(points: list, x: int) -> bytes:
    xs = [p[0] for p in points]
    if len(set(xs)) != len(xs):
        raise Refused("share indices must be distinct")
    if len({len(p[1]) for p in points}) != 1:
        raise Refused("share values must have one length")
    for xi, yi in points:
        if xi == x:
            return bytes(yi)
    out = bytearray(len(points[0][1]))
    for i, (xi, yi) in enumerate(points):
        basis = 1
        for j, (xj, _) in enumerate(points):
            if i != j:
                basis = gf_mul(basis, gf_div(x ^ xj, xi ^ xj))
        for k, b in enumerate(yi):
            out[k] ^= gf_mul(b, basis)
    return bytes(out)


def digest(r: bytes, s: bytes) -> bytes:
    return hmac.new(r, s, hashlib.sha256).digest()[:DIGEST_LEN]


def split_secret(t: int, n: int, s: bytes, rand) -> list:
    if not 0 < t <= n <= 16:
        raise Refused("threshold and count")
    if t == 1:
        return [(i, s) for i in range(n)]
    r = rand(len(s) - DIGEST_LEN)
    d = digest(r, s) + r
    shares = [(i, rand(len(s))) for i in range(t - 2)]
    base = shares + [(DIGEST_INDEX, d), (SECRET_INDEX, s)]
    shares += [(i, interpolate(base, i)) for i in range(t - 2, n)]
    return shares


def recover_secret(t: int, points: list) -> bytes:
    if t == 1:
        return points[0][1]
    s = interpolate(points, SECRET_INDEX)
    d = interpolate(points, DIGEST_INDEX)
    if not hmac.compare_digest(d[:DIGEST_LEN], digest(d[DIGEST_LEN:], s)):
        raise Refused("invalid digest")
    return s


# --- Encryption: a four-round Feistel network with PBKDF2-HMAC-SHA256 rounds. ---
def feistel(ms: bytes, passphrase: bytes, e: int, ident: int, ext: int, rounds) -> bytes:
    half = len(ms) // 2
    left, right = ms[:half], ms[half:]
    salt = b"" if ext else CS + ident.to_bytes(2, "big")
    for i in rounds:
        f = hashlib.pbkdf2_hmac("sha256", bytes([i]) + passphrase, salt + right, 2500 << e, half)
        left, right = right, bytes(a ^ b for a, b in zip(left, f))
    return right + left


def encrypt(ms, passphrase, e, ident, ext):
    return feistel(ms, passphrase, e, ident, ext, [0, 1, 2, 3])


def decrypt(ems, passphrase, e, ident, ext):
    return feistel(ems, passphrase, e, ident, ext, [3, 2, 1, 0])


# --- Checksum and words. ---
def polymod(values) -> int:
    chk = 1
    for v in values:
        b = chk >> 20
        chk = (chk & 0xFFFFF) << 10 ^ v
        for i in range(10):
            chk ^= GEN[i] if (b >> i) & 1 else 0
    return chk


def checksum(cs: bytes, data: list) -> list:
    pm = polymod(list(cs) + data + [0, 0, 0]) ^ 1
    return [(pm >> 10 * (2 - i)) & 1023 for i in range(3)]


def load_words() -> list:
    return WORDLIST.read_text().split("\n")[:-1]


WORDS = None


def words():
    global WORDS
    if WORDS is None:
        WORDS = load_words()
    return WORDS


def encode_share(ident, ext, e, gi, gt, g, mi, mt, value: bytes) -> str:
    head = (ident << 25) | (ext << 24) | (e << 20) | (gi << 16) | ((gt - 1) << 12) | ((g - 1) << 8) | (mi << 4) \
        | (mt - 1)
    data = [(head >> (10 * (3 - i))) & 1023 for i in range(4)]
    vw = (len(value) * 8 + 9) // 10
    num = int.from_bytes(value, "big")
    data += [(num >> (10 * (vw - 1 - i))) & 1023 for i in range(vw)]
    data += checksum(CS_EXTENDABLE if ext else CS, data)
    return " ".join(words()[i] for i in data)


def decode_share(mnemonic: str) -> dict:
    index = {w: i for i, w in enumerate(words())}
    try:
        data = [index[w] for w in mnemonic.lower().split()]
    except KeyError as k:
        raise Refused(f"unknown word {k}")
    if len(data) < MIN_WORDS:
        raise Refused("too short")
    vw = len(data) - METADATA_WORDS
    pad = (RADIX_BITS * vw) % 16
    if pad > 8:
        raise Refused("invalid length")
    ext = (data[1] >> 4) & 1
    if polymod(list(CS_EXTENDABLE if ext else CS) + data) != 1:
        raise Refused("checksum")
    head = 0
    for w in data[:4]:
        head = head << 10 | w
    f = {
        "id": head >> 25, "ext": (head >> 24) & 1, "e": (head >> 20) & 15, "gi": (head >> 16) & 15,
        "gt": ((head >> 12) & 15) + 1, "g": ((head >> 8) & 15) + 1, "mi": (head >> 4) & 15, "mt": (head & 15) + 1,
    }
    if f["gt"] > f["g"]:
        raise Refused("group threshold above group count")
    num = 0
    for w in data[4:-3]:
        num = num << 10 | w
    nbytes = (RADIX_BITS * vw - pad) // 8
    if num >> (8 * nbytes):
        raise Refused("padding")
    f["value"] = num.to_bytes(nbytes, "big")
    return f


def combine(mnemonics: list, passphrase: bytes) -> bytes:
    shares = [decode_share(m) for m in mnemonics]
    if not shares:
        raise Refused("no shares")
    common = {(s["id"], s["ext"], s["e"], s["gt"], s["g"], len(s["value"])) for s in shares}
    if len(common) != 1:
        raise Refused("shares from different sets")
    first = shares[0]
    groups: dict = {}
    for s in shares:
        groups.setdefault(s["gi"], []).append(s)
    if len(groups) != first["gt"]:
        raise Refused("wrong number of groups")
    group_shares = []
    for gi, members in groups.items():
        if len({m["mt"] for m in members}) != 1:
            raise Refused("member thresholds differ")
        mt = members[0]["mt"]
        if len(members) != mt:
            raise Refused("wrong number of members")
        group_shares.append((gi, recover_secret(mt, [(m["mi"], m["value"]) for m in members])))
    ems = recover_secret(first["gt"], group_shares)
    return decrypt(ems, passphrase, first["e"], first["id"], first["ext"])


def split(secret: bytes, t: int, n: int, e: int, rand) -> list:
    """One group, T of N members, extendable, empty passphrase: a Lataris set."""
    ident = int.from_bytes(rand(2), "big") & 0x7FFF
    ems = encrypt(secret, b"", e, ident, 1)
    [(_, group)] = split_secret(1, 1, ems, rand)
    return [encode_share(ident, 1, e, 0, 1, 1, i, t, v) for i, v in split_secret(t, n, group, rand)]


def bip39_words(entropy: bytes) -> str:
    wl = BIP39.read_text().split()
    cs = hashlib.sha256(entropy).digest()[0]
    num = int.from_bytes(entropy, "big") << 8 | cs
    return " ".join(wl[(num >> (11 * (23 - i))) & 2047] for i in range(24))


# --- The checks. ---
def check_wordlist() -> None:
    raw = WORDLIST.read_bytes()
    assert hashlib.sha256(raw).hexdigest() == WORDLIST_SHA256, "SLIP-39 word list hash"
    wl = load_words()
    assert len(wl) == 1024, "1,024 words"
    assert wl == sorted(wl), "sorted"
    assert all(4 <= len(w) <= 8 and w.isalpha() and w.islower() for w in wl), "4 to 8 lower-case letters"
    assert len({w[:4] for w in wl}) == 1024, "unique in the first four letters"


def check_official() -> int:
    raw = OFFICIAL.read_bytes()
    assert hashlib.sha256(raw).hexdigest() == OFFICIAL_SHA256, "official vectors hash"
    vectors = json.loads(raw)
    for desc, mnemonics, secret, _xprv in vectors:
        try:
            got = combine(mnemonics, b"TREZOR").hex()
        except Refused:
            got = ""
        assert got == secret, f"official vector {desc!r}: {got!r} != {secret!r}"
    return len(vectors)


def stream(name: str):
    """Deterministic bytes for a vector, recorded in the file."""
    used = bytearray()
    counter = [0]
    buf = bytearray()

    def rand(k: int) -> bytes:
        while len(buf) < k:
            buf.extend(hashlib.sha256(f"LTR/split-vector/{name}/{counter[0]}".encode()).digest())
            counter[0] += 1
        out = bytes(buf[:k])
        del buf[:k]
        used.extend(out)
        return out

    return rand, used


CASES = [
    ("2 of 3, counting bytes", bytes(range(32)), 2, 3),
    ("3 of 5, all ones", b"\xff" * 32, 3, 5),
    ("2 of 2, all zeros", b"\x00" * 32, 2, 2),
    ("1 of 1", hashlib.sha256(b"Lataris split 1 of 1").digest(), 1, 1),
    ("5 of 16", hashlib.sha256(b"Lataris split 5 of 16").digest(), 5, 16),
    ("16 of 16", hashlib.sha256(b"Lataris split 16 of 16").digest(), 16, 16),
]
ITERATION_EXPONENT = 1


def build() -> dict:
    out = []
    for name, entropy, t, n in CASES:
        rand, used = stream(name)
        shares = split(entropy, t, n, ITERATION_EXPONENT, rand)
        subsets = [list(c) for c in itertools.islice(itertools.combinations(range(n), t), 3)]
        subsets.append(list(range(n - t, n))[::-1])
        for s in subsets:
            assert combine([shares[i] for i in s], b"") == entropy, name
        if t > 1:
            try:
                combine([shares[i] for i in range(t - 1)], b"")
                raise AssertionError("fewer than T restored")
            except Refused:
                pass
        out.append({
            "name": name,
            "entropy": entropy.hex(),
            "mnemonic": bip39_words(entropy),
            "threshold": t,
            "count": n,
            "iteration_exponent": ITERATION_EXPONENT,
            "randomness": used.hex(),
            "shares": shares,
            "restoring_subsets": subsets,
        })
    return {
        "comment": "Split recovery words ([WAL-16]): SLIP-39 sets of fixed BIP39 entropies with recorded "
                   "randomness. Written by scripts/vectors/split_ref.py.",
        "slip39_wordlist_sha256": WORDLIST_SHA256,
        "vectors": out,
    }


def main() -> int:
    check_wordlist()
    official = check_official()
    doc = build()
    text = json.dumps(doc, indent=2) + "\n"
    if "--check" in sys.argv[1:]:
        if OUT.read_text() != text:
            print(f"{OUT.relative_to(ROOT)} is not what split_ref.py computes", file=sys.stderr)
            return 1
        print(f"split_ref: word list ok, {official} official vectors ok, {len(doc['vectors'])} Lataris vectors "
              "match")
        return 0
    OUT.write_text(text)
    print(f"wrote {OUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
