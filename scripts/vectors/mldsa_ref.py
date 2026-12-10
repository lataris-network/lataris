#!/usr/bin/env python3
"""ML-DSA-65 signature verification (FIPS 204), written from the standard in plain Python.

An independent check of Lataris's signatures ([SIG-2], strict decoding as [SIG-4] asks): it shares no code with the Rust
node (which uses the `ml-dsa` crate, cross-checked against `fips204`). Slow, but fast enough for test
vectors. Verification, and public-key generation from a seed (for the rescue vectors, ADR 0015); no
signing, and no secret key is ever formed.

    python3 -I scripts/vectors/mldsa_ref.py     # checks every ACVP sigVer case in testdata/acvp
"""

import hashlib
import json
import pathlib
import sys

# ML-DSA-65 (FIPS 204 Table 1).
Q = 8_380_417
N = 256
D = 13
TAU = 49
LAMBDA = 192
GAMMA1 = 1 << 19
GAMMA2 = (Q - 1) // 32
K, L = 6, 5
BETA = TAU * 4  # tau * eta
OMEGA = 55
C_TILDE_BYTES = LAMBDA // 4
PK_BYTES = 32 + K * N * 10 // 8
SIG_BYTES = C_TILDE_BYTES + L * N * 20 // 8 + OMEGA + K

assert (PK_BYTES, SIG_BYTES) == (1952, 3309)


def shake256(data: bytes, n: int) -> bytes:
    return hashlib.shake_256(data).digest(n)


def _bitrev8(m: int) -> int:
    return int(f"{m:08b}"[::-1], 2)


ZETAS = [pow(1753, _bitrev8(m), Q) for m in range(256)]
N_INV = pow(256, -1, Q)


def ntt(w: list) -> list:
    """Algorithm 41."""
    w = list(w)
    m, length = 0, 128
    while length >= 1:
        start = 0
        while start < 256:
            m += 1
            z = ZETAS[m]
            for j in range(start, start + length):
                t = z * w[j + length] % Q
                w[j + length] = (w[j] - t) % Q
                w[j] = (w[j] + t) % Q
            start += 2 * length
        length //= 2
    return w


def ntt_inv(w: list) -> list:
    """Algorithm 42."""
    w = list(w)
    m, length = 256, 1
    while length < 256:
        start = 0
        while start < 256:
            m -= 1
            z = -ZETAS[m]
            for j in range(start, start + length):
                t = w[j]
                w[j] = (t + w[j + length]) % Q
                w[j + length] = z * (t - w[j + length]) % Q
            start += 2 * length
        length *= 2
    return [x * N_INV % Q for x in w]


def _unpack(data: bytes, bits: int, count: int) -> list:
    """Little-endian bit chunks (Algorithms 18 and 19 without the offset)."""
    v = int.from_bytes(data, "little")
    mask = (1 << bits) - 1
    return [(v >> (bits * i)) & mask for i in range(count)]


def pk_decode(pk: bytes):
    """Algorithm 23: (rho, t1)."""
    rho = pk[:32]
    t1 = [_unpack(pk[32 + 320 * i : 32 + 320 * (i + 1)], 10, N) for i in range(K)]
    return rho, t1


def hint_unpack(y: bytes):
    """Algorithm 21; None for a malformed hint."""
    h = [[0] * N for _ in range(K)]
    index = 0
    for i in range(K):
        end = y[OMEGA + i]
        if end < index or end > OMEGA:
            return None
        first = index
        while index < end:
            if index > first and y[index - 1] >= y[index]:
                return None
            h[i][y[index]] = 1
            index += 1
    if any(y[i] != 0 for i in range(index, OMEGA)):
        return None
    return h


def sig_decode(sig: bytes):
    """Algorithm 27: (c_tilde, z, h); h is None when malformed."""
    c_tilde = sig[:C_TILDE_BYTES]
    off = C_TILDE_BYTES
    z = []
    for _ in range(L):
        raw = _unpack(sig[off : off + 640], 20, N)
        z.append([GAMMA1 - x for x in raw])
        off += 640
    return c_tilde, z, hint_unpack(sig[off:])


def rej_ntt_poly(seed: bytes) -> list:
    """Algorithm 30 with Algorithm 14."""
    stream = hashlib.shake_128(seed).digest(1344)  # ample: 448 three-byte draws
    out, pos = [], 0
    while len(out) < N:
        if pos + 3 > len(stream):
            stream = hashlib.shake_128(seed).digest(len(stream) * 2)
        b0, b1, b2 = stream[pos], stream[pos + 1], stream[pos + 2] & 0x7F
        pos += 3
        c = b0 | (b1 << 8) | (b2 << 16)
        if c < Q:
            out.append(c)
    return out


def expand_a(rho: bytes) -> list:
    """Algorithm 32: A_hat[r][s] in the NTT domain."""
    return [[rej_ntt_poly(rho + bytes([s, r])) for s in range(L)] for r in range(K)]


def sample_in_ball(rho: bytes) -> list:
    """Algorithm 29."""
    stream = shake256(rho, 8 + 4096)
    signs = int.from_bytes(stream[:8], "little")
    c = [0] * N
    pos = 8
    for i in range(N - TAU, N):
        while True:
            j = stream[pos]
            pos += 1
            if j <= i:
                break
        c[i] = c[j]
        c[j] = Q - 1 if (signs >> (i + TAU - N)) & 1 else 1
    return c


def decompose(r: int):
    """Algorithm 36."""
    r = r % Q
    r0 = r % (2 * GAMMA2)
    if r0 > GAMMA2:
        r0 -= 2 * GAMMA2
    if r - r0 == Q - 1:
        return 0, r0 - 1
    return (r - r0) // (2 * GAMMA2), r0


def use_hint(h: int, r: int) -> int:
    """Algorithm 40."""
    m = (Q - 1) // (2 * GAMMA2)
    r1, r0 = decompose(r)
    if h == 1:
        return (r1 + 1) % m if r0 > 0 else (r1 - 1) % m
    return r1


def w1_encode(w1: list) -> bytes:
    """Algorithm 28: 4 bits per coefficient."""
    out = bytearray()
    for poly in w1:
        v = 0
        for i, x in enumerate(poly):
            v |= x << (4 * i)
        out += v.to_bytes(128, "little")
    return bytes(out)


def _centered(x: int) -> int:
    x %= Q
    return x - Q if x > Q // 2 else x


def verify_internal(pk: bytes, m_prime: bytes, sig: bytes) -> bool:
    """Algorithm 8."""
    if len(pk) != PK_BYTES or len(sig) != SIG_BYTES:
        return False
    rho, t1 = pk_decode(pk)
    c_tilde, z, h = sig_decode(sig)
    if h is None:
        return False
    if max(abs(_centered(x)) for poly in z for x in poly) >= GAMMA1 - BETA:
        return False
    a_hat = expand_a(rho)
    tr = shake256(pk, 64)
    mu = shake256(tr + m_prime, 64)
    c_hat = ntt(sample_in_ball(c_tilde))
    z_hat = [ntt([x % Q for x in poly]) for poly in z]
    w1 = []
    for r in range(K):
        acc = [0] * N
        for s in range(L):
            a = a_hat[r][s]
            zs = z_hat[s]
            acc = [(acc[i] + a[i] * zs[i]) % Q for i in range(N)]
        t_hat = ntt([(x << D) % Q for x in t1[r]])
        acc = [(acc[i] - c_hat[i] * t_hat[i]) % Q for i in range(N)]
        w_approx = ntt_inv(acc)
        w1.append([use_hint(h[r][i], w_approx[i]) for i in range(N)])
    return shake256(mu + w1_encode(w1), C_TILDE_BYTES) == c_tilde


def verify(pk: bytes, message: bytes, context: bytes, sig: bytes) -> bool:
    """Algorithm 3 (pure ML-DSA, external interface): M' = 0 ‖ |ctx| ‖ ctx ‖ M."""
    if len(context) > 255:
        return False
    return verify_internal(pk, bytes([0, len(context)]) + context + message, sig)


ETA = 4


def rej_bounded_poly(seed: bytes) -> list:
    """Algorithm 31 with Algorithm 15 (eta = 4)."""
    n = 256
    while True:
        stream = hashlib.shake_256(seed).digest(n)
        out = []
        for z in stream:
            for b in (z & 0x0F, z >> 4):
                if b < 9 and len(out) < N:
                    out.append((ETA - b) % Q)
            if len(out) == N:
                return out
        n *= 2


def public_key(xi: bytes) -> bytes:
    """The public key of ML-DSA.KeyGen_internal(xi) (Algorithm 6): what review finding R-04's rescue
    rule recomputes from a revealed xi. Only the public half is formed; the secret key is not."""
    assert len(xi) == 32
    h = hashlib.shake_256(xi + bytes([K, L])).digest(128)
    rho, rho_prime = h[:32], h[32:96]
    a_hat = expand_a(rho)
    s1 = [rej_bounded_poly(rho_prime + r.to_bytes(2, "little")) for r in range(L)]
    s2 = [rej_bounded_poly(rho_prime + (r + L).to_bytes(2, "little")) for r in range(K)]
    s1_hat = [ntt(p) for p in s1]
    packed = bytearray(rho)
    for r in range(K):
        acc = [0] * N
        for s in range(L):
            acc = [(x + y * z) % Q for x, y, z in zip(acc, a_hat[r][s], s1_hat[s])]
        t = [(x + y) % Q for x, y in zip(ntt_inv(acc), s2[r])]
        # Power2Round (Algorithm 35): t1 = (t - t0) / 2^d with t0 = t mod+- 2^d.
        t1 = []
        for c in t:
            r0 = c % (1 << D)
            if r0 > 1 << (D - 1):
                r0 -= 1 << D
            t1.append((c - r0) >> D)
        packed += sum(v << (10 * i) for i, v in enumerate(t1)).to_bytes(320, "little")
    return bytes(packed)


def check_keygen(path: pathlib.Path) -> int:
    """Every ACVP keyGen case's public key must come out of its seed."""
    cases = json.loads(path.read_text())["keyGen"]
    failures = [t["tcId"] for t in cases if public_key(bytes.fromhex(t["seed"])).hex().upper() != t["pk"].upper()]
    for tc in failures:
        print(f"keyGen tcId {tc}: public key differs")
    print(f"ML-DSA-65 reference key generation: {len(cases) - len(failures)}/{len(cases)} ACVP cases agree")
    return len(failures)


def check_acvp(path: pathlib.Path) -> int:
    """Every sigVer case, and every sigGen case's signature, must verify as the file says."""
    data = json.loads(path.read_text())
    failures = 0
    cases = 0
    for t in data["sigVer"] + [dict(t, testPassed=True) for t in data["sigGen"]]:
        pk = bytes.fromhex(t["pk"])
        msg = bytes.fromhex(t["message"])
        sig = bytes.fromhex(t["signature"])
        if t["interface"] == "external":
            ok = verify(pk, msg, bytes.fromhex(t.get("context", "")), sig)
        else:
            ok = verify_internal(pk, msg, sig)
        cases += 1
        if ok != t["testPassed"]:
            failures += 1
            print(f"tcId {t['tcId']} ({t['interface']}): expected {t['testPassed']}, got {ok}"
                  f" ({t.get('reason', 'sigGen')})")
    print(f"ML-DSA-65 reference verifier: {cases - failures}/{cases} ACVP cases agree")
    return failures


if __name__ == "__main__":
    root = pathlib.Path(__file__).resolve().parents[2]
    acvp = root / "testdata/acvp/ml-dsa-65.json"
    sys.exit(1 if check_acvp(acvp) + check_keygen(acvp) else 0)
