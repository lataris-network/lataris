"""Per-crate coverage from `cargo llvm-cov --json --summary-only`, and the floors (docs/TESTING.md).

The floors apply to the crates that decide consensus. They are set a little under the measured
value, so a change that adds untested consensus code fails; raise them as tests are added.

Run with: python3 -I scripts/coverage_floor.py target/coverage/summary.json
"""
import json
import pathlib
import sys

# Lines covered, percent, at least.
# The measured line coverage, minus about 2 points so noise does not fail the check:
# crypto 93.5, primitives 96.6, consensus 96.1, chain 92.5.
FLOORS = {
    "ltr-crypto": 91,
    "ltr-primitives": 94,
    "ltr-consensus": 94,
    "ltr-chain": 90,
}


def crate_of(path):
    parts = pathlib.Path(path).parts
    for top in ("crates", "bins"):
        if top in parts:
            i = parts.index(top)
            if i + 2 < len(parts) and parts[i + 2] == "src":
                return parts[i + 1]
    return None


def main():
    doc = json.loads(pathlib.Path(sys.argv[1]).read_text())
    per = {}
    for f in doc["data"][0]["files"]:
        c = crate_of(f["filename"])
        if c is None:
            continue
        s = per.setdefault(c, {"lines": 0, "lines_hit": 0, "regions": 0, "regions_hit": 0})
        s["lines"] += f["summary"]["lines"]["count"]
        s["lines_hit"] += f["summary"]["lines"]["covered"]
        s["regions"] += f["summary"]["regions"]["count"]
        s["regions_hit"] += f["summary"]["regions"]["covered"]
    failed = []
    print(f"{'crate':<16} {'lines':>8} {'covered':>8} {'regions':>8}  floor")
    for c in sorted(per):
        s = per[c]
        lines = 100 * s["lines_hit"] / max(1, s["lines"])
        regions = 100 * s["regions_hit"] / max(1, s["regions"])
        floor = FLOORS.get(c)
        mark = ""
        if floor is not None:
            mark = f"{floor}%" + ("" if lines >= floor else "  BELOW")
            if lines < floor:
                failed.append(c)
        print(f"{c:<16} {s['lines']:>8} {lines:>7.1f}% {regions:>7.1f}%  {mark}")
    if failed:
        print(f"coverage below the floor: {', '.join(failed)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
