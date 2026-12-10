"""SLH-DSA-SHA2-128s (FIPS 205) in plain Python: verification and key generation (ADR 0016).

Written from FIPS 205 (August 2024), not from the Rust code or any other implementation, as the
second implementation that checks the SLH-DSA signatures of testdata/consensus/rules.json
([SIG-5], [LOCK-6], [LOCK-7]). Signing is not needed for that and is left out. It is checked
against the NIST ACVP vectors in testdata/acvp/slh-dsa-sha2-128s.json (keyGen and sigVer).

Section and algorithm numbers below are FIPS 205's.

Run with: python3 -I scripts/vectors/slhdsa_ref.py   (exit status 1 on any disagreement)
"""
import hashlib
import json
import pathlib
import sys

# Table 2: SLH-DSA-SHA2-128s.
N, H, D, HP, A, K, LG_W, M = 16, 63, 7, 9, 12, 14, 4, 30
W = 1 << LG_W                                   # §5: w = 2^lg_w
LEN1 = (8 * N + LG_W - 1) // LG_W               # (5.1)
LEN2 = ((LEN1 * (W - 1)).bit_length() - 1) // LG_W + 1   # (5.2): floor(log2(len1 (w-1)) / lg_w) + 1
LEN = LEN1 + LEN2                               # (5.4)
PK_LEN = 2 * N
SIG_LEN = (1 + K * (1 + A) + H + D * LEN) * N
assert (LEN1, LEN2, LEN, PK_LEN, SIG_LEN) == (32, 3, 35, 32, 7856)

# §4.2 address types.
WOTS_HASH, WOTS_PK, TREE, FORS_TREE, FORS_ROOTS, WOTS_PRF, FORS_PRF = range(7)


class Adrs:
    """§4.2: the 32-byte address. Layer 0..4, tree 4..16, type 16..20, then three 4-byte words:
    key pair 20..24, chain address / tree height 24..28, hash address / tree index 28..32."""

    def __init__(self, raw=None):
        self.b = bytearray(32) if raw is None else bytearray(raw)

    def copy(self):
        return Adrs(self.b)

    def _set(self, at, size, v):
        self.b[at:at + size] = v.to_bytes(size, "big")

    def set_layer(self, v):
        self._set(0, 4, v)

    def set_tree(self, v):
        self._set(4, 12, v)

    def set_type_and_clear(self, t):
        self._set(16, 4, t)
        self.b[20:32] = bytes(12)

    def set_key_pair(self, v):
        self._set(20, 4, v)

    def key_pair(self):
        return int.from_bytes(self.b[20:24], "big")

    def set_chain(self, v):          # also the tree height (same word)
        self._set(24, 4, v)

    set_tree_height = set_chain

    def set_hash(self, v):           # also the tree index (same word)
        self._set(28, 4, v)

    set_tree_index = set_hash

    def tree_index(self):
        return int.from_bytes(self.b[28:32], "big")

    def compressed(self):
        """§11.2: ADRSc = ADRS[3] ‖ ADRS[8:16] ‖ ADRS[19] ‖ ADRS[20:32] (22 bytes)."""
        b = self.b
        return bytes(b[3:4] + b[8:16] + b[19:20] + b[20:32])


class Hashes:
    """§11.2.1, security category 1: F, H and T_l are one SHA-256 call each over
    PK.seed ‖ toByte(0, 64 − n) ‖ ADRSc ‖ M, truncated to n bytes. The first 64 bytes are one
    SHA-256 block, so its state is computed once per public seed."""

    def __init__(self, pk_seed):
        self.pk_seed = pk_seed
        self.prefix = hashlib.sha256(pk_seed + bytes(64 - N))

    def _call(self, adrs, msg):
        h = self.prefix.copy()
        h.update(adrs.compressed() + msg)
        return h.digest()[:N]

    f = h = t = _call

    def prf(self, sk_seed, adrs):
        return self._call(adrs, sk_seed)


def h_msg(r, pk_seed, pk_root, msg):
    """§11.2.1: MGF1-SHA-256(R ‖ PK.seed ‖ SHA-256(R ‖ PK.seed ‖ PK.root ‖ M), m)."""
    seed = r + pk_seed + hashlib.sha256(r + pk_seed + pk_root + msg).digest()
    out, counter = b"", 0
    while len(out) < M:
        out += hashlib.sha256(seed + counter.to_bytes(4, "big")).digest()
        counter += 1
    return out[:M]


def base_2b(x, b, out_len):
    """Algorithm 4."""
    out, total, bits, i = [], 0, 0, 0
    for _ in range(out_len):
        while bits < b:
            total = (total << 8) | x[i]
            i, bits = i + 1, bits + 8
        bits -= b
        out.append((total >> bits) & ((1 << b) - 1))
    return out


def chain(hs, x, i, s, adrs):
    """Algorithm 5."""
    tmp = x
    for j in range(i, i + s):
        adrs.set_hash(j)
        tmp = hs.f(adrs, tmp)
    return tmp


def wots_pk_gen(hs, sk_seed, adrs):
    """Algorithm 6."""
    sk_adrs = adrs.copy()
    sk_adrs.set_type_and_clear(WOTS_PRF)
    sk_adrs.set_key_pair(adrs.key_pair())
    tmp = []
    for i in range(LEN):
        sk_adrs.set_chain(i)
        sk = hs.prf(sk_seed, sk_adrs)
        adrs.set_chain(i)
        tmp.append(chain(hs, sk, 0, W - 1, adrs))
    pk_adrs = adrs.copy()
    pk_adrs.set_type_and_clear(WOTS_PK)
    pk_adrs.set_key_pair(adrs.key_pair())
    return hs.t(pk_adrs, b"".join(tmp))


def wots_digits(msg):
    """The message and checksum digits of Algorithms 7 and 8."""
    digits = base_2b(msg, LG_W, LEN1)
    csum = sum(W - 1 - d for d in digits)
    csum <<= (8 - (LEN2 * LG_W) % 8) % 8
    return digits + base_2b(csum.to_bytes((LEN2 * LG_W + 7) // 8, "big"), LG_W, LEN2)


def wots_pk_from_sig(hs, sig, msg, adrs):
    """Algorithm 8."""
    tmp = []
    for i, d in enumerate(wots_digits(msg)):
        adrs.set_chain(i)
        tmp.append(chain(hs, sig[i * N:(i + 1) * N], d, W - 1 - d, adrs))
    pk_adrs = adrs.copy()
    pk_adrs.set_type_and_clear(WOTS_PK)
    pk_adrs.set_key_pair(adrs.key_pair())
    return hs.t(pk_adrs, b"".join(tmp))


def xmss_node(hs, sk_seed, i, z, adrs):
    """Algorithm 9."""
    if z == 0:
        adrs.set_type_and_clear(WOTS_HASH)
        adrs.set_key_pair(i)
        return wots_pk_gen(hs, sk_seed, adrs)
    lnode = xmss_node(hs, sk_seed, 2 * i, z - 1, adrs)
    rnode = xmss_node(hs, sk_seed, 2 * i + 1, z - 1, adrs)
    adrs.set_type_and_clear(TREE)
    adrs.set_tree_height(z)
    adrs.set_tree_index(i)
    return hs.h(adrs, lnode + rnode)


def climb(hs, node, idx, auth, adrs):
    """The authentication-path loop shared by Algorithms 11 and 17."""
    for k, sibling in enumerate(auth):
        adrs.set_tree_height(k + 1)
        if (idx >> k) % 2 == 0:
            adrs.set_tree_index(adrs.tree_index() // 2)
            node = hs.h(adrs, node + sibling)
        else:
            adrs.set_tree_index((adrs.tree_index() - 1) // 2)
            node = hs.h(adrs, sibling + node)
    return node


def xmss_pk_from_sig(hs, idx, sig_xmss, msg, adrs):
    """Algorithm 11."""
    adrs.set_type_and_clear(WOTS_HASH)
    adrs.set_key_pair(idx)
    sig, auth = sig_xmss[:LEN * N], sig_xmss[LEN * N:]
    node = wots_pk_from_sig(hs, sig, msg, adrs)
    adrs.set_type_and_clear(TREE)
    adrs.set_tree_index(idx)
    return climb(hs, node, idx, [auth[k * N:(k + 1) * N] for k in range(HP)], adrs)


def ht_verify(hs, msg, sig_ht, idx_tree, idx_leaf, pk_root):
    """Algorithm 13."""
    size = (HP + LEN) * N
    adrs = Adrs()
    adrs.set_tree(idx_tree)
    node = xmss_pk_from_sig(hs, idx_leaf, sig_ht[:size], msg, adrs)
    for j in range(1, D):
        idx_leaf = idx_tree % (1 << HP)
        idx_tree >>= HP
        adrs.set_layer(j)
        adrs.set_tree(idx_tree)
        node = xmss_pk_from_sig(hs, idx_leaf, sig_ht[j * size:(j + 1) * size], node, adrs)
    return node == pk_root


def fors_pk_from_sig(hs, sig_fors, md, adrs):
    """Algorithm 17."""
    roots = []
    for i, index in enumerate(base_2b(md, A, K)):
        part = sig_fors[i * (A + 1) * N:(i + 1) * (A + 1) * N]
        sk, auth = part[:N], part[N:]
        adrs.set_tree_height(0)
        adrs.set_tree_index(i * (1 << A) + index)
        node = hs.f(adrs, sk)
        roots.append(climb(hs, node, index, [auth[j * N:(j + 1) * N] for j in range(A)], adrs))
    pk_adrs = adrs.copy()
    pk_adrs.set_type_and_clear(FORS_ROOTS)
    pk_adrs.set_key_pair(adrs.key_pair())
    return hs.t(pk_adrs, b"".join(roots))


def keygen_internal(sk_seed, sk_prf, pk_seed):
    """Algorithm 18: (sk, pk) = (SK.seed ‖ SK.prf ‖ PK.seed ‖ PK.root, PK.seed ‖ PK.root)."""
    adrs = Adrs()
    adrs.set_layer(D - 1)
    pk_root = xmss_node(Hashes(pk_seed), sk_seed, 0, HP, adrs)
    return sk_seed + sk_prf + pk_seed + pk_root, pk_seed + pk_root


def verify_internal(msg, sig, pk):
    """Algorithm 20."""
    if len(sig) != SIG_LEN or len(pk) != PK_LEN:
        return False
    pk_seed, pk_root = pk[:N], pk[N:]
    hs = Hashes(pk_seed)
    r, sig_fors, sig_ht = sig[:N], sig[N:(1 + K * (1 + A)) * N], sig[(1 + K * (1 + A)) * N:]
    digest = h_msg(r, pk_seed, pk_root, msg)
    md_len, tree_len, leaf_len = (K * A + 7) // 8, (H - H // D + 7) // 8, (H // D + 7) // 8
    md = digest[:md_len]
    idx_tree = int.from_bytes(digest[md_len:md_len + tree_len], "big") % (1 << (H - H // D))
    idx_leaf = int.from_bytes(digest[md_len + tree_len:md_len + tree_len + leaf_len], "big") % (1 << (H // D))
    adrs = Adrs()
    adrs.set_tree(idx_tree)
    adrs.set_type_and_clear(FORS_TREE)
    adrs.set_key_pair(idx_leaf)
    pk_fors = fors_pk_from_sig(hs, sig_fors, md, adrs)
    return ht_verify(hs, pk_fors, sig_ht, idx_tree, idx_leaf, pk_root)


def verify(pk, msg, ctx, sig):
    """Algorithm 24, pure SLH-DSA with a context string ([SIG-5]): M' = 0 ‖ |ctx| ‖ ctx ‖ M."""
    if len(ctx) > 255:
        return False
    return verify_internal(bytes([0, len(ctx)]) + ctx + msg, sig, pk)


def check_acvp(path, keygen_cases=None):
    """The ACVP keyGen and sigVer cases (pure external and internal interfaces); the failures."""
    doc = json.loads(pathlib.Path(path).read_text())
    failures = cases = 0
    for t in doc["sigVer"]:
        msg, pk, sig = (bytes.fromhex(t[k]) for k in ("message", "pk", "signature"))
        if t["interface"] == "external":
            ok = verify(pk, msg, bytes.fromhex(t.get("context", "")), sig)
        else:
            ok = verify_internal(msg, sig, pk)
        cases += 1
        if ok != t["testPassed"]:
            failures += 1
            print(f"sigVer tcId {t['tcId']} ({t['interface']}): expected {t['testPassed']}, got {ok}"
                  f" ({t['reason']})")
    # A valid signature from each sigGen case verifies too.
    for t in doc["sigGen"]:
        msg, pk, sig = (bytes.fromhex(t[k]) for k in ("message", "pk", "signature"))
        ok = (verify(pk, msg, bytes.fromhex(t.get("context", "")), sig) if t["interface"] == "external"
              else verify_internal(msg, sig, pk))
        cases += 1
        if not ok:
            failures += 1
            print(f"sigGen tcId {t['tcId']}: its signature does not verify")
    for t in doc["keyGen"][:keygen_cases]:
        sk, pk = keygen_internal(*(bytes.fromhex(t[k]) for k in ("skSeed", "skPrf", "pkSeed")))
        cases += 1
        if (sk.hex(), pk.hex()) != (t["sk"].lower(), t["pk"].lower()):
            failures += 1
            print(f"keyGen tcId {t['tcId']}: disagrees")
    print(f"SLH-DSA-SHA2-128s reference: {cases - failures}/{cases} ACVP cases agree")
    return failures


if __name__ == "__main__":
    root = pathlib.Path(__file__).resolve().parents[2]
    sys.exit(1 if check_acvp(root / "testdata/acvp/slh-dsa-sha2-128s.json") else 0)
