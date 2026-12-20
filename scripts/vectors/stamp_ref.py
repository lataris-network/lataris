#!/usr/bin/env python3
"""Vectors for file stamps (docs/WALLET.md, "File stamps"; docs/EXPLORER.md, "File stamps").

A stamp is a data-carrier output (version 0x00, SPEC §4) whose program is

    "LTRS" || 0x01 || TaggedHash("LTR/stamp", file)        37 bytes

with TaggedHash(tag, x) = SHA256(SHA256(tag) || SHA256(tag) || x) as in [HASH-1]. The file itself
never leaves the machine: only the 32-byte digest goes into the transaction. This script computes
the vectors with Python's hashlib alone, no Rust or TypeScript code; the Rust format
(crates/ltr-primitives/src/stamp.rs) and the explorer page (apps/explorer-web/src/stamp.ts) both
check the file it writes.

    python3 -I scripts/vectors/stamp_ref.py           # writes testdata/wallet/stamp.json
    python3 -I scripts/vectors/stamp_ref.py --check   # recomputes it and compares
"""
import hashlib
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
OUT = ROOT / "testdata" / "wallet" / "stamp.json"

TAG = b"LTR/stamp"
MARKER = b"LTRS"
VERSION = 1


def tagged(tag: bytes, data: bytes) -> bytes:
    t = hashlib.sha256(tag).digest()
    return hashlib.sha256(t + t + data).digest()


def payload(digest: bytes) -> bytes:
    return MARKER + bytes([VERSION]) + digest


# Files: as text (UTF-8), as hex, or as one byte repeated. The lengths around 55, 56, 64 and 119 bytes
# cross SHA-256's padding and block edges once the 64-byte tag prefix is in front.
FILES = [
    {"name": "empty file", "hex": ""},
    {"name": "abc", "text": "abc"},
    {"name": "a sentence", "text": "The quick brown fox jumps over the lazy dog"},
    {"name": "one changed letter", "text": "The quick brown fox jumps over the lazy cog"},
    {"name": "every byte value", "hex": bytes(range(256)).hex()},
    {"name": "55 bytes", "repeat_hex": "78", "count": 55},
    {"name": "56 bytes", "repeat_hex": "78", "count": 56},
    {"name": "63 bytes", "repeat_hex": "78", "count": 63},
    {"name": "64 bytes", "repeat_hex": "78", "count": 64},
    {"name": "65 bytes", "repeat_hex": "78", "count": 65},
    {"name": "119 bytes", "repeat_hex": "00", "count": 119},
    {"name": "120 bytes", "repeat_hex": "00", "count": 120},
    {"name": "one million bytes", "repeat_hex": "61", "count": 1_000_000},
    {"name": "UTF-8 text", "text": "Lataris – ¥ 文件 ✓"},
]

# Data-carrier programs that are not stamps.
NOT_STAMPS = [
    {"name": "empty program", "program": ""},
    {"name": "marker only", "program": MARKER.hex()},
    {"name": "one byte short", "program": payload(bytes(32))[:-1].hex()},
    {"name": "one byte long", "program": (payload(bytes(32)) + b"\x00").hex()},
    {"name": "version 2", "program": (MARKER + b"\x02" + bytes(32)).hex()},
    {"name": "version 0", "program": (MARKER + b"\x00" + bytes(32)).hex()},
    {"name": "lower-case marker", "program": (b"ltrs" + b"\x01" + bytes(32)).hex()},
    {"name": "a rescue commitment prefix", "program": (b"LTRR" + bytes(33)).hex()},
]


def content(f) -> bytes:
    if "text" in f:
        return f["text"].encode("utf-8")
    if "hex" in f:
        return bytes.fromhex(f["hex"])
    return bytes.fromhex(f["repeat_hex"]) * f["count"]


def build():
    files = []
    for f in FILES:
        d = tagged(TAG, content(f))
        files.append({**f, "digest": d.hex(), "payload": payload(d).hex()})
    return {
        "about": "File stamps: payload = \"LTRS\" || 0x01 || TaggedHash(\"LTR/stamp\", file). "
                 "Written by scripts/vectors/stamp_ref.py.",
        "tag": TAG.decode(),
        "marker_hex": MARKER.hex(),
        "version": VERSION,
        "payload_len": len(MARKER) + 1 + 32,
        "files": files,
        "not_stamps": NOT_STAMPS,
    }


def main():
    text = json.dumps(build(), indent=2, ensure_ascii=False) + "\n"
    if "--check" in sys.argv:
        if OUT.read_text(encoding="utf-8") != text:
            print(f"{OUT.relative_to(ROOT)} differs from the reference", file=sys.stderr)
            sys.exit(1)
        print("stamp vectors: ok")
        return
    OUT.write_text(text, encoding="utf-8")
    print(f"wrote {OUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
