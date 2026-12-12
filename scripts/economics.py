"""Lataris economics: issuance, the security budget paid by the subsidy, the weight and fee of a payment,
block capacity, the probability that an attacker catches up, and the work behind a confirmation.

Every figure is computed from main's consensus parameters (crates/ltr-consensus/src/params.rs) and the
SPEC's encoding (docs/SPEC.md). The script checks those files before it prints anything, and stops if a
value here no longer matches them. There are no prices: amounts are in LTR or base units, and every hash
rate is either measured in this repository (named) or an input the reader can change (labelled).
docs/ECONOMICS.md explains the tables; the website's Economics page computes the same tables in
TypeScript and its unit test compares them with `--json`.

Run: python3 -I scripts/economics.py              (tables)
     python3 -I scripts/economics.py --json       (everything, exact integers as decimal strings)
     python3 -I scripts/economics.py --markdown   (docs/ECONOMICS.md's tables, to paste into it)
     python3 -I scripts/economics.py --check-doc  (stop unless docs/ECONOMICS.md shows these figures)
"""
import json
import math
import pathlib
import re
import sys
from fractions import Fraction

REPO = pathlib.Path(__file__).resolve().parent.parent

# ---- Main's parameters, defined once and checked against params.rs below ----------------------------
COIN = 100_000_000
MAIN = {
    "spacing": 60,  # target seconds between blocks ([DIFF-1], ADR 0011, proposed)
    "initial_subsidy": 5 * COIN,  # [SUBSIDY-1]
    "halving_interval": 2_100_000,
    "launch_free_blocks": 4_320,  # ADR 0013
    "max_block_weight": 800_000,  # [BLK-4], ADR 0011 amendment 1
    "pow_limit_bits": 0x1F00_FFFF,  # also main's genesis bits, the ASERT anchor ([POW-1], [DIFF-1])
}
TOTAL_SUPPLY = 2_097_839_472_700_000  # params.rs total_supply and the SPEC ([SUBSIDY-1])

# ---- The encoding (SPEC §2, §3, [LOCK-2], [BLK-4]), checked against the SPEC below ----------------
HEADER_BYTES = 120
TX_VERSION_BYTES = 4  # version: u32
TX_LOCK_TIME_BYTES = 8  # lock_time: u64
TXIN_BYTES = 40  # prevout (36) + sequence (4)
TXOUT_VALUE_BYTES = 8  # value: u64
LOCK_VERSION_BYTES = 1  # OutputLock.version: u8
P2PQH_PROGRAM_BYTES = 32
MLDSA_PK_BYTES = 1_952
MLDSA_SIG_BYTES = 3_309
MAX_COINBASE_DATA_LEN = 100  # [TX-6]: the coinbase's one witness item (ltr-primitives transaction.rs)

# ---- The reference node's block building (crates/ltr-node/src/mining.rs), checked below -------------
# template() fills a block from the mempool up to max_block_weight - COINBASE_WEIGHT_RESERVE, excluding
# the coinbase; getblocktemplate, regtest generate and ltr-miner all build blocks through it.
NODE_COINBASE_WEIGHT_RESERVE = 8_000
# Node::generate's coinbase extra: the height (u32) and a counter (u32), crates/ltr-node/src/lib.rs.
GENERATE_EXTRA_BYTES = 8

# ---- Measured in this repository ------------------------------------------------------------------
# One ltr-miner thread in fast mode (RandomX-LTR, ADR 0022): docs/MINING.md section 5, on the development
# machine that docs/BENCHMARKS.md names (AMD Ryzen 5 5600H).
CPU_THREAD_HASHES_PER_S = 584
# The wallet's default fee-rate cap, units/vB (crates/ltr-wallet/src/fees.rs).
WALLET_DEFAULT_MAX_FEE_RATE = 100
# ADR 0011's propagation measurement: one block of real 1-input, 2-output ML-DSA payments.
MEASURED_BLOCK = {"payments": 266, "weight": 1_549_006}

# ---- Inputs, not facts: change them to see other cases --------------------------------------------
FEE_RATES = [1, 2, 5, 10, 25, 50, 100]  # units per vB
YEARS = [1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 20, 24, 28, 32, 40, 48, 60, 80, 100, 116]
Q_PERCENT = [10, 15, 20, 25, 30, 35, 40, 45]  # the attacker's share of all hash rate
Z_BLOCKS = [1, 2, 3, 6, 10, 20, 30, 60, 120]  # confirmations the recipient waits for
WORK_Z = [1, 10, 60, 360, 1_440]
NETWORK_RATES = [10**6, 10**8, 10**10]  # assumed network hash rates, H/s: examples, not estimates
ATTACKER_MULTIPLES = [1, 2, 10]  # an attacker with k times the network's hash rate
COINBASE_EXTRA_BYTES = GENERATE_EXTRA_BYTES  # the coinbase assumed in a full block: one P2PQH output and this
THRESHOLDS = [Fraction(1, 1_000), Fraction(1, 1_000_000)]


# ---- Checks against the repository ----------------------------------------------------------------
def _read(path):
    return (REPO / path).read_text(encoding="utf-8")


def _field(block, name):
    """The value of `name: <expr>,` in a NetDef block of params.rs, as an integer."""
    m = re.search(r"\n\s*" + name + r": (0x[0-9A-Fa-f_]+|[0-9_]+)( \* COIN)?,", block)
    if not m:
        raise SystemExit(f"economics.py: {name} not found in params.rs")
    v = int(m.group(1).replace("_", ""), 0)
    return v * COIN if m.group(2) else v


def check_repository():
    """Stop if a value above no longer matches params.rs, the SPEC, ltr-primitives or the ADRs."""
    params = _read("crates/ltr-consensus/src/params.rs")
    a = params.index("Network::Main => NetDef {")
    block = params[a : params.index("Network::Devnet => NetDef {", a)]
    bad = [f"{k}: here {v}, params.rs {_field(block, k)}" for k, v in MAIN.items() if _field(block, k) != v]
    if "2_097_839_472_700_000" not in params:
        bad.append("params.rs no longer tests the total supply 2_097_839_472_700_000")
    amount = _read("crates/ltr-primitives/src/amount.rs")
    if "pub const COIN: u64 = 100_000_000;" not in amount:
        bad.append("COIN changed in amount.rs")
    if f"pub const HEADER_SIZE: usize = {HEADER_BYTES};" not in _read("crates/ltr-primitives/src/block.rs"):
        bad.append("HEADER_SIZE changed in block.rs")
    if f"pub const DEFAULT_MAX_FEE_RATE: u64 = {WALLET_DEFAULT_MAX_FEE_RATE};" not in _read("crates/ltr-wallet/src/fees.rs"):
        bad.append("DEFAULT_MAX_FEE_RATE changed in ltr-wallet/src/fees.rs")
    spec = _read("docs/SPEC.md")
    for needle in [
        "version: u32",
        "lock_time: u64",
        "TxIn       = prevout: OutPoint ‖ sequence: u32                      (40 bytes)",
        "TxOut      = value: u64 ‖ lock: OutputLock",
        "OutputLock = version: u8 ‖ program: Bytes",
        "| 0x01 | P2PQH | 32 bytes: `TaggedHash(\"LTR/p2pqh\", pk)` | `[pk (1952 B), sig (3309 B)]` |",
        "4 × (120 + len(CompactSize(tx count)))",
        "`weight = 4 × len(base) + (len(wire) − len(base))`",
        "`vsize = ceil(weight / 4)`",
        "2,097,839,472,700,000",
    ]:
        if needle not in spec:
            bad.append(f"SPEC no longer says: {needle}")
    if f"{CPU_THREAD_HASHES_PER_S} hashes a second" not in _read("docs/MINING.md"):
        bad.append(f"docs/MINING.md no longer gives {CPU_THREAD_HASHES_PER_S} hashes a second for one ltr-miner thread")
    if "266 real ML-DSA payments: 1,549,006 WU" not in _read("docs/adr/0011-one-minute-blocks.md"):
        bad.append("ADR 0011's propagation block (266 payments, 1,549,006 WU) changed")
    if f"pub const MAX_COINBASE_DATA_LEN: usize = {MAX_COINBASE_DATA_LEN};" not in _read(
            "crates/ltr-primitives/src/transaction.rs"):
        bad.append("MAX_COINBASE_DATA_LEN changed in ltr-primitives/src/transaction.rs")
    mining = _read("crates/ltr-node/src/mining.rs")
    if f"pub const COINBASE_WEIGHT_RESERVE: u64 = {NODE_COINBASE_WEIGHT_RESERVE:_};" not in mining:
        bad.append("COINBASE_WEIGHT_RESERVE changed in ltr-node/src/mining.rs")
    if ".saturating_sub(COINBASE_WEIGHT_RESERVE);" not in mining or "select_for_block(budget)" not in mining:
        bad.append("ltr-node's template() no longer fills max_block_weight - COINBASE_WEIGHT_RESERVE")
    node = _read("crates/ltr-node/src/lib.rs")
    if ("let mut extra = template.height.to_le_bytes().to_vec();" not in node
            or "extra.extend_from_slice(&i.to_le_bytes());" not in node):
        bad.append("Node::generate's coinbase extra (height and counter, 8 bytes) changed in ltr-node/src/lib.rs")
    if bad:
        raise SystemExit("economics.py: the parameters drifted from the repository:\n  " + "\n  ".join(bad))


# ---- The schedule (exact integers) ----------------------------------------------------------------
P = MAIN
BLOCKS_PER_DAY = 86_400 // P["spacing"]
BLOCKS_PER_YEAR = 31_557_600 // P["spacing"]  # a year of 365.25 days


def subsidy(h):
    """[SUBSIDY-1] on main."""
    if 1 <= h <= P["launch_free_blocks"]:
        return 0
    n = h // P["halving_interval"]
    return 0 if n >= 64 else P["initial_subsidy"] >> n


def issued_through(h):
    """Units issued by blocks 0..h (height 0, the genesis block, issues nothing: [GEN-1])."""
    if h < 1:
        return 0
    total, n, hi = 0, 0, P["halving_interval"]
    while n < 64 and n * hi <= h:
        first, last = max(1, n * hi), min(h, (n + 1) * hi - 1)
        total += (last - first + 1) * (P["initial_subsidy"] >> n)
        n += 1
    free = min(h, P["launch_free_blocks"])
    return total - free * P["initial_subsidy"]


def ratio_x10000(num, den):
    """num / den × 10,000, rounded half up: a percentage to two decimals, as an integer."""
    return (2 * num * 10_000 + den) // (2 * den)


def tenths(num, den):
    """num / den to tenths, rounded half up, as an integer."""
    return (2 * num * 10 + den) // (2 * den)


def eras():
    out, hi = [], P["halving_interval"]
    for n in range(64):
        s = P["initial_subsidy"] >> n
        if s == 0:
            break
        first, last = (1 if n == 0 else n * hi), (n + 1) * hi - 1
        cum = issued_through(last)
        out.append({
            "era": n,
            "first_height": first,
            "last_height": last,
            "subsidy": s,
            "issued": cum - issued_through(first - 1),
            "cumulative": cum,
            "share_x10000": ratio_x10000(cum, TOTAL_SUPPLY),
            "start_year_x10": tenths(first, BLOCKS_PER_YEAR),
            "end_year_x10": tenths(last + 1, BLOCKS_PER_YEAR),
        })
    return out


def years():
    out = []
    for y in YEARS:
        first, last = (y - 1) * BLOCKS_PER_YEAR + 1, y * BLOCKS_PER_YEAR
        before, cum = issued_through(first - 1), issued_through(last)
        per_block = subsidy(max(first, P["launch_free_blocks"] + 1))
        out.append({
            "year": y,
            "first_height": first,
            "last_height": last,
            "issued": cum - before,
            "cumulative": cum,
            "share_x10000": ratio_x10000(cum, TOTAL_SUPPLY),
            "subsidy_per_block": per_block,
            "subsidy_per_day": per_block * BLOCKS_PER_DAY,
            "growth_x10000": ratio_x10000(cum - before, before) if before else None,
        })
    return out


# ---- A payment's weight and fee (SPEC encoding) ---------------------------------------------------
def compact_size_len(n):
    return 1 if n < 0xFD else 3 if n <= 0xFFFF else 5 if n <= 0xFFFF_FFFF else 9


P2PQH_OUT_BYTES = TXOUT_VALUE_BYTES + LOCK_VERSION_BYTES + compact_size_len(P2PQH_PROGRAM_BYTES) + P2PQH_PROGRAM_BYTES


def coinbase_weight(extra_len):
    """The node's coinbase (mining.rs coinbase()): one input, one P2PQH output, and one witness item of
    `extra_len` bytes ([TX-6]: at most MAX_COINBASE_DATA_LEN)."""
    base = TX_VERSION_BYTES + compact_size_len(1) + TXIN_BYTES + compact_size_len(1) + P2PQH_OUT_BYTES + TX_LOCK_TIME_BYTES
    return 4 * base + compact_size_len(1) + compact_size_len(extra_len) + extra_len


COINBASE_WEIGHT = coinbase_weight(COINBASE_EXTRA_BYTES)


def p2pqh_payment(inputs=1, outputs=2):
    """Weight of a payment spending `inputs` P2PQH outputs to `outputs` P2PQH outputs ([TX-2])."""
    out_bytes = P2PQH_OUT_BYTES
    base = (TX_VERSION_BYTES + compact_size_len(inputs) + inputs * TXIN_BYTES + compact_size_len(outputs)
            + outputs * out_bytes + TX_LOCK_TIME_BYTES)
    one_witness = (compact_size_len(2) + compact_size_len(MLDSA_PK_BYTES) + MLDSA_PK_BYTES
                   + compact_size_len(MLDSA_SIG_BYTES) + MLDSA_SIG_BYTES)
    weight = 4 * base + inputs * one_witness
    return {"base_bytes": base, "witness_bytes": inputs * one_witness, "weight": weight, "vsize": -(-weight // 4)}


def payment():
    pay = p2pqh_payment()
    m = MEASURED_BLOCK
    overhead = 4 * (HEADER_BYTES + compact_size_len(m["payments"] + 1))
    return {
        **pay,
        # ADR 0011's measured block, less its payments at this weight and the header: the coinbase.
        "measured_block_rest": m["weight"] - m["payments"] * pay["weight"] - overhead,
    }


def capacity():
    """Payments per full block, two ways.

    - Blocks the reference node builds (`payments_per_block`, used for every figure derived from capacity):
      mining.rs template() fills at most max_block_weight - COINBASE_WEIGHT_RESERVE with transactions other
      than the coinbase, so floor(that / weight) payments.
    - The consensus ceiling (`consensus_payments_per_block`): the block's weight less the header, the
      transaction count and a coinbase of COINBASE_WEIGHT (an assumption). `consensus_max_coinbase` is the
      heaviest coinbase with which that many still fit."""
    w = p2pqh_payment()["weight"]
    limit = P["max_block_weight"]
    n = limit // w
    while n > 0 and 4 * (HEADER_BYTES + compact_size_len(n + 1)) + COINBASE_WEIGHT + n * w > limit:
        n -= 1
    overhead = 4 * (HEADER_BYTES + compact_size_len(n + 1))
    budget = limit - NODE_COINBASE_WEIGHT_RESERVE
    node = budget // w
    return {
        "payments_per_block": node,
        "node_reserve": NODE_COINBASE_WEIGHT_RESERVE,
        "node_budget": budget,
        "node_unused": budget - node * w,
        "consensus_payments_per_block": n,
        "upper_bound": limit // w,
        "overhead": overhead,
        "coinbase_weight": COINBASE_WEIGHT,
        "coinbase_weight_max": coinbase_weight(MAX_COINBASE_DATA_LEN),
        "consensus_max_coinbase": limit - overhead - n * w,
        "payments_per_day": node * BLOCKS_PER_DAY,
        "payments_per_hour": node * (3_600 // P["spacing"]),
        "payments_per_second": node / P["spacing"],
        "consensus_payments_per_day": n * BLOCKS_PER_DAY,
    }


def fees():
    vsize, n = p2pqh_payment()["vsize"], capacity()["payments_per_block"]
    return [
        {"rate": r, "fee": r * vsize, "full_block_fees": r * vsize * n,
         "full_block_fees_per_day": r * vsize * n * BLOCKS_PER_DAY}
        for r in FEE_RATES
    ]


def fee_parity():
    """For each of the first eras: the fee rate (units/vB, rounded up) at which full blocks of 1-input,
    2-output payments would pay as much in fees as the subsidy."""
    per_block = p2pqh_payment()["vsize"] * capacity()["payments_per_block"]
    return [{"era": e["era"], "subsidy": e["subsidy"], "rate": -(-e["subsidy"] // per_block)} for e in eras()[:8]]


# ---- Catch-up probabilities (floating point, so approximate) --------------------------------------
def _sum_tail(log_first, step, start, floor_sum):
    """Σ exp(log term) from `start` on, where log term(k+1) = log term(k) + step(k); stops when terms no
    longer matter (they decrease beyond the mode, which is below `start` here)."""
    total, lt, k = 0.0, log_first, start
    for _ in range(1_000_000):
        t = math.exp(lt)
        total += t
        if t <= (floor_sum + total) * 1e-18:
            break
        lt += step(k)
        k += 1
    return total


def poisson(q, z):
    """The Poisson estimate: the attacker's progress while the recipient waits for z blocks is taken as
    Poisson with mean z·q/p, then the attacker catches up from what remains with probability
    (q/p)^deficit. Summed as positive terms, so small results stay accurate."""
    p = 1.0 - q
    if q >= p:
        return 1.0
    if z == 0:
        return 1.0
    lam, lr = z * q / p, math.log(q / p)
    total, lp = 0.0, -lam  # log Poisson(0)
    for k in range(z + 1):
        total += math.exp(lp + (z - k) * lr)
        lp += math.log(lam / (k + 1))
    return total + _sum_tail(lp, lambda k: math.log(lam / (k + 1)), z + 1, total)


def rosenfeld(q, z):
    """Rosenfeld (2014): the attacker's blocks m while the honest chain makes z follow the negative
    binomial C(m+z−1, m) p^z q^m; from z−m behind it catches up with probability (q/p)^(z−m), and it
    has won if m > z. Summed as positive terms, so small results stay accurate."""
    p = 1.0 - q
    if q >= p:
        return 1.0
    if z == 0:
        return 1.0
    lq, lpp = math.log(q), math.log(p)
    total, lc = 0.0, 0.0  # log C(m+z−1, m), starting at m = 0
    for m in range(z + 1):
        total += math.exp(lc + m * lpp + z * lq)
        lc += math.log((m + z) / (m + 1))
    first = lc + z * lpp + (z + 1) * lq
    return total + _sum_tail(first, lambda m: math.log((m + z) / (m + 1)) + lq, z + 1, total)


def rosenfeld_exact(q, z):
    """The same, in exact rational arithmetic (Rosenfeld's closed form): the check of the above."""
    q = Fraction(q)
    p = 1 - q
    if q >= p:
        return Fraction(1)
    return 1 - sum(math.comb(m + z - 1, m) * (p**z * q**m - p**m * q**z) for m in range(z + 1))


def wait_for(prob, q, threshold):
    """The fewest blocks z for which prob(q, z) < threshold (prob falls as z grows when q < 1/2)."""
    t = float(threshold)
    hi = 1
    while prob(q, hi) >= t:
        hi *= 2
    lo = hi // 2  # prob(lo) ≥ t, or lo = 0
    while hi - lo > 1:
        mid = (lo + hi) // 2
        if prob(q, mid) < t:
            hi = mid
        else:
            lo = mid
    return hi


CROSSOVER_SEARCH = 600  # blocks, beyond the longest wait in the tables: how far the two are compared


def poisson_higher_through(q):
    """The longest wait z (blocks) for which the Poisson estimate exceeds Rosenfeld's; beyond it, up to
    CROSSOVER_SEARCH, the Poisson estimate is lower. Stops if the cells where it is higher are not 1..z."""
    higher = [z for z in range(1, CROSSOVER_SEARCH + 1) if poisson(q, z) > rosenfeld(q, z)]
    if higher != list(range(1, len(higher) + 1)):
        raise SystemExit(f"economics.py: the Poisson estimate exceeds Rosenfeld's at q = {q} for waits {higher[:10]}..., "
                         "not only up to a crossover")
    return len(higher)


def catch_up():
    qs = [x / 100 for x in Q_PERCENT]
    return {
        "q_percent": Q_PERCENT,
        "z": Z_BLOCKS,
        "minutes": [z * P["spacing"] / 60 for z in Z_BLOCKS],
        "rosenfeld": [[rosenfeld(q, z) for z in Z_BLOCKS] for q in qs],
        "poisson": [[poisson(q, z) for z in Z_BLOCKS] for q in qs],
        "wait": [
            {
                "q_percent": qp,
                "poisson_1e3": wait_for(poisson, qp / 100, THRESHOLDS[0]),
                "rosenfeld_1e3": wait_for(rosenfeld, qp / 100, THRESHOLDS[0]),
                "rosenfeld_1e6": wait_for(rosenfeld, qp / 100, THRESHOLDS[1]),
            }
            for qp in Q_PERCENT
        ],
        "poisson_higher_through": [poisson_higher_through(q) for q in qs],
    }


# ---- The work behind a confirmation ---------------------------------------------------------------
def target_from_compact(bits):
    exp, mant = bits >> 24, bits & 0x007F_FFFF
    return mant >> (8 * (3 - exp)) if exp <= 3 else mant << (8 * (exp - 3))


def block_work(target):
    """[CHAIN-1]: the expected number of hashes to find a block at `target`."""
    return (1 << 256) // (target + 1)


def work():
    genesis = block_work(target_from_compact(P["pow_limit_bits"]))
    rows = [{"label": "genesis", "network_rate": None, "hashes_per_block": genesis}]
    rows += [{"label": "assumed", "network_rate": h, "hashes_per_block": h * P["spacing"]} for h in NETWORK_RATES]
    for r in rows:
        r["hashes"] = [z * r["hashes_per_block"] for z in WORK_Z]
        r["cpu_thread_hours"] = [z * r["hashes_per_block"] / CPU_THREAD_HASHES_PER_S / 3_600 for z in WORK_Z]
    return {
        "z": WORK_Z,
        "genesis_bits": P["pow_limit_bits"],
        "cpu_thread_rate": CPU_THREAD_HASHES_PER_S,
        "rows": rows,
        "attacker_hours": [
            {"multiple": k, "hours": [z * P["spacing"] / k / 3_600 for z in WORK_Z]} for k in ATTACKER_MULTIPLES
        ],
    }


# ---- Self-checks ----------------------------------------------------------------------------------
# The published table of the Poisson estimate, seven decimals.
POISSON_PUBLISHED = {
    0.1: {1: 0.2045873, 2: 0.0509779, 3: 0.0131722, 4: 0.0034552, 5: 0.0009137, 6: 0.0002428, 7: 0.0000647,
          8: 0.0000173, 9: 0.0000046, 10: 0.0000012},
    0.3: {5: 0.1773523, 10: 0.0416605, 15: 0.0101008, 20: 0.0024804, 25: 0.0006132, 30: 0.0001522,
          35: 0.0000379, 40: 0.0000095, 45: 0.0000024, 50: 0.0000006},
}
# The published waits for which the Poisson estimate falls below 0.1 %.
POISSON_PUBLISHED_WAIT = {10: 5, 15: 8, 20: 11, 25: 15, 30: 24, 35: 41, 40: 89, 45: 340}


def self_check():
    bad = []
    for q, row in POISSON_PUBLISHED.items():
        for z, want in row.items():
            if round(poisson(q, z), 7) != want:
                bad.append(f"poisson({q}, {z}) = {poisson(q, z):.7f}, the published table says {want}")
    for qp, z in POISSON_PUBLISHED_WAIT.items():
        if wait_for(poisson, qp / 100, THRESHOLDS[0]) != z:
            bad.append(f"poisson wait for q = {qp} %: {wait_for(poisson, qp / 100, THRESHOLDS[0])}, published {z}")
    for qp in Q_PERCENT:
        q = Fraction(qp, 100)
        if rosenfeld(qp / 100, 1) - 2 * qp / 100 > 1e-15:
            bad.append(f"rosenfeld({qp} %, 1) is not 2q")
        for z in Z_BLOCKS:
            exact = float(rosenfeld_exact(q, z))
            if abs(rosenfeld(qp / 100, z) - exact) > 1e-9 * exact:
                bad.append(f"rosenfeld({qp} %, {z}): float {rosenfeld(qp / 100, z)!r}, exact {exact!r}")
    if sum(e["issued"] for e in eras()) != TOTAL_SUPPLY or issued_through(10**10) != TOTAL_SUPPLY:
        bad.append("the eras do not sum to the total supply")
    # The measured block was mined by Node::generate, whose coinbase carries GENERATE_EXTRA_BYTES: what is
    # left after its payments and header must be exactly that coinbase. Any coinbase the node builds weighs
    # coinbase_weight(0)..coinbase_weight(MAX_COINBASE_DATA_LEN).
    rest = payment()["measured_block_rest"]
    if rest != coinbase_weight(GENERATE_EXTRA_BYTES):
        bad.append(f"ADR 0011's measured block less its payments and header is {rest} WU, not the "
                   f"{coinbase_weight(GENERATE_EXTRA_BYTES)} WU coinbase Node::generate builds")
    if not coinbase_weight(0) <= rest <= coinbase_weight(MAX_COINBASE_DATA_LEN):
        bad.append(f"ADR 0011's measured block leaves {rest} WU, outside any coinbase's weight")
    if any(w["poisson_1e3"] >= w["rosenfeld_1e3"] for w in catch_up()["wait"]):
        bad.append("the Poisson wait is not shorter than Rosenfeld's for every q, as docs/ECONOMICS.md says")
    cap = capacity()
    if 4 * (HEADER_BYTES + compact_size_len(cap["payments_per_block"] + 1)) + cap["coinbase_weight_max"] \
            + cap["payments_per_block"] * p2pqh_payment()["weight"] > P["max_block_weight"]:
        bad.append("a block the node builds would exceed the weight limit")
    if bad:
        raise SystemExit("economics.py: self-check failed:\n  " + "\n  ".join(bad))


# ---- Output ---------------------------------------------------------------------------------------
def everything():
    return {
        "params": {**P, "coin": COIN, "total_supply": TOTAL_SUPPLY, "blocks_per_day": BLOCKS_PER_DAY,
                   "blocks_per_year": BLOCKS_PER_YEAR},
        "eras": eras(),
        "years": years(),
        "payment": payment(),
        "capacity": capacity(),
        "fees": fees(),
        "fee_parity": fee_parity(),
        "wallet_cap": {"rate": WALLET_DEFAULT_MAX_FEE_RATE,
                       "full_block_fees": WALLET_DEFAULT_MAX_FEE_RATE * p2pqh_payment()["vsize"]
                       * capacity()["payments_per_block"]},
        "catch_up": catch_up(),
        "work": work(),
    }


def _strings(x):
    """Exact integers as decimal strings (JSON numbers lose digits above 2^53); floats stay numbers."""
    if isinstance(x, bool) or x is None or isinstance(x, float) or isinstance(x, str):
        return x
    if isinstance(x, int):
        return str(x)
    if isinstance(x, dict):
        return {k: _strings(v) for k, v in x.items()}
    return [_strings(v) for v in x]


def ltr(units):
    whole, frac = divmod(units, COIN)
    f = f"{frac:08d}".rstrip("0")
    return f"{whole:,}" + (f".{f}" if f else "")


def pct(x10000):
    return f"{x10000 // 100}.{x10000 % 100:02d} %"


def prob(x):
    return f"{x:.2g}" if x >= 0.001 else f"{x:.1e}"


def table(title, head, rows):
    print(f"\n{title}")
    cols = [head] + [[str(c) for c in r] for r in rows]
    width = [max(len(r[i]) for r in cols) for i in range(len(head))]
    for i, r in enumerate(cols):
        print("  " + "  ".join(c.rjust(width[j]) for j, c in enumerate(r)))
        if i == 0:
            print("  " + "  ".join("-" * w for w in width))


def print_tables(d):
    par = d["params"]
    print(f"Lataris main: {par['spacing']} s blocks (ADR 0011, proposed), {ltr(par['initial_subsidy'])} LTR "
          f"halving every {par['halving_interval']:,} blocks, {par['launch_free_blocks']:,} free blocks, "
          f"at most {ltr(par['total_supply'])} LTR.")
    table("Issuance by era (exact; years at the target spacing)",
          ["era", "heights", "years", "subsidy LTR", "issued LTR", "cumulative"],
          [[e["era"], f"{e['first_height']:,}–{e['last_height']:,}",
            f"{e['start_year_x10'] / 10:.1f}–{e['end_year_x10'] / 10:.1f}", ltr(e["subsidy"]), ltr(e["issued"]),
            pct(e["share_x10000"])] for e in d["eras"]])
    table(f"Security budget from the subsidy, by year ({par['blocks_per_year']:,} blocks a year)",
          ["year", "LTR/block", "LTR/day", "issued in year", "issued so far", "of max", "growth"],
          [[y["year"], ltr(y["subsidy_per_block"]), ltr(y["subsidy_per_day"]), ltr(y["issued"]),
            ltr(y["cumulative"]), pct(y["share_x10000"]),
            "—" if y["growth_x10000"] is None else pct(y["growth_x10000"])] for y in d["years"]])
    pay, cap = d["payment"], d["capacity"]
    print(f"\nA 1-input, 2-output P2PQH payment: {pay['base_bytes']} base bytes + {pay['witness_bytes']:,} witness "
          f"bytes = {pay['weight']:,} WU, {pay['vsize']:,} vB (SPEC encoding). "
          f"ADR 0011's measured block less its payments and header: "
          f"{pay['measured_block_rest']} WU (its coinbase).")
    print(f"Capacity at {par['max_block_weight']:,} WU: {cap['payments_per_block']} payments in a block the node "
          f"builds ({cap['node_budget']:,} WU for transactions after its {cap['node_reserve']:,} WU coinbase reserve), "
          f"{cap['payments_per_second']:.2f} a second, {cap['payments_per_day']:,} a day. The consensus ceiling: "
          f"{cap['consensus_payments_per_block']} (header and count {cap['overhead']} WU, coinbase assumed "
          f"{cap['coinbase_weight']} WU; {cap['consensus_payments_per_block']} fit with any coinbase up to "
          f"{cap['consensus_max_coinbase']:,} WU).")
    table("Fee per payment at a fee rate (units/vB; 1 unit/vB is the minimum relay rate, [POL-1])",
          ["rate", "fee LTR", "full block LTR", "full blocks LTR/day"],
          [[f["rate"], ltr(f["fee"]), ltr(f["full_block_fees"]),
            ltr(f["full_block_fees_per_day"])] for f in d["fees"]])
    table("Fee rate at which full blocks' fees equal the subsidy",
          ["era", "subsidy LTR", "units/vB"],
          [[f["era"], ltr(f["subsidy"]), f"{f['rate']:,}"] for f in d["fee_parity"]])
    c = d["catch_up"]
    head = ["q"] + [f"z={z} ({m:g} min)" for z, m in zip(c["z"], c["minutes"])]
    table("Probability that an attacker with share q catches up from z blocks behind (Rosenfeld; approximate)",
          head, [[f"{qp} %"] + [prob(x) for x in row] for qp, row in zip(c["q_percent"], c["rosenfeld"])])
    table("The same, the Poisson estimate (approximate)",
          head, [[f"{qp} %"] + [prob(x) for x in row] for qp, row in zip(c["q_percent"], c["poisson"])])
    table("Blocks to wait for the probability to fall below a threshold (minutes at the target spacing)",
          ["q", "Poisson < 0.1 %", "Rosenfeld < 0.1 %", "Rosenfeld < 10^-6"],
          [[f"{w['q_percent']} %"] + [f"{w[k]:,} ({w[k] * par['spacing'] // 60:,} min)"
                                      for k in ("poisson_1e3", "rosenfeld_1e3", "rosenfeld_1e6")] for w in c["wait"]])
    w = d["work"]
    table(f"Work behind z blocks: z × hashes per block (inputs except the genesis row); hours of one "
          f"ltr-miner CPU thread at {w['cpu_thread_rate']:,} H/s (measured, fast mode, docs/MINING.md)",
          ["network"] + [f"z={z}" for z in w["z"]] + [f"thread-hours z={w['z'][-1]:,}"],
          [[("genesis bits " + hex(w["genesis_bits"])) if r["label"] == "genesis" else f"assumed {r['network_rate']:.0e} H/s"]
           + [f"{h:.3e}" for h in r["hashes"]] + [f"{r['cpu_thread_hours'][-1]:.3g}"] for r in w["rows"]])
    table("Hours for an attacker with k times the network's hash rate to redo z blocks (any difficulty)",
          ["k"] + [f"z={z}" for z in w["z"]],
          [[a["multiple"]] + [f"{h:.3g}" for h in a["hours"]] for a in w["attacker_hours"]])


# ---- docs/ECONOMICS.md: its tables and the figures in its prose ------------------------------------
DOC = "docs/ECONOMICS.md"


def _md(head, align, rows):
    lines = ["| " + " | ".join(head) + " |", "|" + "|".join(align) + "|"]
    return "\n".join(lines + ["| " + " | ".join(str(c) for c in r) + " |" for r in rows])


def _md_prob(x):
    """prob(), with the exponent written as the document writes it: 5.9e-4, not 5.9e-04."""
    s = prob(x)
    if "e" not in s:
        return s
    mant, exp = s.split("e")
    return f"{mant}e{int(exp)}"


def _minutes(blocks):
    m = blocks * P["spacing"] / 60
    return f"about {math.floor(m / 60 + 0.5):,} h" if m >= 120 else f"{m:,g} min"


def _tenths(x10):
    return f"{x10 // 10}.{x10 % 10}"


def _groups(pairs):
    """[(value, label)] → "1 block at q = 10 %, 15 % and 20 %, 2 at 25 % ...", grouping equal values."""
    out = []
    for v, label in pairs:
        if out and out[-1][0] == v:
            out[-1][1].append(label)
        else:
            out.append((v, [label]))
    def join(xs):
        return xs[0] if len(xs) == 1 else ", ".join(xs[:-1]) + " and " + xs[-1]
    parts = [f"{v:,}{' block' + ('' if v == 1 else 's') if i == 0 else ''} at {'q = ' if i == 0 else ''}{join(ls)}"
             for i, (v, ls) in enumerate(out)]
    return join(parts)


def poisson_higher_phrase(c):
    return _groups([(z, f"{qp} %") for qp, z in zip(c["q_percent"], c["poisson_higher_through"])])


def doc_tables(d):
    """docs/ECONOMICS.md's tables, as the document writes them."""
    era_rows = [[e["era"], f"{e['first_height']:,} – {e['last_height']:,}",
                 f"{_tenths(e['start_year_x10'])} – {_tenths(e['end_year_x10'])}", ltr(e["subsidy"]),
                 ltr(e["issued"]), pct(e["share_x10000"])] for e in d["eras"]]
    eras = era_rows[:10] + [["…"] * 6] + era_rows[-1:] if len(era_rows) > 11 else era_rows
    years = [[y["year"], ltr(y["subsidy_per_block"]), f"{ltr(y['subsidy_per_day'])}", ltr(y["issued"]),
              ltr(y["cumulative"]), pct(y["share_x10000"]),
              "—" if y["growth_x10000"] is None else pct(y["growth_x10000"])] for y in d["years"]]
    pay = d["payment"]
    out_bytes = f"{TXOUT_VALUE_BYTES} + {LOCK_VERSION_BYTES} + {compact_size_len(P2PQH_PROGRAM_BYTES)} + {P2PQH_PROGRAM_BYTES}"
    c, w = d["catch_up"], d["work"]
    prob_head = ["q"] + [f"z = {z:,} ({m:,g} min)" for z, m in zip(c["z"], c["minutes"])]
    prob_align = ["---"] + ["---:"] * len(c["z"])
    last_z = w["z"][-1]
    return {
        "eras": _md(["Era", "Heights", "Years", "Subsidy per block (LTR)", "Issued in the era (LTR)",
                     "Issued by its end"], ["---"] * 3 + ["---:"] * 3, eras),
        "years": _md(["Year", "Subsidy per block (LTR)", "Per day (LTR)", "Issued in the year (LTR)",
                      "Issued by its end (LTR)", "Share of the maximum", "Growth of the supply"],
                     ["---"] + ["---:"] * 6, years),
        "fee_parity": _md(["Era", "Subsidy (LTR)", "Fee rate for full blocks to match it (units/vB)"],
                          ["---", "---:", "---:"],
                          [[f["era"], ltr(f["subsidy"]), f"{f['rate']:,}"] for f in d["fee_parity"]]),
        "payment": _md(["Part", "Bytes"], ["---", "---:"], [
            [f"version ({TX_VERSION_BYTES}), input count (1), one input ({TXIN_BYTES}), output count (1), two "
             f"outputs of {out_bytes}, lock time ({TX_LOCK_TIME_BYTES})", f"{pay['base_bytes']:,} base"],
            [f"witness: item count (1), public key {compact_size_len(MLDSA_PK_BYTES)} + {MLDSA_PK_BYTES:,}, "
             f"signature {compact_size_len(MLDSA_SIG_BYTES)} + {MLDSA_SIG_BYTES:,}", f"{pay['witness_bytes']:,} witness"],
            [f"**weight** `4 × {pay['base_bytes']} + {pay['witness_bytes']:,}`", f"**{pay['weight']:,} WU**"],
            ["virtual size `ceil(weight / 4)`", f"**{pay['vsize']:,} vB**"],
        ]),
        "fees": _md(["Fee rate (units/vB)", "Fee per payment (LTR)", "Fees of a full block (LTR)",
                     "Full blocks for a day (LTR)"], ["---"] + ["---:"] * 3,
                    [[f["rate"], ltr(f["fee"]), ltr(f["full_block_fees"]),
                      ltr(f["full_block_fees_per_day"])] for f in d["fees"]]),
        "rosenfeld": _md(prob_head, prob_align, [[f"{qp} %"] + [_md_prob(x) for x in row]
                                                 for qp, row in zip(c["q_percent"], c["rosenfeld"])]),
        "poisson": _md(prob_head, prob_align, [[f"{qp} %"] + [_md_prob(x) for x in row]
                                               for qp, row in zip(c["q_percent"], c["poisson"])]),
        "wait": _md(["q", "Rosenfeld < 1/1,000", "Rosenfeld < 1/1,000,000", "Poisson < 1/1,000"],
                    ["---", "---:", "---:", "---:"],
                    [[f"{x['q_percent']} %"] + [f"{x[k]:,} ({_minutes(x[k])})"
                                               for k in ("rosenfeld_1e3", "rosenfeld_1e6", "poisson_1e3")]
                     for x in c["wait"]]),
        "work": _md(["Hashes per block"] + [f"z = {z:,}" for z in w["z"]] + [f"one CPU thread, z = {last_z:,}"],
                    ["---"] + ["---:"] * (len(w["z"]) + 1),
                    [[f"main's genesis difficulty, `{hex(w['genesis_bits'])}` (code)" if r["label"] == "genesis"
                      else f"input: network of {r['network_rate']:.0e} H/s"]
                     + [f"{h:.3e}" for h in r["hashes"]] + [f"{r['cpu_thread_hours'][-1]:.3g} h"] for r in w["rows"]]),
        "attacker": _md(["Attacker's hash rate"] + [f"z = {z:,}" for z in w["z"]], ["---"] + ["---:"] * len(w["z"]),
                        [[f"{a['multiple']} × the network's"] + [f"{h:.3g} h" for h in a["hours"]]
                         for a in w["attacker_hours"]]),
    }


def doc_figures(d):
    """Figures docs/ECONOMICS.md states in its prose, each as the words around it (whitespace aside)."""
    par, pay, cap, c, w = d["params"], d["payment"], d["capacity"], d["catch_up"], d["work"]
    eras = d["eras"]
    free = par["launch_free_blocks"] * par["initial_subsidy"]
    return [
        f"`subsidy(h) = 0` for `1 ≤ h ≤ {par['launch_free_blocks']:,}`",
        f"(h / {par['halving_interval']:,})`",
        f"{par['total_supply']:,} units, {ltr(par['total_supply'])} LTR, can be issued",
        f"Years below count {par['blocks_per_year']:,} blocks",
        f"Era 0 issues {ltr(free)} LTR less than {eras[0]['last_height']:,} blocks of {ltr(eras[0]['subsidy'])} LTR",
        f"The script prints all {len(eras)} eras",
        f"it halves every {par['halving_interval']:,} blocks",
        f"*per day* is that times {par['blocks_per_day']:,} blocks",
        f"the wallet's default cap is {d['wallet_cap']['rate']} units/vB",
        f"at which a full block pays {ltr(d['wallet_cap']['full_block_fees'])} LTR in fees",
        f"({MEASURED_BLOCK['payments']} real payments of this shape, {MEASURED_BLOCK['weight']:,} WU)",
        f"{MEASURED_BLOCK['payments']} × {pay['weight']:,} WU plus the header and transaction count "
        f"(4 × ({HEADER_BYTES} + {compact_size_len(MEASURED_BLOCK['payments'] + 1)}) = "
        f"{4 * (HEADER_BYTES + compact_size_len(MEASURED_BLOCK['payments'] + 1))} WU) leaves exactly "
        f"{pay['measured_block_rest']} WU",
        f"A one-output coinbase weighs {coinbase_weight(0)} WU plus its extra data",
        f"`Node::generate`, which mined that block, puts {GENERATE_EXTRA_BYTES} bytes there",
        f"is `rate × {pay['vsize']:,}` units",
        f"({MLDSA_PK_BYTES + MLDSA_SIG_BYTES:,} bytes)",
        f"Per hour of full blocks: {cap['payments_per_block']} × {3_600 // par['spacing']} = "
        f"{cap['payments_per_hour']:,} payments.",
        f"costs {4 * TXIN_BYTES + pay['witness_bytes']:,} WU per input (4 × {TXIN_BYTES} + {pay['witness_bytes']:,}",
        f"At {par['max_block_weight']:,} WU a block",
        f"**{cap['payments_per_block']} payments a block** as `latarisd` builds it",
        f"`COINBASE_WEIGHT_RESERVE` = {cap['node_reserve']:,} WU",
        f"so its transactions fill at most {cap['node_budget']:,} WU: "
        f"`floor({cap['node_budget']:,} / {pay['weight']:,})` = {cap['payments_per_block']}, "
        f"with {cap['node_unused']} WU unused",
        f"about **{cap['payments_per_second']:.2f} payments a second**, {cap['payments_per_day']:,} a day",
        f"**{cap['consensus_payments_per_block']} payments** is the consensus ceiling",
        f"The header and transaction count take {cap['overhead']} WU",
        f"the measured block's was {cap['coinbase_weight']} WU",
        f"{cap['consensus_payments_per_block']} fit with any coinbase of up to {cap['consensus_max_coinbase']:,} WU",
        f"`floor({par['max_block_weight']:,} / {pay['weight']:,})`",
        f"the node's one-output coinbase is at most {cap['coinbase_weight_max']} WU",
        f"({cap['consensus_payments_per_day']:,} a day)",
        f"(`{hex(w['genesis_bits'])}`, {w['rows'][0]['hashes_per_block']:,} hashes a block)",
        f"it is the higher of the two for waits of up to {poisson_higher_phrase(c)}, and lower for every longer "
        f"wait (the script compares up to {CROSSOVER_SEARCH} blocks)",
        f"That is {cap['consensus_payments_per_block'] - cap['payments_per_block']} payment a block more",
        f"Minutes assume blocks on schedule at {par['spacing']} s.",
        f"At a steady network hash rate `H`, a block's work is about `H × {par['spacing']} s`",
        f"`z × {par['spacing']} s / k`",
        f"**{w['cpu_thread_rate']:,} H/s, measured**",
    ]


def check_doc(d):
    """Stop unless docs/ECONOMICS.md shows every table as doc_tables() writes it and every figure of
    doc_figures(), so the document cannot keep figures the script no longer computes."""
    text = _read(DOC)
    flat = " ".join(text.split())
    missing = [f"table {name}" for name, t in doc_tables(d).items() if t not in text]
    missing += [f"figure: {f}" for f in doc_figures(d) if " ".join(f.split()) not in flat]
    if missing:
        raise SystemExit(f"economics.py: {DOC} does not match the computed figures "
                         "(--markdown prints the tables):\n  " + "\n  ".join(missing))


def main(argv):
    check_repository()
    self_check()
    d = everything()
    if "--json" in argv:
        json.dump(_strings(d), sys.stdout, indent=1)
        print()
    elif "--markdown" in argv:
        for name, t in doc_tables(d).items():
            print(f"<!-- {name} -->\n{t}\n")
    elif "--check-doc" in argv:
        check_doc(d)
        print(f"{DOC}: every table and figure matches.")
    else:
        print_tables(d)


if __name__ == "__main__":
    main(sys.argv[1:])
