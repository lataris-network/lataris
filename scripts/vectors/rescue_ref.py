#!/usr/bin/env python3
"""Vectors for the dormant hash-preimage rescue rule (ADR 0015, review finding R-04).

From the BIP39 test mnemonic, for several key paths: the key-generation seed xi ([WAL-2]), the
ML-DSA-65 public key KeyGen_internal(xi) gives, the P2PQH program TaggedHash("LTR/p2pqh", pk)
([LOCK-2]), and the draft commitment TaggedHash("LTR/rescue", xi || outpoint || spend txid) with
its data-carrier program "LTRR" || C. Everything here is computed by the independent references
(wallet_ref.py, mldsa_ref.py, spec_ref.py), with no Rust code; the Rust wallet checks the file
(crates/ltr-wallet/src/derive.rs, test `rescue_vectors_match_the_python_reference`).

    python3 -I scripts/vectors/rescue_ref.py           # writes testdata/wallet/rescue.json
    python3 -I scripts/vectors/rescue_ref.py --check   # recomputes it and compares
"""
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
spec = _load("spec_ref")

MNEMONIC = " ".join(["abandon"] * 23 + ["art"])
# (purpose, coin, account, chain, index): receive and change on main and devnet, and multisig keys
# (account 1, [WAL-7]).
PATHS = [[204, 0, 0, 0, 0], [204, 0, 0, 1, 3], [204, 1, 0, 0, 7], [204, 0, 1, 0, 0], [204, 0, 1, 1, 2]]
OUTPOINT_TXID = bytes(range(32))
OUTPOINT_VOUT = 1
SPEND_TXID = bytes(0xFF - b for b in range(32))


def build():
    seed = wallet.bip39_seed(MNEMONIC, "")
    outpoint = OUTPOINT_TXID + OUTPOINT_VOUT.to_bytes(4, "little")
    cases = []
    for path in PATHS:
        xi = wallet.derive(seed, path)
        pk = mldsa.public_key(xi)
        c = spec.tagged("LTR/rescue", xi + outpoint + SPEND_TXID)
        cases.append({
            "path": path,
            "xi": xi.hex(),
            "public_key": pk.hex(),
            "program": spec.tagged("LTR/p2pqh", pk).hex(),
            "commitment": c.hex(),
            "carrier_program": (b"LTRR" + c).hex(),
        })
    return {
        "status": "draft (ADR 0015): not a consensus rule",
        "mnemonic": MNEMONIC,
        "passphrase": "",
        "outpoint": {"txid": OUTPOINT_TXID.hex(), "vout": OUTPOINT_VOUT},
        "spend_txid": SPEND_TXID.hex(),
        "cases": cases,
    }


def main():
    dst = ROOT / "testdata" / "wallet" / "rescue.json"
    text = json.dumps(build(), indent=1) + "\n"
    if "--check" in sys.argv:
        if dst.read_text() != text:
            print(f"{dst} differs from the reference", file=sys.stderr)
            return 1
        print(f"rescue vectors: {len(PATHS)} keys agree with the reference")
        return 0
    dst.write_text(text)
    print(f"wrote {dst} ({len(PATHS)} keys)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
