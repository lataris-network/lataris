"""The shared vector files, read from the repository (never copied)."""

from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
WAL8_PATH = ROOT / "packages" / "sdk" / "vectors" / "wal8.json"
RULES_PATH = ROOT / "testdata" / "consensus" / "rules.json"
CONSENSUS_PATH = ROOT / "testdata" / "consensus" / "consensus.json"

WAL8 = json.loads(WAL8_PATH.read_text(encoding="utf-8"))
RULES = json.loads(RULES_PATH.read_text(encoding="utf-8"))
CONSENSUS = json.loads(CONSENSUS_PATH.read_text(encoding="utf-8"))

A = WAL8["addresses"]["A"]
MAIN = WAL8["addresses"]["MAIN"]


def fill(text: str) -> str:
    """Fill in ``{A}``, ``{A_UPPER}`` and ``{MAIN}`` as ``packages/sdk/src/test-util.ts`` does."""
    return text.replace("{A_UPPER}", A.upper()).replace("{A}", A).replace("{MAIN}", MAIN)
