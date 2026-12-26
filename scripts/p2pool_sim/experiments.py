"""The Stage 0 experiments of docs/design/p2pool.md. Each writes results/<name>.md and results/<name>.json.

  python3 -I scripts/p2pool_sim/experiments.py <name> [--runs N] [--seed S]
  names: latency, kwindow, selfish, stubborn, forkrule, grinding, parentgrind, withholding, asert,
         forkstart, pause, ceiling, all

Every number is from a model, not from a network: see the README for what the model leaves out.
"""
import argparse
import importlib.util
import json
import math
import pathlib
import random
import time
from bisect import bisect_left, bisect_right
from collections import deque
from itertools import combinations

HERE = pathlib.Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("p2pool_sim", HERE / "sim.py")
sim = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(sim)

RESULTS = HERE / "results"
V = sim.SUBSIDY
DAY = 86_400.0


def run_seed(base, *parts):
    """A run's seed from the experiment's base seed and the run's coordinates (deterministic)."""
    return sim.lottery_seed((base,) + parts) & ((1 << 63) - 1)


def fmt_ci(m, h, digits=3):
    if math.isnan(h):
        return f"{m:.{digits}f}"
    return f"{m:.{digits}f} ± {h:.{digits}f}"


def table(headers, rows):
    out = ["| " + " | ".join(headers) + " |", "|" + "|".join("---" for _ in headers) + "|"]
    for r in rows:
        out.append("| " + " | ".join(str(x) for x in r) + " |")
    return "\n".join(out)


def write(name, md, data):
    RESULTS.mkdir(exist_ok=True)
    (RESULTS / f"{name}.md").write_text(md + "\n")
    (RESULTS / f"{name}.json").write_text(json.dumps(data, indent=1, sort_keys=True) + "\n")
    print(md)


# ============================================================================================ latency

def by_kind(specs, st):
    agg = {}
    for i, d in st.items():
        a = agg.setdefault(specs[i].kind, dict(found=0, main=0, uncle=0, lost=0, fwork=0, cwork=0))
        for k in d:
            a[k] += d[k]
    return agg


def exp_latency(runs, seed):
    """Uncle and orphan rates by share interval and latency; credited work against found work per class."""
    t0 = time.time()
    rows, data = [], []
    for pop in ("today", "nobig"):
        for scale in (1.0, 3.0):
            for spacing in (5, 10, 20, 30):
                per = {}
                tot = dict(orph=[], lost=[], over=[])
                for r in range(runs):
                    s = run_seed(seed, "latency", pop, scale, spacing, r)
                    rng = random.Random(s)
                    specs = sim.population(pop, rng)
                    p = sim.Params(spacing=spacing)
                    e = sim.Engine(p, specs, s, net=sim.Net(scale=scale), warm=3_600.0, end=3_600.0 + DAY).run()
                    st, _ = e.chain_stats()
                    agg = by_kind(specs, st)
                    tf = sum(a["fwork"] for a in agg.values())
                    tc = sum(a["cwork"] for a in agg.values())
                    nf = sum(a["found"] for a in agg.values())
                    tot["orph"].append(sum(a["uncle"] + a["lost"] for a in agg.values()) / nf)
                    tot["lost"].append(sum(a["lost"] for a in agg.values()) / nf)
                    tot["over"].append(e.uncle_overflow / nf)
                    for k, a in agg.items():
                        d = per.setdefault(k, dict(orph=[], lost=[], eff=[]))
                        d["orph"].append((a["uncle"] + a["lost"]) / max(1, a["found"]))
                        d["lost"].append(a["lost"] / max(1, a["found"]))
                        d["eff"].append((a["cwork"] / tc) / (a["fwork"] / tf))
                cell = dict(pop=pop, latency_scale=scale, spacing=spacing, runs=runs,
                            orphan=sim.mean_ci(tot["orph"]), lost=sim.mean_ci(tot["lost"]),
                            uncle_overflow=sim.mean_ci(tot["over"]),
                            classes={k: {m: sim.mean_ci(v) for m, v in d.items()} for k, d in per.items()})
                data.append(cell)
                effs = " · ".join(f"{k} {fmt_ci(*cell['classes'][k]['eff'])}" for k in sorted(per))
                orphs = " · ".join(f"{k} {100 * cell['classes'][k]['orph'][0]:.1f} %" for k in sorted(per))
                rows.append([pop, f"×{scale:g}", f"{spacing} s",
                             f"{100 * cell['orphan'][0]:.2f} %", f"{100 * cell['lost'][0]:.3f} %",
                             f"{100 * cell['uncle_overflow'][0]:.3f} %", orphs, effs])
    md = ["## Latency: orphans, uncles and fairness by share interval",
          "",
          f"Engine, one simulated day after a one-hour start, {runs} runs per row, base seed {seed}. "
          "Populations: `today` = one miner with 85 % of the pool, 16 desktops (8 %), 4 slow links (2 %), "
          "19 phones (5 %); `nobig` = the same tail alone (65 / 15 / 20 %). Phones are given more hash rate in "
          "total than real phones have so that their shares are numerous enough to measure; a share's fate "
          "does not depend on its own miner's hash rate while that is small. Latency ×1: access delays "
          "(one way, medians) 10 ms big, 40 ms desktop, 500 ms slow, 200 ms phone; core 50 ms + 2 relay hops "
          "of 15 ms; verification 1.6 ms big, 15 ms desktop, 100 ms phone; lognormal jitter. ×3 multiplies "
          "the access delays by three.",
          "",
          "Orphaned = not on the final best chain (named as an uncle or lost). Lost = orphaned and never "
          "named. Overflow = shares that had more eligible uncles than 4. Efficiency = a class's share of "
          "credited work (main-line work, 80 % of its uncled work, the 20 % bonuses for naming) divided by its "
          "share of the work it found: 1 is fair; it removes the luck of finding shares, so it measures what "
          "latency costs. ± is a 95 % interval over runs.",
          "",
          table(["population", "latency", "interval", "orphaned", "lost", "overflow", "orphaned by class",
                 "efficiency by class"], rows),
          "",
          f"({time.time() - t0:.0f} s)"]
    write("latency", "\n".join(md), data)


# ============================================================================================ linear model

def linear_population(name, rng):
    """(lock, rate, kind) for the linear model, and the chance that a share is a main block."""
    m = []

    def add(kind, n, rate):
        for _ in range(n):
            m.append([rng.getrandbits(64), rate, kind])

    if name in ("small", "alljoin"):
        add("desktop", 6, 1_800.0)
        add("laptop", 10, 600.0)
        add("phone", 100, 30.0)
        p_block = 0.15 / 6            # the pool finds 15 % of main's blocks
        if name == "alljoin":
            tail = sum(x[1] for x in m)
            add("big", 1, tail * 0.85 / 0.15)
            p_block = 1 / 6           # the pool is the whole network
    elif name == "flat400":
        add("equal", 400, 50.0)
        p_block = 1 / 6
    elif name == "flat128":
        add("equal", 128, 156.25)
        p_block = 1 / 6
    else:
        raise ValueError(name)
    return m, p_block


TRACKED = (("phone", 10, 30.0), ("laptop", 5, 600.0), ("desktop", 2, 1_800.0))


class Picker:
    def __init__(self, miners):
        self.miners = miners
        self.cum = []
        acc = 0.0
        for x in miners:
            acc += x[1]
            self.cum.append(acc)
        self.total = acc

    def pick(self, rng):
        return self.miners[min(len(self.miners) - 1, bisect_right(self.cum, rng.random() * self.total))]


def exp_kwindow(runs, seed):
    """K and the window: a small miner's variance and time to first payout, outputs per block, UTXO load."""
    t0 = time.time()
    Ks = (16, 32, 64, 128, 256)
    Ls = (2_160, 4_320)
    join = 1.0 * DAY
    data = {}
    for pop in ("small", "alljoin", "flat400", "flat128"):
        days = 8.0 if pop in ("small", "alljoin") else 1.5
        nruns = runs if pop in ("small", "alljoin") else 2
        acc = {(L, K): dict(outs=[], minout=[], blocks=0, tracked={}) for L in Ls for K in Ks}
        for r in range(nruns):
            s = run_seed(seed, "kwindow", pop, r)
            rng = random.Random(s)
            miners, p_block = linear_population(pop, rng)
            tracked = []
            if pop in ("small", "alljoin"):
                for kind, n, rate in TRACKED:
                    for _ in range(n):
                        tracked.append([rng.getrandbits(64), rate, "tracked-" + kind])
            picker = Picker(miners)
            joined = False
            wins = {L: (deque(), {}) for L in Ls}
            pays = {(L, K): {x[0]: [] for x in tracked} for L in Ls for K in Ks}
            pplns = {L: {x[0]: 0.0 for x in tracked} for L in Ls}
            fair = {x[0]: [] for x in tracked}
            t = 0.0
            h = 0
            end = days * DAY
            while True:
                t += rng.expovariate(1 / 10.0)
                if t >= end:
                    break
                if not joined and t >= join and tracked:
                    picker = Picker(miners + tracked)
                    joined = True
                m = picker.pick(rng)
                h += 1
                is_block = not (t < 0.5 * DAY or rng.random() >= p_block)
                if is_block:
                    # the block pays its parent's window (the windows before m is added) and m's own work
                    u = sim.lottery_seed((s, h))
                    if joined:
                        for x in tracked:
                            fair[x[0]].append((t, V * x[1] / picker.total))
                    for L, (dq, cnt) in wins.items():
                        if joined and t >= join + DAY:
                            Wl = len(dq) + 1
                            for x in tracked:
                                pplns[L][x[0]] += V * (cnt.get(x[0], 0) + (x[0] == m[0])) / Wl
                        for K in Ks:
                            out = sim.split_design(cnt, 1, m[0], V, K, u)
                            a = acc[(L, K)]
                            a["outs"].append(len(out))
                            a["minout"].append(min(out.values()))
                            a["blocks"] += 1
                            if joined:
                                pl = pays[(L, K)]
                                for x in tracked:
                                    v = out.get(x[0])
                                    if v:
                                        pl[x[0]].append((t, v))
                for L, (dq, cnt) in wins.items():
                    dq.append(m[0])
                    cnt[m[0]] = cnt.get(m[0], 0) + 1
                    if len(dq) > L:
                        old = dq.popleft()
                        c = cnt[old] - 1
                        if c:
                            cnt[old] = c
                        else:
                            del cnt[old]
            # per tracked miner: first payout, daily totals (days 1..6 after joining) against fair
            for (L, K), pl in pays.items():
                tr = acc[(L, K)]["tracked"]
                for x in tracked:
                    d = tr.setdefault(x[2], dict(first=[], ratio=[], exact=[], daily=[], zero_days=0, ndays=0,
                                                 outs_day=[]))
                    lst = pl[x[0]]
                    d["first"].append((lst[0][0] - join) / 3_600 if lst else float("inf"))
                    fl = fair[x[0]]
                    tot_pay = sum(v for _, v in lst if _ >= join + DAY)
                    tot_fair = sum(v for _, v in fl if _ >= join + DAY)
                    if tot_fair:
                        d["ratio"].append(tot_pay / tot_fair)
                    if pplns[L][x[0]]:
                        d["exact"].append(tot_pay / pplns[L][x[0]])
                    for dd in range(1, int(days - 1.0)):
                        lo, hi = join + dd * DAY, join + (dd + 1) * DAY
                        if hi > end:
                            break
                        pv = sum(v for tt, v in lst if lo <= tt < hi)
                        fv = sum(v for tt, v in fl if lo <= tt < hi)
                        if fv:
                            d["daily"].append(pv / fv)
                            d["ndays"] += 1
                            d["zero_days"] += pv == 0
                            d["outs_day"].append(sum(1 for tt, _ in lst if lo <= tt < hi))
        data[pop] = {f"L{L}_K{K}": a for (L, K), a in acc.items()}
        data[pop]["_meta"] = dict(runs=nruns, days=days, p_block=p_block)
    # tables
    md = ["## K and the window",
          "",
          f"Linear model (no forks), base seed {seed}. `small`: 6 desktops (1.8 kH/s), 10 laptops (0.6 kH/s), "
          "100 phones (30 H/s), about 20 kH/s, finding 15 % of main's blocks; `alljoin`: the same plus one "
          "miner with 85 % of the pool, which is the whole network. Tracked newcomers (10 phones at 30 H/s, "
          "5 laptops, 2 desktops) join after one day; their payouts are compared with their fair share of "
          "the same blocks. `flat400` / `flat128`: 400 or 128 equal miners, the pool finding every block "
          "(the worst case for outputs). Shares are 10 s apart on average, every share counts the same. A block "
          "pays its parent's window and its own share to its finder, with the pot in seed order (design §6.2–6.4).",
          "",
          "Paid/fair = payouts against the miner's hash-rate share of the same blocks (share luck included; ± "
          "over miners and runs). Paid/PPLNS = payouts against the exact PPLNS amounts of its window weight "
          "(tests the lottery's expectation). Daily sd = standard deviation of a day's payout divided by the "
          "fair daily amount, days 2–7 after joining. First payout = hours from joining to the first block "
          "that pays it (spendable 1,000 blocks later).",
          ""]
    summary = {}
    for pop in ("small", "alljoin"):
        meta = data[pop]["_meta"]
        md.append(f"### `{pop}` ({meta['runs']} runs of {meta['days']:g} days, a share is a main block with "
                  f"probability {meta['p_block']:.3f})")
        md.append("")
        rows = []
        for L in Ls:
            for K in Ks:
                a = data[pop][f"L{L}_K{K}"]
                outs = a["outs"]
                tr = a["tracked"]
                cells = []
                for kind in ("tracked-phone", "tracked-laptop"):
                    d = tr[kind]
                    sd = math.sqrt(sum((x - 1) ** 2 for x in d["daily"]) / max(1, len(d["daily"])))
                    first_h = sorted(d["first"])
                    med = first_h[len(first_h) // 2]
                    p90 = first_h[min(len(first_h) - 1, int(0.9 * len(first_h)))]
                    cells += [fmt_ci(*sim.mean_ci(d['ratio']), 3), fmt_ci(*sim.mean_ci(d['exact']), 3), f"{sd:.2f}",
                              f"{100 * d['zero_days'] / max(1, d['ndays']):.0f} %",
                              f"{med:.1f} / {p90:.1f} h" if p90 != float('inf') else f"{med:.1f} / >6 d",
                              f"{sum(d['outs_day']) / max(1, len(d['outs_day'])):.1f}"]
                summary[(pop, L, K)] = dict(mean_out=sum(outs) / len(outs), max_out=max(outs),
                                            min_amount=min(a["minout"]))
                rows.append([L, K, f"{sum(outs) / len(outs):.1f}", max(outs),
                             f"{min(a['minout']) / sim.UNIT:.5f}"] + cells)
        md.append(table(["window", "K", "outputs/block", "max", "smallest output (LTR)",
                         "phone: paid/fair", "phone: paid/PPLNS", "phone: daily sd", "phone: days with 0", "phone: first payout "
                         "median / p90", "phone: outputs/day", "laptop: paid/fair", "laptop: paid/PPLNS", "laptop: daily sd",
                         "laptop: days with 0", "laptop: first payout median / p90", "laptop: outputs/day"],
                        rows))
        md.append("")
    md.append("### Outputs and the block space to spend them, if the pool found every main block")
    md.append("")
    rows = []
    for pop in ("alljoin", "flat128", "flat400"):
        for K in Ks:
            a = data[pop][f"L4320_K{K}"]
            mo = sum(a["outs"]) / len(a["outs"])
            per_day = mo * 1_440
            rows.append([pop, K, f"{mo:.1f}", max(a["outs"]), f"{per_day:,.0f}",
                         f"{100 * mo * sim.P2PQH_SPEND_VB / sim.BLOCK_VB:.0f} %",
                         f"{100 * mo * sim.OUTPUT_WU / 800_000:.1f} %"])
    md.append(table(["population", "K", "outputs/block", "max", "new outputs/day", "block space to spend them",
                     "block space to create them"], rows))
    md.append("")
    md.append("Spending one P2PQH output takes about 1,357 vB of a block's 200,000 vB, so the share of block "
              "space needed to spend a block's payouts one by one is outputs × 1,357 / 200,000.")
    md.append("")
    md.append(f"({time.time() - t0:.0f} s)")
    for pop in data:
        for k, a in data[pop].items():
            if k.startswith("L"):
                a["outs_mean"] = sum(a["outs"]) / len(a["outs"])
                a["outs_max"] = max(a["outs"])
                a["min_amount"] = min(a["minout"])
                del a["outs"], a["minout"]
                for d in a["tracked"].values():
                    d["daily_n"] = len(d["daily"])
                    d["daily_sd"] = math.sqrt(sum((x - 1) ** 2 for x in d["daily"]) / max(1, len(d["daily"])))
                    del d["daily"]
                    d["first"] = [x if x != float("inf") else None for x in d["first"]]
    write("kwindow", "\n".join(md), data)


# ============================================================================================ selfish

def selfish_cells(variants, runs, seed):
    """Paired runs (attacker honest, attacker attacking) per variant and hash share."""
    rows, data = [], []
    for vname, kw, attack, pol, alphas in variants:
        for alpha in alphas:
            res = {"honest": [], "selfish": []}
            orph = {"honest": [], "selfish": []}
            lost = {"honest": [], "selfish": []}
            for strat in ("honest", "selfish"):
                for r in range(runs):
                    s = run_seed(seed, "selfish", vname, alpha, r)      # the same network for both strategies
                    rng = random.Random(s)
                    specs = sim.honest_for_attack(rng, alpha)
                    specs[0].strategy = attack if strat == "selfish" else "honest"
                    specs[0].uncle_policy = pol if strat == "selfish" else "all"
                    e = sim.Engine(sim.Params(**kw), specs, s, warm=43_200.0, end=43_200.0 + 2 * DAY).run()
                    share = e.rev[0] / e.rev_total
                    found = e.found_work[0] / sum(e.found_work)
                    res[strat].append(share / found)
                    st, _ = e.chain_stats()
                    hf = sum(st[i]["found"] for i in range(1, e.n))
                    orph[strat].append(sum(st[i]["uncle"] + st[i]["lost"] for i in range(1, e.n)) / hf)
                    lost[strat].append(sum(st[i]["lost"] for i in range(1, e.n)) / hf)
            cell = dict(variant=vname, alpha=alpha, runs=runs,
                        honest_ratio=sim.mean_ci(res["honest"]), selfish_ratio=sim.mean_ci(res["selfish"]),
                        gain=sim.mean_ci([b - a for a, b in zip(res["honest"], res["selfish"])]),
                        honest_orphaned_under_attack=sim.mean_ci(orph["selfish"]),
                        honest_lost_under_attack=sim.mean_ci(lost["selfish"]))
            data.append(cell)
            rows.append([vname, f"{alpha:.0%}", fmt_ci(*cell["honest_ratio"]), fmt_ci(*cell["selfish_ratio"]),
                         fmt_ci(*cell["gain"]), f"{100 * cell['honest_orphaned_under_attack'][0]:.1f} %",
                         f"{100 * cell['honest_lost_under_attack'][0]:.1f} %"])
    return rows, data


def exp_stubborn(runs, seed):
    """Stronger strategies than Eyal and Sirer's: the stubborn variants of Nayak et al., naming every uncle."""
    t0 = time.time()
    a3 = (0.3, 0.4, 0.5)
    variants = [("selfish (Eyal-Sirer), names every uncle", {}, "selfish", "all", a3),
                ("lead-stubborn, names every uncle", {}, "stubborn:L", "all", a3),
                ("equal-fork-stubborn, names every uncle", {}, "stubborn:F", "all", a3),
                ("trail-stubborn (1), names every uncle", {}, "stubborn:T1", "all", a3),
                ("lead + equal-fork-stubborn, names every uncle", {}, "stubborn:LF", "all", a3),
                ("lead + equal-fork + trail-stubborn (1), names every uncle", {}, "stubborn:LFT1", "all", a3),
                ("lead + equal-fork + trail-stubborn (2), names every uncle", {}, "stubborn:LFT2", "all", a3),
                ("lead + equal-fork-stubborn, names its own uncles", {}, "stubborn:LF", "own", a3),
                ("lead + equal-fork + trail-stubborn (3), names every uncle", {}, "stubborn:LFT3", "all",
                 (0.2, 0.25, 0.3, 0.4)),
                ("lead + equal-fork + trail-stubborn (2), names every uncle, smaller shares", {}, "stubborn:LFT2",
                 "all", (0.1, 0.2, 0.25)),
                ("equal-fork-stubborn, names every uncle, smaller shares", {}, "stubborn:F", "all", (0.2, 0.25)),
                ("lead + equal-fork + trail-stubborn (1), names every uncle, smaller shares", {}, "stubborn:LFT1",
                 "all", (0.2, 0.25)),
                ("depth 6; lead + equal-fork + trail-stubborn (2), names every uncle", dict(uncle_depth=6),
                 "stubborn:LFT2", "all", (0.25, 0.3, 0.4)),
                ("penalty 50 %; lead + equal-fork + trail-stubborn (2), names every uncle",
                 dict(penalty_num=1, penalty_den=2), "stubborn:LFT2", "all", (0.25, 0.3, 0.4))]
    rows, data = selfish_cells(variants, runs, seed)
    md = ["## Stubborn share mining",
          "",
          f"Engine, {runs} runs per row of two simulated days after a 12-hour start, base seed {seed}, the "
          "network, the pairing and the measures of `selfish`. Strategies (Nayak, Kumar, Miller and Shi, "
          "\"Stubborn Mining\", 2016), measured in cumulative work: lead-stubborn = when ahead and the public "
          "chain gains, publish only enough to tie, never to win outright; equal-fork-stubborn = a share found "
          "during a tie is kept private instead of published; trail-stubborn (n) = keep mining the own branch "
          "while at most n shares behind instead of giving up. Each block found is published on the main chain "
          "at once, its share kept private as the strategy says. A block pays its parent's window and its own "
          "work to its finder (design §6.2).",
          "",
          table(["strategy", "attacker's hash share", "ratio, honest", "ratio, attacking",
                 "gain (attacking − honest)", "honest shares orphaned", "honest shares lost"], rows),
          "",
          f"({time.time() - t0:.0f} s)"]
    write("stubborn", "\n".join(md), data)


def exp_forkrule(runs, seed):
    """How the fork choice counts uncles' work, against the strongest strategies found."""
    t0 = time.time()
    a3 = (0.2, 0.3, 0.4)
    rules = [("uncles' work in full", {}), ("uncles' work halved", dict(fork_uncle_den=2)),
             ("a fifth of uncles' work", dict(fork_uncle_den=5)), ("no uncles' work", dict(fork_uncles=False)),
             ("in full, each share counted once", dict(fork_once=True))]
    strategies = [("selfish (Eyal-Sirer)", "selfish"), ("equal-fork-stubborn", "stubborn:F"),
                  ("lead + equal-fork + trail-stubborn (2)", "stubborn:LFT2")]
    variants = [(f"{rname}; {sname}, names every uncle", kw, st, "all", a3)
                for rname, kw in rules for sname, st in strategies]
    rows, data = selfish_cells(variants, runs, seed)
    # what each rule costs honest miners on slow links: the harshest population of `latency`
    eff_rows = []
    for rname, kw in rules:
        effs = {"slow": [], "phone": []}
        orph = []
        for r in range(runs):
            s = run_seed(seed, "forkrule-latency", rname, r)
            rng = random.Random(s)
            specs = sim.population("nobig", rng)
            e = sim.Engine(sim.Params(**kw), specs, s, net=sim.Net(scale=3.0), warm=3_600.0, end=3_600.0 + DAY).run()
            st, _ = e.chain_stats()
            agg = by_kind(specs, st)
            tf = sum(a["fwork"] for a in agg.values())
            tc = sum(a["cwork"] for a in agg.values())
            orph.append(sum(a["uncle"] + a["lost"] for a in agg.values()) / sum(a["found"] for a in agg.values()))
            for k in effs:
                a = agg[k]
                effs[k].append((a["cwork"] / tc) / (a["fwork"] / tf))
        cell = dict(rule=rname, runs=runs, orphaned=sim.mean_ci(orph),
                    efficiency={k: sim.mean_ci(v) for k, v in effs.items()})
        data.append(cell)
        eff_rows.append([rname, f"{100 * cell['orphaned'][0]:.2f} %", fmt_ci(*cell["efficiency"]["phone"]),
                         fmt_ci(*cell["efficiency"]["slow"])])
    md = ["## The fork choice's count of uncles' work against stubborn share mining",
          "",
          f"Engine, {runs} runs per row of two simulated days after a 12-hour start, base seed {seed}, the network, "
          "pairing and measures of `selfish`; the strategies of `stubborn`, the attacker naming every uncle it "
          "can. Rules: a share's cumulative work adds its uncles' work in full (design §5.5 before the second pass), "
          "a half, a fifth or none of it; or in full but, when two branches are compared, an uncle that is the "
          "other branch's own share counts for that branch only.",
          "",
          table(["rule; strategy", "attacker's hash share", "ratio, honest", "ratio, attacking",
                 "gain (attacking − honest)", "honest shares orphaned", "honest shares lost"], rows),
          "",
          f"What each rule costs honest miners: `nobig` population, latency ×3, 10-second shares, one day after "
          f"a one-hour start, {runs} runs (efficiency as in `latency`).",
          "",
          table(["rule", "orphaned", "phones' efficiency", "slow links' efficiency"], eff_rows),
          "",
          f"({time.time() - t0:.0f} s)"]
    write("forkrule", "\n".join(md), data)


def exp_selfish(runs, seed):
    """Selfish share mining: the attacker's reward share against its share of the work found."""
    t0 = time.time()
    every = (0.1, 0.3, 0.4, 0.5, 0.7)
    variants = [("default (4 / 3 / 20 %)", {}, "selfish", "own", every),
                ("no uncles", dict(max_uncles=0), "selfish", "own", every),
                ("depth 6", dict(uncle_depth=6), "selfish", "own", (0.3, 0.4, 0.5)),
                ("penalty 50 %", dict(penalty_num=1, penalty_den=2), "selfish", "own", (0.3, 0.5)),
                ("attacker names every uncle", {}, "selfish", "all", (0.3, 0.4, 0.5)),
                ("depth 6, attacker names every uncle", dict(uncle_depth=6), "selfish", "all", (0.3, 0.4, 0.5)),
                ("fork choice without uncles' work", dict(fork_uncles=False), "selfish", "own", (0.3, 0.4, 0.5)),
                ("fork choice without uncles' work, attacker names every uncle", dict(fork_uncles=False), "selfish",
                 "all", (0.3, 0.4, 0.5)),
                ("honest, but names only its own uncles", {}, "honest", "own", (0.3, 0.5, 0.85))]
    rows, data = selfish_cells(variants, runs, seed)
    md = ["## Selfish share mining",
          "",
          f"Engine, {runs} runs per row of two simulated days after a 12-hour start, base seed {seed}; each "
          "run is repeated with the same seed and network, once with the attacker mining honestly and once "
          "selfishly, and the gain is the paired difference. Network: the attacker (all its hash rate in one "
          "node, 10 ms access) and 12 honest nodes (8 desktops, 2 slow links, 2 phones). Strategy: Eyal and "
          "Sirer's, measured in cumulative work: withhold own shares, publish all when the honest chain comes "
          "within one share, publish up to the honest chain's work when further ahead, give up when behind. "
          "A block pays its parent's window and its own work to its finder (design §6.2). "
          "The attacker publishes any main block at once but keeps its share private (nothing in the design "
          "prevents this) and names only its own shares as uncles unless the row says otherwise. The last "
          "rows are not selfish mining: the miner publishes every share at once but never names another "
          "miner's share as an uncle.",
          "",
          "Ratio = the attacker's expected reward share (work-weighted mean of its fraction of each share's "
          "window, all branches) divided by its share of the work found; 1 is fair. ± is a 95 % interval.",
          "",
          table(["rules", "attacker's hash share", "ratio, honest", "ratio, attacking", "gain (attacking − honest)",
                 "honest shares orphaned", "honest shares lost"], rows),
          "",
          f"({time.time() - t0:.0f} s)"]
    write("selfish", "\n".join(md), data)


# ============================================================================================ grinding

def exp_grinding(runs, seed):
    """The finder's choices (its lock, its uncles) against the lottery; the parent-fixed variant."""
    t0 = time.time()
    K, L = 128, 4_320
    w0 = 1_000
    levers = [("uncles, 0.05 eligible per share", 0.05, 0), ("uncles, 1 eligible per share", 1.0, 0),
              ("lock: 4 small locks", 0.0, 4), ("lock: 16 small locks", 0.0, 16),
              ("both: 16 small locks, 1 uncle", 1.0, 16)]
    rows, data = [], []
    for lname, lam, m in levers:
        gains, gains_pf, honest_pot = [], [], []
        for r in range(runs):
            s = run_seed(seed, "grinding", lname, r)
            rng = random.Random(s)
            tail, _ = linear_population("small", rng)
            tail_rate = sum(x[1] for x in tail)
            g_rate = tail_rate * 0.30 / 0.70            # the grinder: 30 % of the pool
            main_lock = rng.getrandbits(64)
            small_locks = [rng.getrandbits(64) for _ in range(m)]
            g_locks = [main_lock] + small_locks
            gset = set(g_locks)
            G = ["G", g_rate, "grinder"]
            picker = Picker(tail + [G])
            hpick = Picker(tail)
            dq = deque()
            cnt = {}
            gain = gain_pf = fair_g = 0.0
            hp_chosen = hp_base = 0
            t = 0.0
            h = 0
            end = 2.5 * DAY
            rr = 0                                       # round-robin target for the grinder's spare locks
            while True:
                t += rng.expovariate(1 / 10.0)
                if t >= end:
                    break
                h += 1
                f = picker.pick(rng)
                n = 0
                if lam:
                    n = min(3, sum(1 for _ in range(6) if rng.random() < lam / 6))
                cands = [hpick.pick(rng)[0] for _ in range(n)]
                measured = t >= 0.5 * DAY
                parent_cnt = cnt
                if f is G:
                    default_lock = main_lock
                    if small_locks and rng.random() < 0.01 / 0.30:
                        default_lock = small_locks[rr % len(small_locks)]   # 1 % of the pool to small locks
                        rr += 1
                    lock_choices = g_locks if small_locks else [main_lock]
                    subsets = [c for k in range(n + 1) for c in combinations(range(n), k)] if n else [()]
                    options = [(lk, sub) for lk in lock_choices for sub in subsets]
                    base_opt = (default_lock, tuple(range(n)))
                    chosen = base_opt
                    if measured:
                        u = sim.lottery_seed((s, h))
                        res = {}
                        for opt in options:
                            ws = contrib(parent_cnt, dq, L, opt[0], [cands[i] for i in opt[1]], w0)
                            out = sim.split(ws, opt[0], V, K, u)
                            res[opt] = (sum(out.get(l, 0) for l in gset), out, ws)
                        chosen = max(options, key=lambda o: (res[o][0], o == base_opt))
                        gain += res[chosen][0] - res[base_opt][0]
                        # honest pot locks: what they get in the chosen draw and in the default one
                        for opt, which in ((chosen, 0), (base_opt, 1)):
                            out, ws = res[opt][1], res[opt][2]
                            W = sum(ws.values())
                            v = sum(a for l, a in out.items() if l not in gset and ws[l] * K < W)
                            if which == 0:
                                hp_chosen += v
                            else:
                                hp_base += v
                        # the parent-fixed variant: the grinder's best against its default
                        pf = {}
                        for opt in options:
                            out = sim.split_parent_fixed(parent_cnt, w0, opt[0], V, K, u)
                            pf[opt] = sum(out.get(l, 0) for l in gset)
                        gain_pf += max(pf.values()) - pf[base_opt]
                    entry = entry_of(chosen[0], [cands[i] for i in chosen[1]], w0)
                else:
                    entry = entry_of(f[0], cands, w0)
                if measured:
                    gw = sum(cnt.get(l, 0) for l in gset)
                    W = sum(cnt.values())
                    if W:
                        fair_g += V * gw / W
                push(dq, cnt, entry, L)
            gains.append(gain / fair_g)
            gains_pf.append(gain_pf / fair_g)
            honest_pot.append(hp_chosen / hp_base if hp_base else float("nan"))
        cell = dict(lever=lname, runs=runs, gain=sim.mean_ci(gains), gain_parent_fixed=sim.mean_ci(gains_pf),
                    honest_pot_ratio=sim.mean_ci(honest_pot))
        data.append(cell)
        rows.append([lname, fmt_ci(*[100 * x for x in cell["gain"]], 2) + " %",
                     fmt_ci(*[100 * x for x in cell["gain_parent_fixed"]], 2) + " %",
                     fmt_ci(*cell["honest_pot_ratio"], 3)])
    md = ["## Grinding the lottery",
          "",
          f"Linear model, {runs} runs per row of two days after a 12-hour start, base seed {seed}, K = 128, "
          "window 4,320. A grinder with 30 % of the pool against the `small` tail. Before hashing each of its "
          "shares, the grinder knows the lottery seed (it depends on the parent alone) and evaluates every "
          "choice it has: which of its locks is the finder, and which eligible uncles to name (honest orphans "
          "of the tail, up to 3). It keeps the choice that pays its own locks most if the share is a block. "
          "With small locks, the grinder sends 1 % of the pool's work to them so that they sit in the pot.",
          "",
          "Gain = the grinder's extra expected reward over always choosing its main lock and every uncle, as a "
          "share of its fair reward. Honest pot ratio = what the tail's pot locks receive in the grinder's "
          "blocks under the chosen draw, against the default draw (1 = the lottery stays fair to them).",
          "",
          table(["lever", "gain, rule as proposed", "gain, parent-fixed lottery", "honest pot ratio"], rows),
          "",
          f"({time.time() - t0:.0f} s)"]
    write("grinding", "\n".join(md), data)


def exp_parentgrind(runs, seed):
    """The lever the lottery leaves once its inputs come from the parent: the choice of the parent itself."""
    t0 = time.time()
    K, L, w0 = 64, 4_320, 1_000
    switch_cost = V // 5          # a non-tip parent: the share becomes an uncle and loses 20 % of its weight,
    #                               worth 0.2 p_b V in later blocks; a block's payout is weighted by p_b, so the
    #                               grinder switches only when the draw it buys gains more than 0.2 V (p_b cancels)
    layouts = [("one direct lock + 16 small locks (1 % of the pool)", "small16"),
               ("64 pot locks (all its 30 %)", "pot64")]
    choices = [("tip, tip − 1, tip − 2", 0.0), ("the same, and a free equal tip 4 % of the time", 0.04)]
    rows, data = [], []
    for lname, layout in layouts:
        for cname, q_tie in choices:
            for order in (False, True):
                gains, switches, honest_pot = [], [], []
                for r in range(runs):
                    sd = run_seed(seed, "parentgrind", layout, r)
                    rng = random.Random(sd)
                    tail, _ = linear_population("small", rng)
                    tail_rate = sum(x[1] for x in tail)
                    G = ["G", tail_rate * 0.30 / 0.70, "grinder"]
                    if layout == "small16":
                        main_lock = rng.getrandbits(64)
                        small = [rng.getrandbits(64) for _ in range(16)]
                        g_locks = [main_lock] + small
                    else:
                        main_lock = None
                        small = [rng.getrandbits(64) for _ in range(64)]
                        g_locks = small
                    gset = set(g_locks)
                    picker = Picker(tail + [G])
                    dq, cnt = deque(), {}
                    hist = deque(maxlen=3)            # windows of tip, tip − 1, tip − 2 (newest last)
                    rr = 0
                    gain = 0.0
                    n_sw = n_g = 0
                    hp_ch = hp_def = 0
                    fair = 0.0
                    t, h = 0.0, 0
                    while True:
                        t += rng.expovariate(1 / 10.0)
                        if t >= 2.5 * DAY:
                            break
                        h += 1
                        f = picker.pick(rng)
                        measured = t >= 0.5 * DAY
                        if f is G:
                            if layout == "small16" and rng.random() >= 0.01 / 0.30:
                                lock = main_lock
                            else:
                                lock = small[rr % len(small)]
                                rr += 1
                            if measured and len(hist) == 3:
                                n_g += 1
                                opts = [(dict(hist[-1]), sim.lottery_seed((sd, h - 1)), 0),
                                        (dict(hist[-2]), sim.lottery_seed((sd, h - 2)), switch_cost),
                                        (dict(hist[-3]), sim.lottery_seed((sd, h - 3)), switch_cost)]
                                if q_tie and rng.random() < q_tie:
                                    alt = dict(hist[-2])
                                    hl = tail[rng.randrange(len(tail))][0]
                                    alt[hl] = alt.get(hl, 0) + w0
                                    opts.append((alt, sim.lottery_seed((sd, h - 1, "tie")), 0))
                                res = []
                                for win, u, cost in opts:
                                    out = sim.split_parent_fixed(win, w0, lock, V, K, u, seed_order=order)
                                    res.append((sum(out.get(l, 0) for l in gset) - cost, out, win))
                                best = max(range(len(res)), key=lambda i: (res[i][0], -i))
                                gain += res[best][0] - res[0][0]
                                n_sw += best != 0
                                for i, acc in ((best, 0), (0, 1)):
                                    out, win = res[i][1], res[i][2]
                                    Wp = sum(win.values())
                                    v = sum(a for l, a in out.items() if l not in gset and win.get(l, 0) * K < Wp)
                                    if acc == 0:
                                        hp_ch += v
                                    else:
                                        hp_def += v
                            entry = {lock: w0}
                        else:
                            entry = {f[0]: w0}
                        if measured:
                            W = sum(cnt.values())
                            if W:
                                fair += V * sum(cnt.get(l, 0) for l in gset) / W
                        push(dq, cnt, entry, L)
                        hist.append(dict(cnt))
                    # fair: the grinder's PPLNS amount per share, summed over every share; its blocks are p_b of
                    # them, so gain / fair is the gain as a share of its fair income whatever p_b is
                    gains.append(gain / fair)
                    switches.append(n_sw / max(1, n_g))
                    honest_pot.append(hp_ch / hp_def if hp_def else float("nan"))
                cell = dict(layout=lname, choices=cname, seed_order=order, runs=runs,
                            gain=sim.mean_ci(gains), switch_rate=sim.mean_ci(switches),
                            honest_pot_ratio=sim.mean_ci(honest_pot))
                data.append(cell)
                rows.append([lname, cname, "seed" if order else "lock encoding",
                             fmt_ci(*[100 * x for x in cell["gain"]], 2) + " %",
                             f"{100 * cell['switch_rate'][0]:.2f} %", fmt_ci(*cell["honest_pot_ratio"], 3)])
    # A constructed layout: the grinder's 64 locks placed one per point spacing, at the same phase.
    al_rows = []
    rng = random.Random(run_seed(seed, "parentgrind", "aligned"))
    s_cell = 10_000
    weights, g_locks = {}, set()
    pos = 0
    for c in range(K):
        weights[pos] = 3_000                       # the grinder's lock: the first 30 % of each spacing
        g_locks.add(pos)
        pos += 1
        left = s_cell - 3_000
        while left > 0:                            # honest locks fill the rest of the spacing
            w = min(left, rng.randrange(500, 4_000))
            weights[pos] = w
            pos += 1
            left -= w
    finder = min(g_locks)
    n = 3_000 if runs >= 4 else 600
    for order in (False, True):
        for m, label in ((1, "tip only"), (3, "tip, tip − 1, tip − 2")):
            tot = 0
            for i in range(n):
                best = None
                for j in range(m):
                    u = sim.lottery_seed(("aligned", i, j))
                    out = sim.split_parent_fixed(weights, 1, finder, V, K, u, seed_order=order)
                    v = sum(out.get(l, 0) for l in g_locks) - (switch_cost if j else 0)
                    best = v if best is None else max(best, v)
                tot += best
            fair_al = V * 0.3
            al_rows.append(["seed" if order else "lock encoding", label, f"{tot / n / fair_al:.3f}"])
            data.append(dict(aligned=True, seed_order=order, choices=label, ratio=tot / n / fair_al, draws=n))
    md = ["## Grinding the lottery through the choice of parent",
          "",
          f"Linear model, {runs} runs per row of two days after a 12-hour start, base seed {seed}, K = 64, "
          "window 4,320, the lottery over the parent's window (design §6.2). A grinder with 30 % of the pool "
          "against the `small` tail. Before hashing each of its shares it evaluates the draw of every parent it "
          "can take: the tip, or the tip's parent or grandparent (its share is then orphaned and named as an "
          "uncle, losing 20 % of its weight, which is worth 0.2 × V in the units of one block's payout), and in "
          "some rows a second tip of equal work (a natural fork, free to take). It keeps the parent that pays "
          "its own locks most net of that cost. Pot order: by lock encoding (the first version) or by a hash "
          "of the seed and the lock (design §6.4 now).",
          "",
          "Gain = the grinder's extra expected reward, net of the 20 % it loses on each switch, as a share of "
          "its fair reward. Switches = the share of its shares mined on a parent other than the tip. Honest "
          "pot ratio = what the tail's pot locks receive in the grinder's blocks under the chosen draw against "
          "the tip's draw.",
          "",
          table(["grinder's locks", "parents it can take", "pot order", "gain", "switches", "honest pot ratio"],
                rows),
          "",
          f"Constructed layout ({n} draws per row): the pot is the whole window; the grinder holds 30 % of it in "
          "64 locks, each placed at the start of one point spacing (a placement the lock-encoding order allows "
          "to anyone who picks its addresses and the work on each); its reward against its fair 30 %:",
          "",
          table(["pot order", "parents it can take", "reward / fair"], al_rows),
          "",
          f"({time.time() - t0:.0f} s)"]
    write("parentgrind", "\n".join(md), data)


def entry_of(finder, uncles, w0):
    """A share's contributions to the window: its own work, and per named uncle 80 % to the uncle's miner and
    20 % to the finder."""
    e = {finder: w0}
    for u in uncles:
        pen = w0 // 5
        e[u] = e.get(u, 0) + w0 - pen
        e[finder] += pen
    return e


def push(dq, cnt, entry, L):
    dq.append(entry)
    for l, w in entry.items():
        cnt[l] = cnt.get(l, 0) + w
    if len(dq) > L:
        old = dq.popleft()
        for l, w in old.items():
            c = cnt[l] - w
            if c:
                cnt[l] = c
            else:
                del cnt[l]


def contrib(cnt, dq, L, finder, uncles, w0):
    """The window of a new share: the parent's window minus the oldest share (if full), plus the new share."""
    ws = dict(cnt)
    if len(dq) >= L:
        for l, w in dq[0].items():
            c = ws[l] - w
            if c:
                ws[l] = c
            else:
                del ws[l]
    for l, w in entry_of(finder, uncles, w0).items():
        ws[l] = ws.get(l, 0) + w
    return ws


# ============================================================================================ withholding

def bwh_steady(A, x, H, O, spacing=10.0, interval=60.0):
    """Steady state of block withholding by infiltration: the attacker (hash A) mines x A in the pool, publishes
    its shares that are not main blocks and discards those that are; (1 - x) A mines solo; the pool's honest
    hash is H, other miners O. Main's ASERT has settled: published blocks come one per `interval`. Returns
    the attacker's reward per block interval in units of the subsidy, and the honest-mining reference."""
    pb = 0.0
    for _ in range(50):
        D_main = interval * (H + (1 - x) * A + O)
        D_share = spacing * (H + x * A * (1 - pb))
        pb = min(1.0, D_share / D_main)
    pub = H + (1 - x) * A + O
    pool_blocks = H / pub
    w_att = x * A * (1 - pb)
    f = w_att / (w_att + H) if w_att + H else 0.0
    rev = (1 - x) * A / pub + f * pool_blocks
    return rev, A / (A + H + O), pb


def exp_withholding(runs, seed):
    """Block withholding: closed pool (the attacker's whole hash in the pool) and infiltration (part solo)."""
    t0 = time.time()
    rows, data = [], []
    for pool_share in (1.0, 0.3):
        for A in (0.1, 0.3, 0.5, 0.7):
            if pool_share < 1.0 and A >= 0.7:
                continue
            H = max(0.0, pool_share - 0.0) if pool_share < 1.0 else 1.0 - A
            O = 1.0 - A - H if pool_share < 1.0 else 0.0
            if O < 0:
                continue
            best = (0.0, None)
            for i in range(0, 101):
                x = i / 100
                rev, ref, pb = bwh_steady(A, x, H, O)
                g = rev / ref
                if best[1] is None or g > best[0]:
                    best = (g, x, pb)
            closed, ref, pb1 = bwh_steady(A, 1.0, H, O)
            cell = dict(pool_honest=H, others=O, attacker=A, best_x=best[1], best_ratio=best[0],
                        all_in_pool_ratio=closed / ref, block_chance_per_share=pb1)
            data.append(cell)
            rows.append([f"{H:.0%}", f"{O:.0%}", f"{A:.0%}", f"{closed / ref:.3f}",
                         f"{best[1]:.2f}", f"{best[0]:.4f}"])
    # A Monte Carlo check of one point (linear model, main difficulty at its steady state).
    A, H, O, x = 0.3, 0.3, 0.4, 0.5
    rev_ref, ref, pb = bwh_steady(A, x, H, O)
    mc = []
    for r in range(runs):
        rng = random.Random(run_seed(seed, "bwh", r))
        D_main = 60.0 * (H + (1 - x) * A + O)
        D_share = 10.0 * (H + x * A * (1 - pb))
        # events per second: pool shares (honest, attacker), solo blocks (attacker), other blocks
        rates = [H / D_share, x * A / D_share, (1 - x) * A / D_main, O / D_main]
        tot = sum(rates)
        dq, cnt = deque(), {}
        income = 0.0
        blocks = 0
        t = 0.0
        end = 20 * DAY
        while t < end:
            t += rng.expovariate(tot)
            v = rng.random() * tot
            if v < rates[0] + rates[1]:
                who = "h" if v < rates[0] else "a"
                is_block = rng.random() < D_share / D_main
                if who == "a" and is_block:
                    continue                                  # withheld: discarded, no weight
                push(dq, cnt, {who: 1}, 4_320)
                if is_block:
                    blocks += 1
                    if t > DAY:
                        income += cnt.get("a", 0) / sum(cnt.values())
            elif v < rates[0] + rates[1] + rates[2]:
                blocks += 1
                if t > DAY:
                    income += 1
            else:
                blocks += 1
        mc.append(income / ((end - DAY) / 60.0) / ref)
    m, hci = sim.mean_ci(mc)
    md = ["## Block withholding",
          "",
          "A share that meets the main target gets weight only with its block public (design §7.3), so a "
          "miner cannot keep a block and be paid for its share. It can still discard its shares that meet "
          "the main target and publish the others, which is the classic block-withholding attack on any pool: "
          "it is paid for its other shares and contributes no blocks. Steady state after main's difficulty has "
          "adjusted (main's half-life is two days; before that, withholding only loses). Ratio = the "
          "attacker's reward against mining honestly with the same hash rate; `x` = the part of its hash rate "
          "it puts into the pool (the rest mines solo).",
          "",
          table(["pool's honest hash", "other miners", "attacker", "ratio, all of it in the pool",
                 "best x", "ratio at best x"], rows),
          "",
          f"Monte Carlo check (pool 30 %, others 40 %, attacker 30 % with half in the pool; 20 days, {runs} "
          f"runs, base seed {seed}): ratio {fmt_ci(m, hci, 4)} against {rev_ref / ref:.4f} computed.",
          "",
          f"({time.time() - t0:.0f} s)"]
    data.append(dict(mc_point=dict(A=A, H=H, O=O, x=x), mc_ratio=[m, hci], computed=rev_ref / ref, runs=runs))
    write("withholding", "\n".join(md), data)


# ============================================================================================ asert, budgets

def exp_asert(runs, seed):
    """Hash-rate jumps: the share interval, orphans during the transient, arrival rates against the budgets."""
    t0 = time.time()
    scen = [("big miner joins (×10), leaves (×0.1)", 9.0), ("doubling (×2), halving (×0.5)", 1.0)]
    rows, data = [], []
    jump_on, jump_off, end = 1.0 * DAY, 2.0 * DAY, 3.0 * DAY
    for sname, mult in scen:
        cells = []
        for r in range(runs):
            s = run_seed(seed, "asert", sname, r)
            rng = random.Random(s)
            specs = sim.population("nobig", rng, total=20_000.0)
            specs.append(sim.NodeSpec("joiner", "big", 0.0, 0.01, 0.0016))
            jidx = len(specs) - 1
            watch = [i for i, x in enumerate(specs) if x.kind == "phone"][0]
            e = sim.Engine(sim.Params(), specs, s, warm=0.0, end=end, init_rate=20_000.0,
                           rate_events=[(jump_on, jidx, 20_000.0 * mult), (jump_off, jidx, 0.0)],
                           record_arrivals_at=watch).run()
            tip = e.best_tip()
            main = []
            x = tip
            while x.parent is not None:
                main.append(x)
                x = x.parent
            main.reverse()
            on_main = set(y.sid for y in main)
            uncled = set(u.sid for y in main for u in y.uncles)
            cells.append(dict(e=e, main=main, on_main=on_main, uncled=uncled, watch=watch))
        res = {}
        for label, t_jump, rate_after in (("up", jump_on, 20_000.0 * (1 + mult)), ("down", jump_off, 20_000.0)):
            ideal = max(sim.Params().min_work, rate_after * 10.0)
            settle, peak_rate, orph_hour, worst_interval = [], [], [], []
            for c in cells:
                e, main = c["e"], c["main"]
                after = [y for y in main if t_jump <= y.ctime < t_jump + 12 * 3_600]
                # settled: the first share from which, for 30 minutes, the share's work is within
                # 0.8-1.25 of the work that gives a 10-second interval at the new hash rate
                st = None
                for i, y in enumerate(after):
                    ok = True
                    for z in after[i:]:
                        if z.ctime > y.ctime + 1_800:
                            break
                        if not 0.8 <= z.work / ideal <= 1.25:
                            ok = False
                            break
                    if ok:
                        st = (y.ctime - t_jump) / 60
                        break
                settle.append(st if st is not None else float("inf"))
                first = [y for y in after if y.ctime < t_jump + 300]
                peak_rate.append(len(first) / 300.0)
                hour = [y for y in after if y.ctime < t_jump + 3_600]
                worst_interval.append(max((y.work / rate_after for y in hour), default=float("nan")))
                created = [y for y in e.shares[1:] if t_jump <= y.ctime < t_jump + 3_600]
                orph_hour.append(sum(1 for y in created if y.sid not in c["on_main"]) / max(1, len(created)))
            fin = [x for x in settle if x != float("inf")]
            res[label] = dict(settle_min=sim.mean_ci(fin) if fin else (float("nan"), float("nan")),
                              unsettled_runs=len(settle) - len(fin),
                              peak_shares_per_s=sim.mean_ci(peak_rate),
                              worst_interval_first_hour=sim.mean_ci(worst_interval),
                              orphaned_first_hour=sim.mean_ci(orph_hour))
        # arrivals at a phone against the budgets of design §7.2
        peaks = {1: [], 10: [], 60: []}
        cpu = []
        over = 0
        for c in cells:
            arr = sorted(t for t, _, src in c["e"].arrivals)
            for wnd in peaks:
                best = 0
                j = 0
                for i in range(len(arr)):
                    while arr[i] - arr[j] >= wnd:
                        j += 1
                    best = max(best, i - j + 1)
                peaks[wnd].append(best)
            cpu.append(peaks[60][-1] * 0.10 / 60)
            over += overflow_count(c["e"])
        res["arrivals_at_a_phone"] = {f"peak_per_{w}s": max(v) for w, v in peaks.items()}
        res["phone_verify_cpu_peak_minute"] = max(cpu)
        res["uncle_overflow_shares"] = over
        data.append(dict(scenario=sname, runs=runs, **res))
        for label in ("up", "down"):
            d = res[label]
            settle = (fmt_ci(*d["settle_min"], 0) + " min") if not math.isnan(d["settle_min"][0]) else "—"
            rows.append([sname, "join" if label == "up" else "leave", settle,
                         f"{d['unsettled_runs']}/{runs}",
                         fmt_ci(*d["peak_shares_per_s"], 2), fmt_ci(*d["worst_interval_first_hour"], 0) + " s",
                         f"{100 * d['orphaned_first_hour'][0]:.1f} %"])
    md = ["## ASERT under hash-rate jumps, and the budgets",
          "",
          f"Engine, `nobig` tail at 20 kH/s, {runs} runs per scenario, base seed {seed}. One well-connected "
          "miner joins after one day and leaves after two. Settled = minutes from the jump until the share "
          "target stays, for 30 minutes, within 0.8–1.25 of the target that gives 10 s at the new hash rate. "
          "Peak = main-chain shares per second in the first 5 minutes; worst interval = the largest expected "
          "interval (share work / hash rate) on the main chain in the first hour; orphaned = shares created in "
          "the first hour that are not on the final chain.",
          "",
          table(["scenario", "event", "settled after", "not settled in 12 h", "peak shares/s",
                 "worst interval", "orphaned, first hour"], rows),
          ""]
    for d in data:
        a = d["arrivals_at_a_phone"]
        md.append(f"- {d['scenario']}: at one phone, at most {a['peak_per_1s']} share(s) in any second, "
                  f"{a['peak_per_10s']} in 10 s, {a['peak_per_60s']} in a minute (verification at 100 ms a share: "
                  f"{100 * d['phone_verify_cpu_peak_minute']:.0f} % of one core in the worst minute); shares "
                  f"with more than 4 eligible uncles: {d['uncle_overflow_shares']}.")
    md += ["",
           "Budgets of design §7.2 for comparison: tip lane 2/s (burst 20), per group inbound 1/s (burst 20), "
           "per group outbound 20/s (burst 4,400), all inbound 1/s on a phone and 4/s on a desktop.",
           "",
           f"({time.time() - t0:.0f} s)"]
    write("asert", "\n".join(md), data)


def overflow_count(e):
    return e.uncle_overflow


# ============================================================================================ forkstart

FS_N = 720                                        # main blocks of 60 s in which a window of shares comes
FS_PAUSES = (6, 12, 18, 24, 48)
FS_RULES = (("window", "the last window alone"), ("older", "from a window below the older best share"),
            ("built", "**as built, a running node**"), ("joins", "**as built, a joining node**"))


class ByMain:
    """Shares in order: the main height each was made at and its work, 1 a main block at the pool's rate."""

    def __init__(self, shares):
        self.h, self.c = [h for h, _ in shares], [0.0]
        for _, w in shares:
            self.c.append(self.c[-1] + w)

    def work(self, a, b):
        return self.c[bisect_left(self.h, b)] - self.c[bisect_left(self.h, max(a, 0))]


def fs_pool(seed, begin, end, stop):
    """The pool's chain, share by share, with the schedule of design §5.3; it does nothing from `begin` to `end`
    (main heights) and makes up for that in light shares, at least 1/30 of a normal one."""
    r, t, h, out = random.Random(seed), 0.0, 0, []
    while True:
        d = max(1 / 30, 2.0 ** min(40.0, (10 * h - t) / 1800)) if h else 1.0
        dt = r.expovariate(1.0) * d * 10
        if t < begin * 60 <= t + dt:
            dt = (end - begin) * 60 + dt
        t += dt
        if t >= stop * 60:
            return ByMain(out)
        h += 1
        out.append((t / 60, d / 6))


def fs_needed(rule, pool, tip):
    """The rate a private chain needs all the time, in parts of the pool's, to take a node over at this main height."""
    n = FS_N
    best = pool.h[bisect_left(pool.h, tip) - 1]
    if rule == "window":
        return pool.work(tip - n, tip) / n
    if rule == "older":
        return pool.work(best - n, tip) / (tip - best + n)
    own = max(pool.work(tip - n, tip) / n, pool.work(tip - 2 * n, tip) / (2 * n))
    if rule == "built":
        for e in range(int(tip) - n, max(n, int(tip) - 100 * n), -60):
            own = max(own, pool.work(e - n, e) / (tip - e + n))
    return own


def fs_poisson(r, lam):
    limit, k, p = math.exp(-lam), 0, 1.0
    while True:
        p *= r.random()
        if p < limit:
            return k
        k += 1


def fs_shown(c, t):
    """What a chain with work sums `c` by main height shows at height t."""
    top, at = c[min(t, len(c) - 1)], lambda h: c[max(0, min(h, len(c) - 1))]
    return max((top - at(t - 2 * FS_N)) / (2 * FS_N), (top - at(t - FS_N)) / FS_N)


def fs_own(c, t, since):
    v, at = fs_shown(c, t), lambda h: c[max(0, min(h, len(c) - 1))]
    for e in range(t - FS_N, since + FS_N - 1, -60):
        v = max(v, (at(e) - at(e - FS_N)) / (t - e + FS_N))
    return v


def fs_halves(seed, part, left, nodes=20):
    """A pool falls into two parts for 26 hours, then they see each other: hours until all follow one chain, and the
    most changes of one node. `left`: the part of its rate that is left."""
    r = random.Random(seed)
    both = [0.0]
    for _ in range(4 * FS_N):
        both.append(both[-1] + fs_poisson(r, 6) / 6)
    chains = (both, list(both))
    side = [0 if i < nodes * part else 1 for i in range(nodes)]
    since, went = [0] * nodes, [0] * nodes
    looks = [r.randrange(10) for _ in range(nodes)]
    t, meet = 4 * FS_N, 6 * FS_N + 120
    while t < meet + 28 * FS_N:
        for k in (0, 1):
            x = side.count(k) / nodes * left
            chains[k].append(chains[k][-1] + (fs_poisson(r, 6) * x / 6 if x else 0.0))
        t += 1
        if t < meet:
            continue
        if len(set(side)) == 1:
            break
        for i in range(nodes):
            if t % 10 == looks[i] and fs_shown(chains[1 - side[i]], t - 2) > fs_own(chains[side[i]], t, since[i]):
                side[i], since[i], went[i] = 1 - side[i], t - 2 * FS_N, went[i] + 1
    return (t - meet) / 60, max(went)


def fs_live(seed, part, days):
    """The most a private chain with `part` of the whole rate shows in so many days, the pool's own chain = 1."""
    r = random.Random(seed)
    pool, private, best = [0.0], [0.0], 0.0
    for t in range(1, 4 * FS_N + days * 1440):
        pool.append(pool[-1] + fs_poisson(r, 6) * (1 - part) / 6)
        private.append(private[-1] + fs_poisson(r, 6) * part / 6)
        if t > 4 * FS_N and t % 10 == 0:
            best = max(best, fs_shown(private, t) / fs_own(pool, t, 0))
    return best


def fs_circles(seed, sets):
    """Among random sets of three chains (work of ten stretches of 288 main blocks), those that lead a node round."""
    r, tip, found = random.Random(seed), 2880, dict(older=0, built=0)
    for _ in range(sets):
        chains = []
        for _ in range(3):
            stop = r.choice((10, 10, 9, 8, 7, 6))
            w = [r.random() / 288 if i < stop else 0.0 for i in range(10)]
            c = [0.0]
            for x in w:
                c.append(c[-1] + x * 288)
            chains.append((c, stop * 288))
        at = lambda c, h: c[max(0, h) // 288] + (c[min(10, max(0, h) // 288 + 1)] - c[max(0, h) // 288]) * (max(0, h) % 288) / 288

        def older(x, y):
            start = min(chains[x][1], chains[y][1]) - FS_N
            return chains[y][0][10] - at(chains[y][0], start) > chains[x][0][10] - at(chains[x][0], start)

        def shown(c):
            return max((c[10] - at(c, tip - k * FS_N)) / k for k in (1, 2))

        def built(x, y):
            c = chains[x][0]
            past = [(at(c, e) - at(c, e - FS_N)) * FS_N / (tip - e + FS_N) for e in range(FS_N, tip - FS_N + 1, 60)]
            return shown(chains[y][0]) > max([shown(c)] + past)

        for a, b, c in ((0, 1, 2), (0, 2, 1)):
            for name, over in (("older", older), ("built", built)):
                found[name] += over(a, b) and over(b, c) and over(c, a)
    return found


def exp_forkstart(runs, seed):
    """Which of two chains without a common share in store a node follows (design §5.5), by the start of the comparison."""
    t0 = time.time()
    after = (("at its end", 0), ("next share", None), ("+1 h", 60), ("+6 h", 360), ("lowest of 24 h", -1))
    rows, data = [], dict(pauses=[], halves=[], live=[])
    for hours in FS_PAUSES:
        begin, end = 5 * FS_N, 5 * FS_N + hours * 60
        pools = [fs_pool(run_seed(seed, "forkstart", hours, r), begin, end, end + 2 * FS_N) for r in range(runs)]
        for rule, label in FS_RULES:
            out = []
            for _, d in after:
                v = []
                for p in pools:
                    if d is None:
                        v.append(fs_needed(rule, p, p.h[bisect_left(p.h, end)] + .01))
                    elif d >= 0:
                        v.append(fs_needed(rule, p, end + d))
                    else:
                        v.append(min(fs_needed(rule, p, end + x + .01) for x in range(0, 2 * FS_N - 1, 10)))
                out.append(sum(v) / len(v))
            data["pauses"].append(dict(hours=hours, rule=rule, needed=out))
            rows.append([f"{hours} h", label] + [f"{100 * x:.1f} %" for x in out])
    halves = []
    for part, left in ((.5, 1), (.55, 1), (.7, 1), (.5, .8), (.5, .6), (.5, .4), (.5, .2)):
        got = [fs_halves(run_seed(seed, "halves", r), part, left) for r in range(10 * runs)]
        h = sorted(x for x, _ in got)
        most = max(w for _, w in got)
        data["halves"].append(dict(part=part, left=left, median=h[len(h) // 2], worst=h[-1], changes=most))
        halves.append([f"{100 * part:.0f} / {100 - 100 * part:.0f}", f"{100 * left:.0f} %", f"{h[len(h) // 2]:.1f} h",
                       f"{h[-1]:.1f} h", most])
    live = []
    for part in (.05, .1, .2, .3, .4, .45, .5):
        x = fs_live(run_seed(seed, "live", part), part, 60)
        data["live"].append(dict(part=part, most=x))
        live.append([f"{100 * part:.0f} %", f"{x:.2f}"])
    sets = 200_000
    circles = fs_circles(run_seed(seed, "circles"), sets)
    data["circles"] = dict(sets=sets, **circles)
    md = ["## Two chains without a common share in store", "",
          f"Work by the main block it was made on; a window is {FS_N} main blocks. The pool runs for five windows, stops, "
          "and starts again with the rate it had; a private chain was made all the time. The part of the pool's rate it "
          f"needs to take a node over, mean of {runs} runs, base seed {seed}:", "",
          table(["pause", "comparison"] + [a for a, _ in after], rows), "",
          f"Two parts of a pool that did not see each other for 26 hours meet again ({10 * runs} runs):", "",
          table(["parts", "of the rate before", "one chain after (median)", "worst", "changes of one node, at most"], halves),
          "", "A private chain beside a pool that never stops, for 60 days: the most it is worth at any time, the pool's "
          "chain = 1.", "", table(["part of the whole rate", "most"], live), "",
          f"Three chains of random pasts, {sets:,} sets: a comparison from a window below the older best share leads a node "
          f"round in a circle in {circles['older']} of them, the one built in {circles['built']}.", "",
          f"({time.time() - t0:.0f} s)"]
    write("forkstart", "\n".join(md), data)


# ================================================================================================ pause

PA_HOUR = 3_600.0
PA_WINDOW = 4_320
PA_RULES = (("no gap skipped", None, False), ("10 min", 600, True), ("**30 min (built)**", 1_800, True),
            ("60 min", 3_600, True))
PA_OTHERS = (("30 min, by the parent's own time", 1_800, False),)


PA_FLOOR = 65_537 / 10          # hashes a second: at this rate a share at the floor takes 10 s


class PauseChain:
    """Shares in a line, without latency or uncles; work 1 is a share of 10 s at rate 1, and the first one's. The
    schedule's clock is the latest time of all shares so far, or the last share's own time without `latest`; where it goes
    on by more than `gap`, the schedule starts later by the rest. No share is lighter than `floor`, and with `limit` the
    schedule is never further behind than that takes; it is never more than a day ahead (design §5.3)."""

    def __init__(self, gap, latest, floor=0.0, limit=True):
        self.gap, self.by_latest, self.floor = gap, latest, floor
        self.most = -1_800.0 * math.log2(floor) if floor and limit else math.inf
        self.t, self.h, self.anchor, self.latest = [0.0], 1, 0.0, 0.0
        self.window, self.inside = deque(), {}
        self.paid, self.work = {}, {}

    def next_work(self):
        late = (self.latest if self.by_latest else self.t[-1]) - self.anchor - 10.0 * self.h
        return max(self.floor, 2.0 ** -(max(-108_000.0, min(108_000.0, late)) / 1_800.0))

    def median(self):
        x = sorted(self.t[-11:])
        return x[len(x) // 2]

    def add(self, at, tag):
        w = self.next_work()
        if self.gap is not None:
            self.anchor += max(0.0, at - (self.latest if self.by_latest else self.t[-1]) - self.gap)
        self.latest = max(self.latest, at)
        self.t.append(at)
        self.h += 1
        due = self.latest - 10.0 * self.h
        self.anchor = min(max(self.anchor, due - self.most), due + DAY)
        del self.t[:-11]
        self.window.append((w, tag))
        self.inside[tag] = self.inside.get(tag, 0.0) + w
        self.work[tag] = self.work.get(tag, 0.0) + w
        if len(self.window) > PA_WINDOW:
            old, of = self.window.popleft()
            self.inside[of] -= old

    def pay(self, amount):
        whole = sum(self.inside.values())
        for tag, w in self.inside.items():
            if whole > 0:
                self.paid[tag] = self.paid.get(tag, 0.0) + amount * w / whole

    def per_work(self, tag):
        return self.paid.get(tag, 0.0) / max(1e-9, self.work.get(tag, 0.0)) / 10.0


def pa_run(c, plan, rng=None, start=0.0, tag=None, stamp=None, each=None):
    """Mine `plan`, a list of (until, {party: rate}); without `rng` every share takes its mean time."""
    t = start
    for until, rates in plan:
        rate = sum(rates.values())
        names, parts = list(rates), list(rates.values())
        while rate > 0:
            mean = c.next_work() * 10.0 / rate
            dt = rng.expovariate(1 / mean) if rng else mean
            c.pay(rate * (min(t + dt, until) - t))
            if t + dt > until:
                break
            t += dt
            who = rng.choices(names, parts)[0] if rng else names[0]
            c.add(stamp(who, t, c) if stamp else t, tag(who, t) if tag else who)
            if each and each(t):
                return
        t = until


def pa_pause(gap, latest, hours, on=0.0, party=0.0, seed=None, stamp=None):
    """The pay per work of the window before a pause and of the first hour after it, and that of the part `on` of the
    rate that mines through it or of `party`, the part that writes other header times after it; 1 = the usual."""
    c, begin = PauseChain(gap, latest), 3 * PA_WINDOW * 10.0
    end = begin + hours * PA_HOUR

    def tag(who, t):
        if t <= begin:
            return "before" if t > begin - PA_WINDOW * 10.0 else "older"
        return "through" if t <= end else (who + "first" if t <= end + PA_HOUR else "later")
    pa_run(c, [(begin, {"": 1.0}), (end, {"": on} if on else {}),
               (end + 40 * PA_HOUR, {"": 1.0 - party, "party ": party} if party else {"": 1.0})],
           random.Random(seed) if seed is not None else None, tag=tag, stamp=stamp)
    return c.per_work("before"), c.per_work("party first" if party else "first"), c.per_work("through")


def pa_loss(gap, latest, left, hours, seed):
    """Hours from the end of a pause to the 1st, 2nd and 10th share and to shares 30 s apart, with `left` of the rate."""
    c, rng, begin = PauseChain(gap, latest), random.Random(seed), 6 * PA_HOUR
    pa_run(c, [(begin, {"": 1.0})], rng)
    start, got, settled = begin + hours * PA_HOUR, [], []

    def each(t):
        got.append((t - start) / PA_HOUR)
        if not settled and c.next_work() * 10.0 / left <= 30.0:
            settled.append(got[-1])
        return bool(settled) and len(got) >= 10
    pa_run(c, [(start + 4_000 * PA_HOUR, {"": left})], rng, start=start, each=each)
    return got[0], got[1], got[9], settled[0]


def pa_oldest(who, t, c):
    return c.median() + 1 if who == "party " else t


def pa_oldest_newest(who, t, c):
    if who != "party ":
        return t
    low = c.median() + 1
    return low if c.t[-1] > low + 1 else t + 60


def pa_hide(who, t, c):
    """Up to the present in steps that are not skipped."""
    if who != "party ":
        return t
    return t + 60 if c.gap is None else max(c.median() + 1, min(t + 60, c.latest + c.gap))


def pa_interval(gap, latest, rate, party, stamp, seed, days=5):
    """Mean seconds a share when `party` of the rate writes other header times."""
    c = PauseChain(gap, latest)
    pa_run(c, [(days * DAY, {"": (1 - party) * rate, "party ": party * rate})], random.Random(seed), stamp=stamp)
    return days * DAY / (c.h - 1)


def pa_old_time(gap, latest, hours):
    """The mean time to the next share when the second one after a pause has the oldest header time allowed."""
    c, begin = PauseChain(gap, latest), 6 * PA_HOUR
    pa_run(c, [(begin, {"": 1.0})])
    c.add(begin + hours * PA_HOUR, "")
    c.add(c.median() + 1, "")
    return c.next_work() * 10.0


def pa_weak(limit, low, days, high):
    """A pool with `low` H/s for so many days and `high` after: the shares of the first day after, the shortest time in
    minutes that a window then takes, and the hours until shares are 9 s apart."""
    c, start, times, settled = PauseChain(1_800, True, 1.0, limit), days * DAY, [], []
    pa_run(c, [(start, {"": low / PA_FLOOR})])

    def each(t):
        times.append(t)
        if not settled and c.next_work() * 10.0 * PA_FLOOR / high >= 9.0:
            settled.append(t)
        return bool(settled) and t >= start + DAY
    pa_run(c, [(start + 30 * DAY, {"": high / PA_FLOOR})], start=start, each=each)
    window = min(b - a for a, b in zip(times, times[PA_WINDOW:]))
    return sum(t <= start + DAY for t in times), window / 60, (settled[0] - start) / PA_HOUR


def pa_alone(limit, rate, part, before):
    """A pool of `rate` H/s stops for 12 hours, and `part` of its rate is back alone for the last `before` seconds of
    them, with header times that go up in steps which are not skipped. The pay per work of the 12 hours before, of that
    part's and of the first hour after (1 = the usual), and that part's work in usual shares."""
    c, begin = PauseChain(1_800, True, PA_FLOOR / rate, limit), 3 * PA_WINDOW * 10.0
    end = begin + 12 * PA_HOUR

    def tag(who, t):
        if who:
            return "alone"
        return "older" if t <= begin - PA_WINDOW * 10.0 else "before" if t <= begin else \
            "first" if t <= end + PA_HOUR else "later"
    pa_run(c, [(begin, {"": 1.0}), (end - before, {}), (end, {"party ": part} if part else {}),
               (end + 40 * PA_HOUR, {"": 1.0})], tag=tag, stamp=pa_hide)
    return c.per_work("before"), c.per_work("alone"), c.per_work("first"), c.work.get("alone", 0.0)


def exp_pause(runs, seed):
    """What a gap in the shares does to the targets and to the pay (design §5.3), by how much of it the schedule skips."""
    t0 = time.time()
    data = dict(pay=[], through=[], loss=[], party=[], old=[], interval=[], hide=[], weak=[], alone=[])

    def rows_of(cases, rules, cell, key):
        rows = []
        for case, args in cases:
            row = [case]
            for name, gap, latest in rules:
                text, value = cell(gap, latest, *args)
                data[key].append(dict(case=case, rule=name.strip("*"), value=value))
                row.append(text)
            rows.append(row)
        return rows

    def pay(gap, latest, hours, on=0.0):
        v = pa_pause(gap, latest, hours, on)
        return " / ".join([f"{100 * v[0]:.0f} %", f"{v[1]:.2f}"] + ([f"{v[2]:.2f}"] if on else [])), v

    def loss(gap, latest, left, hours):
        got = sorted(zip(*[pa_loss(gap, latest, left, hours, run_seed(seed, "loss", left, r)) for r in range(50 * runs)]))
        mid = [sorted(x)[len(x) // 2] for x in got]
        return " / ".join(f"{x:.2f}" for x in mid), mid

    def party(gap, latest, part, on, off):
        c, plan, t = PauseChain(gap, latest), [], 0.0
        while t < 10 * DAY:
            plan += [(t + on * PA_HOUR, {"party": part, "rest": 1 - part}), (t + (on + off) * PA_HOUR, {"rest": 1 - part})]
            t = plan[-1][0]
        pa_run(c, plan, random.Random(run_seed(seed, "party", part, on, off)))
        v = (c.per_work("party"), c.per_work("rest"))
        return f"{v[0]:.2f} / {v[1]:.2f}", v

    def interval(gap, latest, rate, part, stamp):
        v = sorted(pa_interval(gap, latest, rate, part, stamp, run_seed(seed, "interval", rate, part, r))
                   for r in range(runs))
        return f"{v[len(v) // 2]:,.1f} ({v[-1]:,.1f}) s", v

    def old(gap, latest, hours):
        v = pa_old_time(gap, latest, hours)
        return f"{v:,.0f} s" if v < 1e6 else f"{v / 365.25 / DAY:,.0f} years", v

    def hide(gap, latest, part):
        got = [pa_pause(gap, latest, 12, party=part, seed=run_seed(seed, "hide", part, r), stamp=pa_hide)
               for r in range(2 * runs)]
        v = [sum(x[i] for x in got) / len(got) for i in (0, 1)]
        return f"{100 * v[0]:.0f} % / {v[1]:.2f}", v

    def weak(limit, low, days, high):
        v = pa_weak(limit, low, days, high)
        data["weak"].append(dict(low=low, days=days, high=high, limit=limit, value=v))
        return f"{v[0]:,} / {v[1]:,.0f} min / {v[2]:.1f} h"

    def alone(limit, rate, part, before):
        v = pa_alone(limit, rate, part, before)
        data["alone"].append(dict(rate=rate, part=part, before=before, limit=limit, value=v))
        return f"{100 * v[0]:.0f} % / {v[1]:.2f} / {v[2]:.2f} / {v[3]:.2f}" if part else f"{100 * v[0]:.0f} % / – / {v[2]:.2f} / 0"

    def head(first, rules):
        return [first] + [name for name, _, _ in rules]
    every = PA_RULES + PA_OTHERS
    md = ["## A gap in the shares", "",
          "One line of shares, no latency, a pool far above the floor. A column says how much of a gap the schedule counts; "
          "the rest of it is skipped. The clock is the latest time of all shares so far; where nothing is skipped, and where "
          f"a column says so, it is the last share's own time. Base seed {seed}.", "",
          "The whole pool stops and comes back: the pay of the 12 hours before, and of the first hour after for the same "
          "work (1 = the usual):", "",
          table(head("pause", PA_RULES), rows_of([(f"{h} h", (h,)) for h in (1, 3, 6, 12, 24)], PA_RULES, pay, "pay")), "",
          "A part of the rate mines on through a pause of 12 hours: the same two, and the pay of that part's work:", "",
          table(head("part", PA_RULES),
                rows_of([(f"{100 * f:g} %", (12, f)) for f in (.002, .02, .1, .5)], PA_RULES, pay, "through")), "",
          "The rate is lower for good: hours to the 1st, the 2nd and the 10th share and until shares are 30 s apart, "
          f"median of {50 * runs} runs:", "",
          table(head("left, after a pause of", PA_RULES),
                rows_of([(f"{100 * f:g} %, {h} h", (f, h)) for f in (.1, .02, .002) for h in (0, 12)], PA_RULES, loss,
                        "loss")), "",
          "A party comes and goes for ten days: pay for the same work, the party's / the rest's:", "",
          table(head("part, hours on / off", PA_RULES),
                rows_of([(f"{100 * a:.0f} %, {on} / {off}", (a, on, off)) for a in (.5, .9, .99)
                         for on, off in ((1, 1), (1, 6), (6, 12), (12, 12))], PA_RULES, party, "party")), "",
          "The second share after a pause has the oldest header time allowed, one from before the pause: mean time to the "
          "next share, with the whole rate:", "",
          table(head("pause", every), rows_of([(f"{h} h", (h,)) for h in (3, 12, 24)], every, old, "old")), "",
          "A party writes the oldest header time allowed, or the oldest and the newest in turn, for five days: mean time "
          f"between shares (10 s is right), median and worst of {runs} runs:", "",
          table(head("the pool's rate, the party's part, times", every),
                rows_of([(f"{100 * r:.0f} %, {100 * a:.0f} %, {n}", (r, a, f)) for r in (1.0, .02) for a in (.3, .6, .9)
                         for n, f in (("oldest", pa_oldest), ("in turn", pa_oldest_newest))], every, interval, "interval")),
          "", "A party hides a pause of 12 hours by header times that go up in steps: the pay of the 12 hours before, and "
          f"of the party's first hour, mean of {2 * runs} runs:", "",
          table(head("the party's part", PA_RULES),
                rows_of([(f"{100 * a:.0f} %", (a,)) for a in (.1, .3, .6, .9)], PA_RULES, hide, "hide")), "",
          "A pool that is too weak for a share in 10 s at the floor (6,554 H/s), and then stronger: the shares of the first "
          "day after (8,640 are usual), the shortest time that a window then takes (720 min are usual), and the time until "
          "shares are 9 s apart:", "",
          table(["rate before, for, rate after", "the schedule falls behind without limit", "**as far as the floor needs (built)**"],
                [[f"{low / 1e3:g} kH/s, {days:g} days, {high / 1e3:,.0f} kH/s"] + [weak(limit, low, days, high) for limit in (False, True)]
                 for low, days, high in ((2e3, .5, 1e5), (2e3, 7, 1e5), (2e3, 21, 1e5), (2e3, 21, 1e6))]), "",
          "The whole pool stops for 12 hours, and a party is back a little earlier, alone, with header times in steps that "
          "are not skipped: the pay of the 12 hours before, of the party's work and of the first hour after for the same "
          "work (1 = the usual), and the party's work in usual shares:", "",
          table(["the party", "the schedule", "a pool of 10 MH/s", "1 MH/s", "100 kH/s"],
                [[name, rule] + [alone(limit, rate, part, before) for rate in (1e7, 1e6, 1e5)] for name, part, before in
                 (("nobody", 0, 0), ("1 % of the rate, an hour", .01, 3_600), ("10 %, ten minutes", .1, 600),
                  ("10 %, an hour", .1, 3_600)) for rule, limit in (("without limit", False), ("**built**", True))]), "",
          f"({time.time() - t0:.0f} s)"]
    write("pause", "\n".join(md), data)


# ================================================================================================ ceiling

# Spacing, half-life, least hashes a block; "launch" is main up to its height 43,200.
CE_NETS = {"main": (60.0, 172_800.0, 65_537.0), "launch": (60.0, 3_600.0, 65_537.0), "testnet": (30.0, 1_800.0, 1_024.0)}
CE_RULES = (("neither", None, False), ("a day ahead at most", DAY, False), ("**both (built)**", DAY, True))


class MainTarget:
    """Main's hashes a block: they follow its rate by ASERT, and are never fewer than `least`."""

    def __init__(self, net, rate):
        self.spacing, self.half_life, self.least = CE_NETS[net]
        self.first, self.late = max(self.least, rate * self.spacing), 0.0

    def work(self):
        return max(self.least, self.first * 2.0 ** max(-1_000.0, min(1_000.0, -self.late / self.half_life)))

    def run(self, seconds, rate):
        """So many seconds in which others mine with `rate`, in their mean."""
        while seconds > 0:
            step = min(seconds, self.half_life / 20) if rate else seconds
            self.late += step - self.spacing * rate * step / self.work()
            seconds -= step


class CeilingChain:
    """Shares in a line beside a main chain, by design §5.3, in hashes and seconds: no latency, no uncles, and every share
    and block after its mean time or, with `rng`, after a drawn one. `ahead` is `A`, or None without that limit; with
    `free` a share whose schedule alone asks for more than main does moves the schedule on by nothing.
    A share's worth is the part of a main block it is; `per_worth` is what one brought against that, 1 = as much."""

    def __init__(self, net, pool, others=0.0, ahead=None, free=False, genesis=None, rng=None):
        self.main, self.others, self.rng = MainTarget(net, pool + others), others, rng
        self.genesis = max(PA_FLOOR * 10, (genesis or pool) * 10.0)
        self.behind = 1_800.0 * math.log2(self.genesis / (PA_FLOOR * 10))
        self.ahead, self.free = ahead, free
        self.t = self.latest = self.anchor = 0.0
        self.h, self.own = 1, self.genesis          # the best share's height, and what its schedule alone asked for
        self.times = deque([0.0], 11)
        self.window, self.inside, self.paid, self.worth = deque(), {}, {}, {}
        self.most_ahead, self.shares = 0.0, []       # (time, whether at the ceiling, tag)

    def asks(self):
        """What the schedule alone asks of the next share."""
        lag = self.latest - self.anchor - 10.0 * (self.h - 1)
        return max(PA_FLOOR * 10, self.genesis * 2.0 ** max(-1_000.0, min(1_000.0, -lag / 1_800.0)))

    def add(self, stamp, tag, header, side=False):
        """A share with this header time, whose own header asks for `header` hashes; `side`: not on the main chain."""
        asked = self.asks()
        w, ceiling, main = min(asked, header), asked > header, self.main.work()
        whole = sum(self.inside.values())
        for of, x in self.inside.items():
            if whole > 0:
                self.paid[of] = self.paid.get(of, 0.0) + (0.0 if side else min(1.0, w / main)) * x / whole
        self.inside[tag] = self.inside.get(tag, 0.0) + w
        self.worth[tag] = self.worth.get(tag, 0.0) + w / main
        self.window.append((w, tag))
        if len(self.window) > PA_WINDOW:
            old, of = self.window.popleft()
            self.inside[of] -= old
        if not side:
            self.main.late -= self.main.spacing * min(1.0, w / main)
        self.shares.append((self.t, ceiling, tag))
        # The schedule of the next one.
        latest = max(self.latest, stamp)
        self.anchor += max(0.0, latest - self.latest - 1_800.0) - (10.0 if ceiling and self.free else 0.0)
        self.latest = latest
        self.h += 1
        self.times.append(stamp)
        due = latest - 10.0 * (self.h - 1)
        self.anchor = max(self.anchor, due - self.behind)
        if self.ahead is not None:
            self.anchor = min(self.anchor, due + self.ahead)
        self.most_ahead = max(self.most_ahead, self.anchor - due)

    def per_worth(self, tag):
        return self.paid.get(tag, 0.0) / self.worth[tag] if self.worth.get(tag) else math.nan

    def run(self, until, rates, tag=None, stamp=None, side=()):
        """Mine until then with {party: hashes a second}. The parties in `side` name a main parent whose time is two hours
        ahead: a block on it takes 2^(7,200 / main's half-life) times fewer hashes, and is no block of the main chain."""
        draw = (lambda: self.rng.expovariate(1.0)) if self.rng else (lambda: 1.0)
        left = draw()                                   # of the hashes that the next share takes, in means
        while self.t < until:
            main, asked = self.main.work(), self.asks()
            headers = {p: max(self.main.least, main * 2.0 ** (-7_200.0 / self.main.half_life)) if p in side else main
                       for p in rates}
            speed = {p: r / min(asked, headers[p]) for p, r in rates.items() if r > 0}
            whole = sum(speed.values())
            # Main's target falls while nobody finds anything, so it is looked at again after a while.
            step = min(until - self.t, self.main.half_life / 20, left / whole if whole else math.inf)
            self.main.run(step, self.others)
            self.t += step
            left -= step * whole
            if left < 1e-9:
                who = self.rng.choices(list(speed), list(speed.values()))[0] if self.rng else next(iter(speed))
                self.add(stamp(who, self.t, self) if stamp else self.t, tag(who, self.t) if tag else who, headers[who],
                         who in side)
                left = draw()


def ce_last(c, start):
    """Hours from `start` to the last share at the ceiling."""
    return max([t - start for t, ceiling, tag in c.shares if ceiling and t > start and tag != "party"], default=0.0) / PA_HOUR


def ce_count(c, begin, end):
    return sum(begin < t <= end for t, _, _ in c.shares) / max(1.0, end - begin) * PA_HOUR


def ce_jump(net, part, times, ahead, free, seed, days=10):
    """The pool, `part` of the network, has `times` its rate from one moment on."""
    pool, start = 1e6, DAY
    c = CeilingChain(net, pool, pool / part - pool, ahead, free, rng=random.Random(seed))

    def tag(_, t):
        h = (t - start) / PA_HOUR
        return "older" if h <= -12 else "before" if h <= 0 else "first" if h <= 2 else "later" if h <= 48 else "end"
    c.run(start, {"": pool}, tag)
    c.run(start + days * DAY, {"": pool * times}, tag)
    over = ce_last(c, start)
    during = ce_count(c, start, start + max(1.0, over) * PA_HOUR)
    return over, c.most_ahead, during, c.per_worth("before"), c.per_worth("first"), c.per_worth("later")


def ce_push(net, part, rate, hours, ahead, free, seed):
    """A party with `rate` times the network's rate mines for `hours` on parents whose time is two hours ahead, and one main
    block in ten of its own to have such a parent."""
    network, start = 1e6, DAY
    pool, end = part * network, start + hours * PA_HOUR
    c = CeilingChain(net, pool, network - pool, ahead, free, rng=random.Random(seed))

    def tag(who, t):
        h = (t - start) / PA_HOUR
        return who or ("older" if h <= -12 else "before" if h <= 0 else "during" if t <= end else "after")
    c.run(start, {"": pool}, tag)
    parents = network / 9                           # a tenth of all blocks
    c.others += parents
    c.run(end, {"": pool, "party": max(0.0, rate * network - parents)}, tag, side=("party",))
    c.others -= parents
    c.run(end + 3 * DAY, {"": pool}, tag)
    over = ce_last(c, end)
    return (over, c.most_ahead, ce_count(c, start - 12 * PA_HOUR, start), ce_count(c, end, end + max(1.0, over) * PA_HOUR),
            c.per_worth("before"), c.per_worth("during"), c.per_worth("after"), c.per_worth("party"))


def ce_pause(net, hours, ahead, free):
    """`pa_pause` for a pool that is all of the network, with 1 MH/s."""
    pool, begin = 1e6, 3 * PA_WINDOW * 10.0
    end = begin + hours * PA_HOUR
    c = CeilingChain(net, pool, 0.0, ahead, free)

    def tag(_, t):
        if t <= begin:
            return "before" if t > begin - PA_WINDOW * 10.0 else "older"
        return "first" if t <= end + PA_HOUR else "later"
    c.run(begin, {"": pool}, tag)
    c.run(end, {}, tag)
    c.run(end + 40 * PA_HOUR, {"": pool}, tag)
    return c.per_worth("before"), c.per_worth("first"), ce_last(c, end)


def ce_weak(net, low, days, high, ahead, free):
    """`pa_weak` for a pool that is all of the network: shares of the first day, the shortest window in minutes, and hours
    until the last share at the ceiling."""
    c, start = CeilingChain(net, low, 0.0, ahead, free, genesis=1.0), days * DAY
    c.run(start, {"": low})
    c.run(start + 3 * DAY, {"": high})
    times = [t for t, _, _ in c.shares if t > start]
    window = min((b - a for a, b in zip(times, times[PA_WINDOW:])), default=math.nan)
    return sum(t <= start + DAY for t in times), window / 60, ce_last(c, start)


def ce_alone(net, pool, part, before, ahead, free):
    """`pa_alone` for a pool that is all of the network."""
    begin = 3 * PA_WINDOW * 10.0
    end = begin + 12 * PA_HOUR
    c = CeilingChain(net, pool, 0.0, ahead, free)

    def tag(who, t):
        if who:
            return "alone"
        return "older" if t <= begin - PA_WINDOW * 10.0 else "before" if t <= begin else \
            "first" if t <= end + PA_HOUR else "later"

    def steps(who, t, c):
        return max(sorted(c.times)[len(c.times) // 2] + 1, min(t + 60, c.latest + 1_800)) if who else t
    c.run(begin, {"": pool}, tag)
    c.run(end - before, {}, tag)
    c.run(end, {"party ": part * pool}, tag, steps)
    c.run(end + 40 * PA_HOUR, {"": pool}, tag)
    return c.per_worth("before"), c.per_worth("alone"), c.per_worth("first"), ce_last(c, end)


def exp_ceiling(runs, seed):
    """What the two limits at the hard end do (design §5.3): the schedule is a day ahead at most, and a share at the ceiling
    does not move it on."""
    t0 = time.time()
    data = dict(jump=[], push=[], pause=[], weak=[], alone=[])

    def cells(key, case, cell):
        row = [case]
        for name, ahead, free in CE_RULES:
            text, value = cell(ahead, free)
            data[key].append(dict(case=case, rule=name.strip("*"), value=value))
            row.append(text)
        return row

    def mean(rows):
        return [sum(v) / len(v) if (v := [r[i] for r in rows if not math.isnan(r[i])]) else math.nan
                for i in range(len(rows[0]))]

    def jump(net, part, times):
        def cell(ahead, free):
            v = mean([ce_jump(net, part, times, ahead, free, run_seed(seed, "jump", net, part, times, r)) for r in range(runs)])
            return f"{v[0]:.1f} h, {v[1]:,.0f} s, {v[2]:.0f} / {v[3]:.2f}, {v[4]:.2f}, {v[5]:.2f}", v
        return cell

    def push(net, part, rate, hours):
        def cell(ahead, free):
            v = mean([ce_push(net, part, rate, hours, ahead, free, run_seed(seed, "push", net, part, rate, hours, r))
                      for r in range(runs)])
            return f"{v[0]:.1f} h, {v[1]:,.0f} s, {v[3]:.0f} / {v[4]:.2f}, {v[5]:.2f}, {v[6]:.2f}, {v[7]:.2f}", v
        return cell

    def pause(net, hours):
        def cell(ahead, free):
            v = ce_pause(net, hours, ahead, free)
            return f"{100 * v[0]:.0f} %, {v[1]:.2f}, {v[2]:.1f} h", v
        return cell

    def weak(net, low, days, high):
        def cell(ahead, free):
            v = ce_weak(net, low, days, high, ahead, free)
            return f"{v[0]:,}, {v[1]:,.0f} min, {v[2]:.1f} h", v
        return cell

    def alone(net, pool, part, before):
        def cell(ahead, free):
            v = ce_alone(net, pool, part, before, ahead, free)
            return f"{100 * v[0]:.0f} %, {v[1]:.2f}, {v[2]:.2f}, {v[3]:.1f} h", v
        return cell
    head = [name for name, _, _ in CE_RULES]
    md = ["## Where main's target is easier than the schedule's", "",
          "One line of shares beside a main chain whose target follows its rate by ASERT, no latency. Pay is what a share "
          "brought against the part of a main block that it is (1 = as much as alone). The columns say which of the two "
          f"limits of design §5.3 hold. `launch` is main up to its height 43,200, where the half-life is an hour. Base seed {seed}.",
          "", f"The rate of a pool grows from one moment on: hours until its last share that has to be a main block, how far the "
          f"schedule was ahead at most, shares an hour until then / pay of the 12 hours before, of the first 2 hours after and "
          f"of the next 46. Mean of {runs} runs:", "",
          table(["network, the pool's part of it, its rate"] + head,
                [cells("jump", f"{net}, {100 * part:.0f} %, × {times}", jump(net, part, times))
                 for net in ("main", "launch", "testnet") for part in (1.0, .3) for times in (10, 30, 100)]), "",
          "A party mines on main parents whose time is two hours ahead, so its shares are blocks at a lower target, but not on "
          "the main chain: the same, counted from its end, / pay of the pool in the 12 hours before, meanwhile and after, and "
          f"of the party. Mean of {runs} runs:", "",
          table(["network, the pool's part, the party's rate, for"] + head,
                [cells("push", f"{net}, {100 * part:.0f} %, {rate:g} × the network, {hours} h", push(net, part, rate, hours))
                 for net, parts in (("testnet", (1.0, .3, .1)), ("launch", (1.0, .1)), ("main", (1.0,))) for part in parts
                 for rate, hours in ((.3, 12), (.5, 12), (1.0, 3), (1.0, 12))]), "",
          "The tables of the `pause` experiment for a pool that is all of its network, 1 MH/s where no rate is given. It stops "
          "and comes back: pay of the 12 hours before, of the first hour after, and hours until the last share that has to be "
          "a main block:", "",
          table(["network, pause"] + head,
                [cells("pause", f"{net}, {h} h", pause(net, h)) for net in ("main", "testnet") for h in (1, 6, 12, 24)]), "",
          "It is weaker than the floor, and then stronger: shares of the first day after, the shortest time of a window, and "
          "the same hours:", "",
          table(["network, rate before, for, rate after"] + head,
                [cells("weak", f"{net}, {low / 1e3:g} kH/s, {days:g} days, {high / 1e3:,.0f} kH/s", weak(net, low, days, high))
                 for net in ("main", "testnet") for low, days, high in ((2e3, .5, 1e5), (2e3, 7, 1e5), (2e3, 21, 1e6))]), "",
          "It stops for 12 hours, and a party is back a little earlier, alone: pay of the 12 hours before, of the party, of the "
          "first hour after, and the same hours:", "",
          table(["network, the pool, the party"] + head,
                [cells("alone", f"{net}, {pool / 1e6:g} MH/s, {name}", alone(net, pool, part, before))
                 for net in ("main", "testnet") for pool in (1e7, 1e6, 1e5) for name, part, before in
                 (("1 % for an hour", .01, 3_600), ("10 % for an hour", .1, 3_600))]), "",
          f"({time.time() - t0:.0f} s)"]
    write("ceiling", "\n".join(md), data)


EXPERIMENTS = {"latency": (exp_latency, 4), "kwindow": (exp_kwindow, 5), "selfish": (exp_selfish, 8),
               "stubborn": (exp_stubborn, 8), "forkrule": (exp_forkrule, 6), "grinding": (exp_grinding, 4),
               "parentgrind": (exp_parentgrind, 4), "withholding": (exp_withholding, 8), "asert": (exp_asert, 3),
               "forkstart": (exp_forkstart, 6), "pause": (exp_pause, 6), "ceiling": (exp_ceiling, 4)}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("name", choices=sorted(EXPERIMENTS) + ["all"])
    ap.add_argument("--runs", type=int, help="runs per configuration (default: per experiment)")
    ap.add_argument("--seed", type=int, default=20261220)
    a = ap.parse_args()
    names = sorted(EXPERIMENTS) if a.name == "all" else [a.name]
    for n in names:
        fn, default_runs = EXPERIMENTS[n]
        fn(a.runs or default_runs, a.seed)


if __name__ == "__main__":
    main()
