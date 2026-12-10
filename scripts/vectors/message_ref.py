#!/usr/bin/env python3
"""Independent check of the message-signature vector, SPEC [WAL-11] (testdata/wallet/message.json).

Written from docs/SPEC.md: the key comes from the BIP39 test mnemonic by [WAL-1]/[WAL-2]
(wallet_ref.py), its public key from KeyGen(xi) (mldsa_ref.py), the address is the Bech32m P2PQH
address of TaggedHash("LTR/p2pqh", pk) ([ADDR-1]), the digest is
TaggedHash("LTR/message", magic || message), and the signature is checked with plain-Python
ML-DSA-65 verification under the context "LATARIS/msg/v1". The Python reference cannot sign: the
deterministic signature in the file comes from the Rust wallet (examples/message_vector.rs), and
this script verifies it, and checks that the cases meant to fail do fail, and that the signature
does not verify under the transaction context or another network's magic.

    python3 -I scripts/vectors/message_ref.py
"""
import base64
import importlib.util
import json
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]

# SPEC §6.1, "P2P magic".
MAGIC = {"main": bytes.fromhex("A74D4149"), "devnet": bytes.fromhex("A7444556"), "regtest": bytes.fromhex("A7524547")}
HRP = {"main": "lt", "devnet": "tlt", "regtest": "rlt"}
MESSAGE_CONTEXT = b"LATARIS/msg/v1"
TX_CONTEXT = b"LATARIS/tx/v1"
PK_LEN, SIG_LEN = 1952, 3309


def _load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


wallet = _load("wallet_ref")
mldsa = _load("mldsa_ref")
spec = _load("spec_ref")

# BIP350 Bech32m, as [ADDR-1] asks.
CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
BECH32M = 0x2BC830A3


def _polymod(values):
    gen = [0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3]
    chk = 1
    for v in values:
        top = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ v
        for i in range(5):
            chk ^= gen[i] if (top >> i) & 1 else 0
    return chk


def bech32m_address(hrp: str, version: int, program: bytes) -> str:
    acc, bits, data = 0, 0, [version]
    for b in program:
        acc = (acc << 8) | b
        bits += 8
        while bits >= 5:
            bits -= 5
            data.append((acc >> bits) & 31)
    if bits:
        data.append((acc << (5 - bits)) & 31)
    expanded = [ord(c) >> 5 for c in hrp] + [0] + [ord(c) & 31 for c in hrp]
    pm = _polymod(expanded + data + [0] * 6) ^ BECH32M
    checksum = [(pm >> 5 * (5 - i)) & 31 for i in range(6)]
    return hrp + "1" + "".join(CHARSET[d] for d in data + checksum)


def digest(network: str, message: str) -> bytes:
    return spec.tagged("LTR/message", MAGIC[network] + message.encode("utf-8"))


def parse_proof(text: str):
    raw = base64.b64decode(text, validate=True)
    if len(raw) != 1 + PK_LEN + SIG_LEN or raw[0] != 1:
        return None
    return raw[1:1 + PK_LEN], raw[1 + PK_LEN:]


def verify(network: str, address: str, message: str, proof: str) -> bool:
    parsed = parse_proof(proof)
    if parsed is None:
        return False
    pk, sig = parsed
    program = spec.tagged("LTR/p2pqh", pk)
    if bech32m_address(HRP[network], 1, program) != address:
        return False
    return mldsa.verify(pk, digest(network, message), MESSAGE_CONTEXT, sig)


def main() -> int:
    v = json.loads((ROOT / "testdata" / "wallet" / "message.json").read_text())
    net = v["network"]
    problems = []
    if bytes.fromhex(v["magic"]) != MAGIC[net]:
        problems.append("magic is not the SPEC's")
    if v["tag"] != "LTR/message" or v["context"] != MESSAGE_CONTEXT.decode():
        problems.append("tag or context is not the SPEC's")
    path = [int(x.rstrip("'")) for x in v["path"].removeprefix("m/").split("/")]
    xi = wallet.derive(wallet.bip39_seed(v["mnemonic"], v["passphrase"]), path)
    pk = mldsa.public_key(xi)
    if pk.hex() != v["public_key"]:
        problems.append("public key differs from KeyGen(xi)")
    message = bytes.fromhex(v["message_hex"]).decode("utf-8")
    if digest(net, message).hex() != v["digest"]:
        problems.append("digest differs")
    for case in v["cases"]:
        got = verify(net, case["address"], case["message"], case["signature"])
        if got != case["valid"]:
            problems.append(f"case {case['name']!r}: verified {got}, the file says {case['valid']}")
    valid = next(c for c in v["cases"] if c["valid"])
    if valid["message"] != message:
        problems.append("the valid case signs another message than message_hex")
    if valid["address"] != bech32m_address(HRP[net], 1, spec.tagged("LTR/p2pqh", pk)):
        problems.append("the valid case's address is not the key's")
    _, sig = parse_proof(valid["signature"])
    # Domain separation: not a transaction-context signature, not valid under another magic.
    if mldsa.verify(pk, digest(net, message), TX_CONTEXT, sig):
        problems.append("the signature verifies under the transaction context")
    other = "main" if net != "main" else "regtest"
    if mldsa.verify(pk, digest(other, message), MESSAGE_CONTEXT, sig):
        problems.append(f"the signature verifies under {other}'s magic")
    for p in problems:
        print(f"message vector: {p}", file=sys.stderr)
    if problems:
        return 1
    print(f"message vector: {len(v['cases'])} cases agree with the reference ([WAL-11])")
    return 0


if __name__ == "__main__":
    sys.exit(main())
