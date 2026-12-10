"""Launch windfall simulation for ADR 0013: how many cheap coins a large miner collects before the
difficulty finds the network's real hash rate.

Uses the independent Python reference of SPEC [DIFF-1] (scripts/vectors/consensus_ref.py). Blocks are
found at random (exponential intervals) by miners whose hash rate changes in steps. A miner's *excess*
is what its blocks paid above their worth at the difficulty of the whole network's real hash rate,
summed and shown as a share of all coins. Run with: python3 -I scripts/launch_sim.py
"""
import importlib.util
import pathlib
import random

HERE = pathlib.Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("consensus_ref", HERE / "vectors" / "consensus_ref.py")
cref = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(cref)

COIN = 10 ** 8
SUPPLY = 21_000_000 * COIN
T = 60
POW_LIMIT = cref.target_from_compact(0x1E00FFFF)
GENESIS = cref.target_from_compact(0x1E00FFFF)
TH, EH = 10 ** 12, 10 ** 18


def work(target):
    return (1 << 256) // (target + 1)


def run(free, launch_half_life, launch_until, half_life, miners, blocks, seed=1):
    """miners: [(start time in s, name, hashes per second)]. Returns ({name: excess units}, days)."""
    rnd = random.Random(seed)
    times, targets = [0], [GENESIS]
    now = 0.0
    excess = {}
    for h in range(1, blocks + 1):
        parent = h - 1
        if parent == 0:
            target = GENESIS
        elif launch_until == 0 or parent < launch_until:
            target = cref.asert(GENESIS, POW_LIMIT, times[1], T, launch_half_life, parent, times[parent])
        else:
            target = cref.asert(targets[launch_until], POW_LIMIT, times[launch_until], T, half_life, parent,
                                times[parent], launch_until)
        target = cref.target_from_compact(cref.compact_from_target(target))
        active = [(name, rate) for start, name, rate in miners if start <= now]
        total = sum(rate for _, rate in active)
        now += rnd.expovariate(1.0) * work(target) / total
        times.append(int(now))
        targets.append(target)
        pick = rnd.random() * total
        for name, rate in active:
            pick -= rate
            if pick <= 0:
                break
        pay = 0 if h <= free else 5 * COIN
        fair = min(1.0, work(target) / (total * T))
        excess[name] = excess.get(name, 0) + pay * (1 - fair)
    return excess, now / 86_400


RULES = {
    "before ADR 0013 (two-day half-life from block 1)": (0, 172_800, 0),
    "free 4,320 blocks, one-hour half-life until 4,320": (4_320, 3_600, 4_320),
    "ADR 0013: free 4,320, one-hour half-life until 43,200": (4_320, 3_600, 43_200),
}
MINERS = {
    "200 TH/s from genesis": [(0, "big", 200 * TH), (0, "others", 10 * TH)],
    "1 EH/s from genesis": [(0, "big", EH), (0, "others", 10 * TH)],
    "1 EH/s joins on day 3": [(0, "others", 10 * TH), (3 * 86_400, "big", EH)],
    "1 EH/s joins on day 10": [(0, "others", 10 * TH), (10 * 86_400, "big", EH)],
}


def main():
    for rule, (free, launch_l, until) in RULES.items():
        print(rule)
        for case, miners in MINERS.items():
            excess, days = run(free, launch_l, until, 172_800, miners, 60_000)
            print(f"  {case:24s} excess {100 * excess.get('big', 0) / SUPPLY:.3f} % of all coins"
                  f"  ({days:.1f} days simulated)")


if __name__ == "__main__":
    main()
