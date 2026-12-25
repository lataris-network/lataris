#!/usr/bin/env python3
"""Rule traceability (review finding R-08): every rule of docs/SPEC.md against its evidence.

For each `**[RULE-N]**` in the SPEC it finds:
  - Rust tests: `// covers: [RULE-N]` comments under crates/ and bins/;
  - the Python reference: `[RULE-N]` tags or `"RULE-N"` verdicts in scripts/vectors/*.py, written
    from the SPEC, not from the Rust code;
  - negative vectors: steps of testdata/consensus/rules.json rejected for that rule.

It fails when a rule has no Rust test, when a consensus rule (the families in CONSENSUS) has no
Python check and is not in KNOWN_GAPS, or when anything still names a withdrawn rule. A gap that has been closed must leave KNOWN_GAPS too, so the
list stays true. `--write` regenerates docs/TRACEABILITY.md; without it the file must be current.

    python3 -I scripts/trace.py [--write]
"""

import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
CONSENSUS = {"SER", "CONV", "HASH", "TX", "LOCK", "SIG", "ADDR", "BLK", "DIFF", "SUBSIDY", "GEN", "CHAIN",
             "PT", "POW"}
# Rules in a consensus family that are local policy, not consensus: no Python check is expected.
LOCAL_POLICY = {
    "CHAIN-5": "pruning: which block files a node keeps is its own choice",
    "CHAIN-6": "UTXO snapshots: which UTXO set a node starts from is its own choice; background validation re-checks it",
    "CHAIN-7": "storage integrity: when a node stops trusting its own data directory is its own choice",
    "CHAIN-8": "upgrading past a rule's height: when a node judges its stored blocks again is its own choice",
}
# Consensus rules the Python reference does not check yet, and why.
KNOWN_GAPS = {
    "SER-6": "canonical re-encoding is checked by Rust round-trip tests only",
}
# A rule id is a family and a number ([TX-3]) or, for the policy-tree rules, a family and a name
# ([PT-LEAF]).
ID = r"[A-Z0-9]+-(?:\d+|[A-Z]+)"
RULE = re.compile(rf"\*\*\[({ID})\]\*\*")
# A withdrawn rule ([BLK-1], ADR 0022) is written `[RULE-N] *Withdrawn*`: defined no more, and nothing may
# claim to check it.
WITHDRAWN = re.compile(rf"\[({ID})\] \*Withdrawn\*")


def withdrawn_rules() -> set:
    return set(WITHDRAWN.findall((ROOT / "docs/SPEC.md").read_text()))


def spec_rules() -> list:
    seen = []
    for m in RULE.finditer((ROOT / "docs/SPEC.md").read_text()):
        if m.group(1) not in seen:
            seen.append(m.group(1))
    return seen


def rust_covers() -> dict:
    out: dict = {}
    for base in ("crates", "bins"):
        for path in sorted((ROOT / base).rglob("*.rs")):
            if "target" in path.parts:
                continue
            for line in path.read_text().splitlines():
                i = line.find("// covers:")
                if i < 0:
                    continue
                for rule in re.findall(rf"\[({ID})\]", line[i:]):
                    out.setdefault(rule, set()).add(str(path.relative_to(ROOT)))
    return out


def python_checks() -> dict:
    out: dict = {}
    for path in sorted((ROOT / "scripts/vectors").glob("*.py")):
        text = path.read_text()
        for rule in set(re.findall(rf"\[({ID})\]", text)) | set(re.findall(rf"\"({ID})\"", text)):
            out.setdefault(rule, set()).add(path.name)
    return out


def negative_vectors() -> dict:
    out: dict = {}
    doc = json.loads((ROOT / "testdata/consensus/rules.json").read_text())
    for sc in doc["scenarios"]:
        for step in sc["steps"]:
            if step.get("expect") == "invalid" and step.get("error"):
                out[step["error"]] = out.get(step["error"], 0) + 1
    return out


def matrix() -> tuple:
    rules = spec_rules()
    rust, py, neg = rust_covers(), python_checks(), negative_vectors()
    rows, problems = [], []
    for r in rules:
        family = r.rsplit("-", 1)[0]
        consensus = family in CONSENSUS and r not in LOCAL_POLICY
        if r not in rust:
            problems.append(f"{r}: no Rust test names it (`// covers: [{r}]`)")
        if consensus and r not in py and r not in KNOWN_GAPS:
            problems.append(f"{r}: consensus rule with no Python check (add one, or a KNOWN_GAPS entry)")
        if r in KNOWN_GAPS and r in py:
            problems.append(f"{r}: listed in KNOWN_GAPS but the Python reference checks it now")
        python = ", ".join(sorted(py.get(r, ()))) or (f"gap: {KNOWN_GAPS[r]}" if r in KNOWN_GAPS else
                                                       ("—" if consensus else "n/a (not consensus)"))
        rows.append(f"| {r} | {len(rust.get(r, ()))} | {python} | {neg.get(r, 0) or ''} |")
    for gap in KNOWN_GAPS:
        if gap not in rules:
            problems.append(f"{gap}: in KNOWN_GAPS but not a SPEC rule")
    for w in sorted(withdrawn_rules()):
        if w in rust:
            problems.append(f"{w}: withdrawn, but a Rust test still names it")
        if w in py:
            problems.append(f"{w}: withdrawn, but the Python reference still names it")
        if neg.get(w):
            problems.append(f"{w}: withdrawn, but rules.json still rejects steps for it")
    text = "\n".join([
        "# Rule traceability",
        "",
        "Generated by `scripts/trace.py` from docs/SPEC.md, the `// covers:` tags of the Rust tests, the",
        "Python reference (`scripts/vectors/`, written from the SPEC) and testdata/consensus/rules.json.",
        "Do not edit by hand: run `python3 -I scripts/trace.py --write`.",
        "",
        "| Rule | Rust test files | Python reference | Negative vectors (rules.json) |",
        "|---|---|---|---|",
        *rows,
        "",
    ])
    consensus_rules = [r for r in rules if r.rsplit("-", 1)[0] in CONSENSUS and r not in LOCAL_POLICY]
    both = sum(1 for r in consensus_rules if r in rust and r in py)
    summary = (f"{len(rules)} rules; {sum(1 for r in rules if r in rust)} with a Rust test; "
               f"{both}/{len(consensus_rules)} consensus rules checked by both implementations")
    return text, problems, summary


def main() -> int:
    text, problems, summary = matrix()
    out = ROOT / "docs/TRACEABILITY.md"
    if "--write" in sys.argv:
        out.write_text(text)
    elif not out.exists() or out.read_text() != text:
        problems.append("docs/TRACEABILITY.md is out of date: run python3 -I scripts/trace.py --write")
    print(f"traceability: {summary}")
    for p in problems:
        print(f"TRACE: {p}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
