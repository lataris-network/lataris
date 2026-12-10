#!/usr/bin/env python3
"""Vectors for SPEC [WAL-12]: savings keys (SLH-DSA-SHA2-128s and hybrid locks, ADR 0016).

From the BIP39 test mnemonic, for several savings paths: the leaf node k || c of the hardened
HMAC-SHA512 path m/205'/coin'/account'/chain'/index' ([WAL-2] derivation, wallet_ref.py), the
SLH-DSA public key slh_keygen_internal(SK.seed = k[0:16], SK.prf = k[16:32], PK.seed = c[0:16])
(slhdsa_ref.py, which passes the ACVP keyGen cases), and the program: TaggedHash("LTR/p2slh",
pk_slh) for account 3, and for account 2 (hybrid) TaggedHash("LTR/p2hyb", pk_ml || pk_slh) with
pk_ml = ML-DSA-65.KeyGen_internal(xi) at m/204'/coin'/2'/chain'/index' (mldsa_ref.py).
Everything here is computed by the independent references, with no Rust code; the Rust wallet
checks the file (crates/ltr-wallet/src/savings.rs, test `matches_the_python_reference`).

    python3 -I scripts/vectors/slh_wallet_ref.py           # writes testdata/wallet/slh_derivation.json
    python3 -I scripts/vectors/slh_wallet_ref.py --check   # recomputes it and compares

SLH-DSA key generation in plain Python takes a few seconds per key.
"""
import hashlib
import importlib.util
import json
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def _load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


wallet = _load("wallet_ref")
mldsa = _load("mldsa_ref")
slhdsa = _load("slhdsa_ref")
spec = _load("spec_ref")

MNEMONIC = " ".join(["abandon"] * 23 + ["art"])
PASSPHRASE = "TREZOR"
SLH_PURPOSE, ML_PURPOSE = 205, 204
HYBRID_ACCOUNT, P2SLH_ACCOUNT = 2, 3
# (coin, account, chain, index): hybrid and P2SLH, receive and change, main and regtest.
PATHS = [
    (1, HYBRID_ACCOUNT, 0, 0),
    (1, HYBRID_ACCOUNT, 1, 3),
    (0, HYBRID_ACCOUNT, 0, 1),
    (1, P2SLH_ACCOUNT, 0, 0),
    (1, P2SLH_ACCOUNT, 1, 2),
    (0, P2SLH_ACCOUNT, 0, 7),
]


def derive_node(seed: bytes, path) -> bytes:
    """The whole leaf node k || c of a hardened path ([WAL-2])."""
    k, c = wallet.master(seed)
    for index in path:
        k, c = wallet.child(k, c, index)
    return k + c


def fmt(path) -> str:
    return "m" + "".join(f"/{e}'" for e in path)


def build():
    seed = wallet.bip39_seed(MNEMONIC, PASSPHRASE)
    cases = []
    for coin, account, chain, index in PATHS:
        path = [SLH_PURPOSE, coin, account, chain, index]
        node = derive_node(seed, path)
        k, c = node[:32], node[32:]
        _, pk_slh = slhdsa.keygen_internal(k[:16], k[16:32], c[:16])
        case = {"path": fmt(path), "node": node.hex(), "slh_public_key": pk_slh.hex()}
        if account == HYBRID_ACCOUNT:
            ml_path = [ML_PURPOSE, coin, account, chain, index]
            pk_ml = mldsa.public_key(wallet.derive(seed, ml_path))
            case["ml_path"] = fmt(ml_path)
            case["ml_public_key_sha256"] = hashlib.sha256(pk_ml).hexdigest()
            case["version"] = 4
            case["program"] = spec.tagged("LTR/p2hyb", pk_ml + pk_slh).hex()
        else:
            case["version"] = 3
            case["program"] = spec.tagged("LTR/p2slh", pk_slh).hex()
        cases.append(case)
    return {
        "rule": "[WAL-12]",
        "mnemonic": MNEMONIC,
        "passphrase": PASSPHRASE,
        "cases": cases,
    }


def main():
    dst = ROOT / "testdata" / "wallet" / "slh_derivation.json"
    text = json.dumps(build(), indent=1) + "\n"
    if "--check" in sys.argv:
        if dst.read_text() != text:
            print(f"{dst} differs from the reference", file=sys.stderr)
            return 1
        print(f"savings key vectors: {len(PATHS)} keys agree with the reference")
        return 0
    dst.write_text(text)
    print(f"wrote {dst} ({len(PATHS)} keys)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
