#!/usr/bin/env python3
"""Independent reference for SPEC [WAL-1] and [WAL-2]: BIP39 seed and hardened HMAC-SHA512
derivation of ML-DSA key-generation seeds (xi). Writes testdata/wallet/derivation.json.

Uses only the Python standard library, so it shares no code with the Rust implementation."""
import hashlib, hmac, json, pathlib, unicodedata

MASTER_KEY = b"Lataris ML-DSA seed"
HARDENED = 0x80000000
PURPOSE = 204


def bip39_seed(mnemonic: str, passphrase: str) -> bytes:
    m = unicodedata.normalize("NFKD", mnemonic).encode()
    salt = ("mnemonic" + unicodedata.normalize("NFKD", passphrase)).encode()
    return hashlib.pbkdf2_hmac("sha512", m, salt, 2048, 64)


def master(seed: bytes):
    i = hmac.new(MASTER_KEY, seed, hashlib.sha512).digest()
    return i[:32], i[32:]


def child(k: bytes, c: bytes, index: int):
    assert 0 <= index < HARDENED
    data = b"\x00" + k + (index + HARDENED).to_bytes(4, "big")
    i = hmac.new(c, data, hashlib.sha512).digest()
    return i[:32], i[32:]


def derive(seed: bytes, path):
    k, c = master(seed)
    for index in path:
        k, c = child(k, c, index)
    return k


def main():
    root = pathlib.Path(__file__).resolve().parents[2]
    mnemonic = " ".join(["abandon"] * 23 + ["art"])
    cases = []
    for passphrase in ["", "TREZOR", "pässwörd"]:
        seed = bip39_seed(mnemonic, passphrase)
        k, c = master(seed)
        entry = {"passphrase": passphrase, "seed": seed.hex(), "master_key": k.hex(), "master_chain": c.hex(), "paths": []}
        for coin in (0, 1):
            for change in (0, 1):
                for index in (0, 1, 7, 1000):
                    path = [PURPOSE, coin, 0, change, index]
                    entry["paths"].append({"path": path, "xi": derive(seed, path).hex()})
        cases.append(entry)
    out = {"mnemonic": mnemonic, "master_hmac_key": MASTER_KEY.decode(), "purpose": PURPOSE, "cases": cases}
    dst = root / "testdata" / "wallet" / "derivation.json"
    dst.write_text(json.dumps(out, indent=1, ensure_ascii=False) + "\n")
    print(f"wrote {dst} ({sum(len(c['paths']) for c in cases)} paths)")


if __name__ == "__main__":
    main()
