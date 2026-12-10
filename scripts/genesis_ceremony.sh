#!/usr/bin/env bash
# The genesis ceremony (docs/GENESIS.md): mine the genesis blocks for a launch-day headline, check the
# result independently, and print the exact diff for params.rs, SPEC §6.1 and the Python reference.
# It never edits a tracked file: a maintainer reviews the diff and applies it in a commit.
#
#   scripts/genesis_ceremony.sh --headline TEXT [--time UNIX] [--threads N] [--out FILE] [--patch FILE]
#   scripts/genesis_ceremony.sh --verify FILE      re-check a result file (from --out) independently
#   scripts/genesis_ceremony.sh --verify-current   re-check the genesis blocks SPEC §6.1 states today
#   scripts/genesis_ceremony.sh --self-test        check that the diff it writes can be read back
#
# Mining runs crates/ltr-consensus/examples/mine_genesis.rs through scripts/heavy.sh (the machine-wide
# lock). The checks are Python written from docs/SPEC.md (§1-§3, §6), sharing no code with the node:
# they rebuild each block from the message, time, bits and nonce, hash it, and check its proof of work
# against SPEC's genesis bits and pow_limit.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD

usage() {
  sed -n '6,9p' "$0" | sed 's/^# \{0,1\}//' >&2
  exit 2
}

mode=mine headline="" time="" threads=4 out="" patch="" verify_file="" time_given=0
while [ $# -gt 0 ]; do
  case "$1" in
    --headline) [ $# -ge 2 ] || usage; headline=$2; shift 2 ;;
    --time) [ $# -ge 2 ] || usage; time=$2; time_given=1; shift 2 ;;
    --threads) [ $# -ge 2 ] || usage; threads=$2; shift 2 ;;
    --out) [ $# -ge 2 ] || usage; out=$2; shift 2 ;;
    --patch) [ $# -ge 2 ] || usage; patch=$2; shift 2 ;;
    --verify) [ $# -ge 2 ] || usage; mode=verify; verify_file=$2; shift 2 ;;
    --verify-current) mode=verify-current; shift ;;
    --self-test) mode=self-test; shift ;;
    -h|--help) usage ;;
    *) echo "genesis_ceremony: unknown argument $1" >&2; usage ;;
  esac
done

read -r -d '' PY <<'PYEOF' || true
import datetime, difflib, hashlib, json, os, re, struct, subprocess, sys, time as _time

ROOT = os.environ["ROOT"]
SPEC = os.path.join(ROOT, "docs", "SPEC.md")
PARAMS = os.path.join(ROOT, "crates", "ltr-consensus", "src", "params.rs")
REF = os.path.join(ROOT, "scripts", "vectors", "consensus_ref.py")
NETS = ("main", "devnet", "regtest")


def die(msg):
    print(f"genesis_ceremony: {msg}", file=sys.stderr)
    sys.exit(1)


# ---- SPEC §1-§3, §6, written from the text --------------------------------------------------------
def sha256(b):
    return hashlib.sha256(b).digest()


def tagged(tag, msg):  # [HASH-1]
    t = sha256(tag.encode())
    return sha256(t + t + msg)


def compact_size(n):  # [SER-1]
    if n < 0xFD:
        return bytes([n])
    if n <= 0xFFFF:
        return b"\xfd" + struct.pack("<H", n)
    if n <= 0xFFFFFFFF:
        return b"\xfe" + struct.pack("<I", n)
    return b"\xff" + struct.pack("<Q", n)


def var_bytes(b):  # [SER-3]
    return compact_size(len(b)) + b


def target(bits):  # [BLK-1], the compact encoding
    size, word = bits >> 24, bits & 0x007FFFFF
    t = word >> (8 * (3 - size)) if size <= 3 else word << (8 * (size - 3))
    if (word and bits & 0x00800000) or t == 0 or t >= 1 << 256:
        die(f"bits {bits:#010x} is not a valid compact target")
    return t


def genesis_header(network, message, time, bits, nonce):
    """SPEC §6.1: version 1, prev 0^32, one coinbase with lock_time 0, witness [network name], one
    data-carrier output of value 0 holding the message."""
    txin = bytes(32) + struct.pack("<I", 0xFFFFFFFF) + struct.pack("<I", 0xFFFFFFFF)  # null prevout, sequence
    lock = bytes([0x00]) + var_bytes(message)  # OutputLock: version 0 (data carrier) + program
    txout = struct.pack("<Q", 0) + lock
    base = struct.pack("<I", 1) + compact_size(1) + txin + compact_size(1) + txout + struct.pack("<Q", 0)
    wire = base + compact_size(1) + var_bytes(network.encode())  # one Witness: Vec<Bytes> of one item
    txid, wtxid = tagged("LTR/txid", base), tagged("LTR/wtxid", wire)  # [TX-1]
    # [HASH-4]: the merkle root of one leaf is the leaf. [BLK-3]: merkle and witness roots.
    return struct.pack("<I", 1) + bytes(32) + txid + wtxid + struct.pack("<QIQ", time, bits, nonce)


def block_hash(header):  # [HASH-3]; displayed in natural byte order, [CONV-2]
    assert len(header) == 120
    return sha256(sha256(header))


def meets(h, bits):  # [CONV-3]
    return int.from_bytes(h, "big") <= target(bits)


# ---- what SPEC §6.1 says today --------------------------------------------------------------------
def spec_table_row(text, label):
    m = re.search(r"^\| " + re.escape(label) + r"[^|]*\|(.*)$", text, re.M)
    if not m:
        die(f"SPEC §6.1 has no row {label!r}")
    cells = [c.strip().strip("`") for c in m.group(1).split("|")[:3]]
    return dict(zip(NETS, cells))


def spec_facts(text=None):
    """The genesis facts SPEC §6.1 states: of the file, or of `text` (a SPEC this script wrote)."""
    if text is None:
        text = open(SPEC, encoding="utf-8").read()
    bits = {n: int(v, 16) for n, v in spec_table_row(text, "genesis bits").items()}
    limit = {n: int(v, 16) for n, v in spec_table_row(text, "pow_limit (compact)").items()}
    nonces = {n: int(v.replace(",", "")) for n, v in spec_table_row(text, "genesis nonce").items()}
    t = re.search(r"`time = (\d+)`", text)
    msg = re.search(r'the (\d+)-byte message\s+`"([^"`]*)"`', text)
    hashes = re.search(r"Genesis hashes: main `([0-9a-f]{64})`,\s+devnet `([0-9a-f]{64})`,\s+regtest `([0-9a-f]{64})`", text)
    if not (t and msg and hashes):
        die("SPEC §6.1 no longer states the genesis time, message and hashes in the expected words")
    if int(msg.group(1)) != len(msg.group(2).encode()):
        die("SPEC §6.1 states a message length that is not the message's")
    return {"bits": bits, "pow_limit": limit, "nonces": nonces, "time": int(t.group(1)),
            "message": msg.group(2), "hashes": dict(zip(NETS, hashes.groups()))}


def message_problem(msg):
    """Why `msg` cannot be a genesis message, or None. SPEC §6.1 states it as `"<msg>"` in a code
    span, which `spec_facts` reads back: a double quote or a backtick inside would end that span early,
    and every later --verify would fail. So they are refused, like anything outside printable ASCII."""
    if not isinstance(msg, str) or not msg:
        return "the message is empty"
    if any(not 0x20 <= ord(c) <= 0x7E for c in msg):
        return "the headline must be printable ASCII (transliterate quotes and accents): it becomes a Rust byte string"
    if '"' in msg or "`" in msg:
        return ("the headline must not contain a double quote or a backtick: SPEC §6.1 quotes the message in a "
                "code span that could not be read back. Use single quotes (') instead")
    if len(msg.encode()) > 80:
        return f"the headline is {len(msg.encode())} bytes; a data carrier holds at most 80 ([LOCK-1])"
    return None


def check(result, facts, quiet=False):
    """Re-check every block of `result` from its message, time, bits and nonce."""
    problem = message_problem(result.get("message"))
    if problem:
        die(problem)
    message = result["message"].encode("ascii")
    ok = True
    for n in NETS:
        r = result["networks"][n]
        bits, nonce = int(r["bits"], 16), int(r["nonce"])
        h = block_hash(genesis_header(n, message, int(result["time"]), bits, nonce))
        lines = []
        if bits != facts["bits"][n]:
            lines.append(f"bits {bits:#010x} are not SPEC's genesis bits {facts['bits'][n]:#010x}")
        if target(bits) > target(facts["pow_limit"][n]):
            lines.append("target above pow_limit")
        if not meets(h, bits):
            lines.append("the hash does not meet the target")
        if r.get("hash") is not None and h.hex() != r["hash"]:
            lines.append(f"the block hashes to {h.hex()}, not {r['hash']}")
        if nonce <= 200_000:  # cheap enough to show it is the smallest nonce, as the miner reports
            for lower in range(nonce):
                if meets(block_hash(genesis_header(n, message, int(result["time"]), bits, lower)), bits):
                    lines.append(f"nonce {lower} also works: not the smallest")
                    break
        if lines:
            ok = False
            print(f"  {n}: FAIL: " + "; ".join(lines))
        elif not quiet:
            print(f"  {n}: ok  nonce {nonce}  hash {h.hex()}")
    return ok


# ---- the diff ---------------------------------------------------------------------------------------
def rust_bytes_literal(s):
    return 'b"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def underscores(n):
    return f"{n:_}"


def replace_once(text, old, new, what):
    count = text.count(old)
    if count != 1:
        die(f"{what}: expected exactly one {old!r}, found {count}: the file changed shape; update this script")
    return text.replace(old, new)


def iso(t):
    return datetime.datetime.fromtimestamp(t, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def new_files(result, facts):
    msg, t = result["message"], int(result["time"])
    nn = {n: int(result["networks"][n]["nonce"]) for n in NETS}
    nh = {n: result["networks"][n]["hash"] for n in NETS}
    out = {}

    p = open(PARAMS, encoding="utf-8").read()
    old_msg_lit = rust_bytes_literal(facts["message"])
    p = replace_once(p, f"pub const GENESIS_TIME: u64 = {underscores(facts['time'])};",
                     f"pub const GENESIS_TIME: u64 = {underscores(t)};", "params.rs GENESIS_TIME")
    p = replace_once(p, f"/// Genesis timestamp: {iso(facts['time'])}.", f"/// Genesis timestamp: {iso(t)}.",
                     "params.rs GENESIS_TIME comment")
    p = replace_once(p, f"    {old_msg_lit};", f"    {rust_bytes_literal(msg)};", "params.rs GENESIS_MESSAGE")
    p = replace_once(p, f"assert_eq!(GENESIS_MESSAGE.len(), {len(facts['message'].encode())});",
                     f"assert_eq!(GENESIS_MESSAGE.len(), {len(msg.encode())});", "params.rs message length test")
    for n, variant in zip(NETS, ("Main", "Devnet", "Regtest")):
        start = p.index(f"Network::{variant} => NetDef {{")
        old = f"genesis_nonce: {underscores(facts['nonces'][n])},"
        at = p.index(old, start)
        p = p[:at] + f"genesis_nonce: {underscores(nn[n])}," + p[at + len(old):]
        p = replace_once(p, f'"{facts["hashes"][n]}"', f'"{nh[n]}"', f"params.rs {n} hash")
    out[PARAMS] = p

    s = open(SPEC, encoding="utf-8").read()
    old_row = "| genesis nonce | " + " | ".join(f"{facts['nonces'][n]:,}" for n in NETS) + " |"
    s = replace_once(s, old_row, "| genesis nonce | " + " | ".join(f"{nn[n]:,}" for n in NETS) + " |", "SPEC nonce row")
    s = replace_once(s, f"`time = {facts['time']}` ({iso(facts['time'])})", f"`time = {t}` ({iso(t)})", "SPEC time")
    s = replace_once(s, f"{len(facts['message'].encode())}-byte message", f"{len(msg.encode())}-byte message",
                     "SPEC message length")
    s = replace_once(s, f'`"{facts["message"]}"`', f'`"{msg}"`', "SPEC message")
    for n in NETS:
        s = replace_once(s, f"`{facts['hashes'][n]}`", f"`{nh[n]}`", f"SPEC {n} hash")
    out[SPEC] = s

    r = open(REF, encoding="utf-8").read()
    r = replace_once(r, f"GENESIS_TIME = {underscores(facts['time'])}", f"GENESIS_TIME = {underscores(t)}", "consensus_ref.py time")
    r = replace_once(r, f"MESSAGE = {rust_bytes_literal(facts['message'])}", f"MESSAGE = {rust_bytes_literal(msg)}",
                     "consensus_ref.py message")
    # Only the `NETS = {` table: other tables of the file are keyed by network name too.
    start = r.find("\nNETS = {")
    end = r.find("\n}", start)
    if start < 0 or end < 0:
        die("consensus_ref.py: no `NETS = {` table")
    table = r[start:end]
    for n in NETS:
        line = re.search(rf'^    "{n}": \(([^)]*)\),$', table, re.M)
        if not line:
            die(f"consensus_ref.py: no NETS entry for {n}")
        fields = [f.strip() for f in line.group(1).split(",")]
        if len(fields) != 5 or int(fields[2].replace("_", "")) != facts["nonces"][n]:
            die(f"consensus_ref.py: {n}'s NETS entry is not (pow_limit, bits, nonce, spacing, half_life) with SPEC's nonce")
        fields[2] = underscores(nn[n])
        table = table.replace(line.group(0), f'    "{n}": ({", ".join(fields)}),')
    r = r[:start] + table + r[end:]
    out[REF] = r
    return out


def patch_text(files):
    chunks = []
    for path, new in files.items():
        old = open(path, encoding="utf-8").read()
        rel = os.path.relpath(path, ROOT)
        chunks.extend(difflib.unified_diff(old.splitlines(True), new.splitlines(True), f"a/{rel}", f"b/{rel}"))
    return "".join(chunks)


def also_mentions(facts):
    """Every other file under the repository that names the old genesis values."""
    needles = [facts["message"]] + list(facts["hashes"].values()) + [str(facts["time"]), underscores(facts["time"])]
    skip_dirs = {".git", "target", "node_modules", "dist", "__pycache__", "corpus", "artifacts"}
    found = []
    for base, dirs, names in os.walk(ROOT):
        dirs[:] = [d for d in dirs if d not in skip_dirs and not d.startswith("target")]
        for name in names:
            path = os.path.join(base, name)
            if path in (PARAMS, SPEC, REF):
                continue
            try:
                if os.path.getsize(path) > 50_000_000:
                    continue
                text = open(path, encoding="utf-8").read()
            except (UnicodeDecodeError, OSError):
                continue
            hits = [n for n in needles if n in text]
            if hits:
                found.append((os.path.relpath(path, ROOT), sorted(set(hits), key=needles.index)))
    return sorted(found)


def describe(needle, facts):
    for n in NETS:
        if needle == facts["hashes"][n]:
            return f"{n} genesis hash"
    return "genesis message" if needle == facts["message"] else "genesis time"


def round_trip(files, result):
    """What the patched SPEC and Python reference would state differently from `result`: empty when
    every later --verify and --verify-current can read the patched files back."""
    import ast
    got = spec_facts(files[SPEC])
    bad = []
    if got["message"] != result["message"]:
        bad.append(f"SPEC message reads back as {got['message']!r}")
    if got["time"] != int(result["time"]):
        bad.append(f"SPEC time reads back as {got['time']}")
    for n in NETS:
        if got["nonces"][n] != int(result["networks"][n]["nonce"]):
            bad.append(f"SPEC {n} nonce reads back as {got['nonces'][n]}")
        if got["hashes"][n] != result["networks"][n]["hash"]:
            bad.append(f"SPEC {n} hash reads back as {got['hashes'][n]}")
    m = re.search(r"^MESSAGE = (b\".*\")$", files[REF], re.M)
    if not m or ast.literal_eval(m.group(1)) != result["message"].encode():
        bad.append("consensus_ref.py MESSAGE does not read back")
    return bad


def self_test(facts):
    """Write the diff for awkward but allowed messages, read it back, and check that the refused ones
    are refused. Reads the tracked files; writes nothing."""
    allowed = ["a", "Lataris genesis 2027-01-15: 'Bank bailout' \\ back|slash {x} $y #z !w",
               "x" * 80, " leading and trailing spaces "]
    refused = ['say "hi"', "tick ` mark", "caf\u00e9", "x" * 81, ""]
    failures = []
    for msg in allowed:
        problem = message_problem(msg)
        if problem:
            failures.append(f"{msg!r} refused: {problem}")
            continue
        res = {"message": msg, "time": facts["time"] + 60,
               "networks": {n: {"bits": f"{facts['bits'][n]:#010x}", "nonce": facts["nonces"][n] + 1,
                                "hash": format(i + 1, "064x")} for i, n in enumerate(NETS)}}
        bad = round_trip(new_files(res, facts), res)
        failures.extend(f"{msg!r}: {b}" for b in bad)
    failures.extend(f"{msg!r} accepted" for msg in refused if message_problem(msg) is None)
    for f in failures:
        print(f"  FAIL: {f}")
    print(f"self-test: {len(allowed)} messages written and read back, {len(refused)} refused: "
          + ("FAILED" if failures else "ok"))
    sys.exit(1 if failures else 0)


def main():
    cmd = sys.argv[1]
    facts = spec_facts()
    if cmd == "verify-current":
        current = {"message": facts["message"], "time": facts["time"],
                   "networks": {n: {"bits": f"{facts['bits'][n]:#010x}", "nonce": facts["nonces"][n],
                                    "hash": facts["hashes"][n]} for n in NETS}}
        print(f"SPEC §6.1 today: time {facts['time']} ({iso(facts['time'])}), message {facts['message']!r}")
        sys.exit(0 if check(current, facts) else 1)
    if cmd == "check-input":
        headline, t, given = sys.argv[2], int(sys.argv[3]), sys.argv[4] == "1"
        if not headline:
            die("--headline is required")
        problem = message_problem(headline)
        if problem:
            die(problem)
        if headline == facts["message"]:
            die("that is the current message; use --verify-current to check it")
        now = int(_time.time())
        if t > now:
            die(f"--time {t} ({iso(t)}) is in the future: block 1 must be later than genesis ([BLK-7])")
        if not given:
            print(f"note: no --time given; the genesis time stays {t} ({iso(t)}). The ceremony normally sets launch day.")
        elif now - t > 7 * 86400:
            print(f"warning: --time {iso(t)} is more than a week before now; a dated genesis should carry launch day")
        return
    if cmd == "result":
        headline, t = sys.argv[2], int(sys.argv[3])
        res = {"format": "lataris-genesis-result", "version": 1, "message": headline, "time": t, "networks": {}}
        for line in sys.stdin.read().splitlines():
            m = re.fullmatch(r"(main|devnet|regtest): bits (0x[0-9a-f]{8}) nonce (\d+) hash ([0-9a-f]{64})", line.strip())
            if m:
                res["networks"][m.group(1)] = {"bits": m.group(2), "nonce": int(m.group(3)), "hash": m.group(4)}
        if set(res["networks"]) != set(NETS):
            die("the miner did not report all three networks")
        print(json.dumps(res, indent=2))
        return
    if cmd == "verify":
        res = json.load(open(sys.argv[2], encoding="utf-8"))
        if res.get("format") != "lataris-genesis-result" or res.get("version") != 1:
            die("not a lataris-genesis-result file, version 1")
        print(f"checking: time {res['time']} ({iso(int(res['time']))}), message {res['message']!r}")
        sys.exit(0 if check(res, facts) else 1)
    if cmd == "self-test":
        self_test(facts)
        return
    if cmd == "diff":
        res = json.load(open(sys.argv[2], encoding="utf-8"))
        problem = message_problem(res.get("message"))
        if problem:
            die(problem)
        files = new_files(res, facts)
        bad = round_trip(files, res)
        if bad:
            die("the diff would not read back (" + "; ".join(bad) + "): nothing written")
        text = patch_text(files)
        if len(sys.argv) > 3 and sys.argv[3]:
            open(sys.argv[3], "w", encoding="utf-8").write(text)
        print(text, end="")
        print("\n# Other files that name the old genesis values (update or regenerate each; see docs/GENESIS.md):")
        for rel, hits in also_mentions(facts):
            print(f"#   {rel}: " + ", ".join(describe(h, facts) for h in hits))
        return
    die(f"unknown command {cmd}")


main()
PYEOF

py() { ROOT="$ROOT" python3 -I -c "$PY" "$@"; }

case "$mode" in
  verify-current) py verify-current ;;
  self-test) py self-test ;;
  verify) py verify "$verify_file" ;;
  mine)
    if [ -z "$time" ]; then
      time=$(sed -n 's/^pub const GENESIS_TIME: u64 = \([0-9_]*\);$/\1/p' crates/ltr-consensus/src/params.rs | tr -d _)
    fi
    case "$time" in ''|*[!0-9]*) echo "genesis_ceremony: --time must be whole seconds since 1970" >&2; exit 2 ;; esac
    case "$threads" in ''|*[!0-9]*|0) echo "genesis_ceremony: --threads must be a whole number above 0" >&2; exit 2 ;; esac
    py check-input "$headline" "$time" "$time_given"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    echo "Mining main, devnet and regtest for: $headline"
    HEAVY_LABEL=genesis-ceremony scripts/heavy.sh cargo run --release --locked -q -p ltr-consensus \
      --example mine_genesis -- "$threads" --message "$headline" --time "$time" | tee "$work/miner.txt"
    py result "$headline" "$time" < "$work/miner.txt" > "$work/result.json"
    echo
    echo "Independent check (Python from SPEC, not the node's code):"
    py verify "$work/result.json"
    if [ -n "$out" ]; then cp "$work/result.json" "$out"; echo "Result written to $out"; fi
    echo
    echo "# The diff to apply (nothing has been changed). With --patch it is also written to a file."
    py diff "$work/result.json" "$patch"
    ;;
esac
