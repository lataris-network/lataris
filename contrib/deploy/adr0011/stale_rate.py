#!/usr/bin/env python3
"""ADR 0011's stale-rate measurement on the testnet's three seed nodes, run from the operator's machine.

ADR 0011 (docs/adr/0011-one-minute-blocks.md) stays proposed until "on a three-continent testnet the
measured stale rate is below 2 %". This script measures it on the three seeds with the method and the
definitions of scripts/propagation.py (imported from there), on real links instead of emulated ones.

  preflight  each seed answers over SSH (root, or passwordless sudo); it runs lataris-node.service and no
             faucet, explorer, wallet or pool unit; the three nodes are on the devnet network (the testnet)
             with its genesis, out of initial sync and at the same tip, connected to each other; their
             clocks are NTP-synchronised within --max-clock-offset-ms; the address is a testnet address;
             ltr-miner's benchmark on each seed (--bench-secs) gives the threads for --threads balance.
  run        preflight, then on each seed two transient systemd units (stale_rate_remote.sh):
               ltr-adr0011-miner-<run>   ltr-miner on the seed's node, at idle CPU priority so the node is
                                         never slowed by it, with a coinbase tag naming the seed;
               ltr-adr0011-events-<run>  the node's /events stream (block, disconnect), each event stamped
                                         with the seed's own NTP clock.
             It waits --duration, stops the miners, waits --settle seconds for the last blocks, stops the
             recorders, then collects and computes. Ctrl-C, SIGTERM or SIGHUP stops the miners at once and
             still collects what was recorded (a second Ctrl-C skips the settling). If this machine goes
             away, both units end by themselves 30 minutes after the planned end.
  collect    collect and compute again for a run whose collection failed (--out of that run).
  analyse    compute again from a run's raw.json (--out of that run).
  stop       stop every ltr-adr0011 unit on the seeds and delete their secrets (after a crash).

What is measured. For each block on the final chain that a seed mined in the window: the time from its
miner's node connecting it to each other seed's node connecting it (a block event that extends that node's
chain; blocks connected during a reorganisation are not arrivals). That is propagation.py's delay d_mi, the
time node i keeps mining on the old tip. From these, as propagation.py: delay median/mean/p90/max, the
slowest node per round, the expected stale rate with equal shares and work-weighted (shares: the blocks
each seed found), at 30 s (the testnet's spacing), 60, 150 and 600 s. Also counted directly: stale blocks
(connected by some seed, not on the final chain) over all blocks found in the window, with a one-sided 95 %
upper bound, and ADR 0011's own formula 1 - exp(-d/T) with d the median slowest node per round. The first
--warmup of mining is left out: the testnet's difficulty (ASERT, half-life 30 minutes) needs that long to
follow the hash rate the seeds add.

Nothing here changes consensus or a node's settings: nodes are read with a fixed list of read-only RPC
methods and get blocks from their own miner. Only the hosts in --seeds are contacted.

  python3 -I contrib/deploy/adr0011/stale_rate.py preflight [--seeds A,B,C] [--ssh-user USER]
  python3 -I contrib/deploy/adr0011/stale_rate.py run --address tlt1... [--duration 7h] [--warmup 1h]
          [--threads balance|auto|N|N,N,N] [--regions EU,US,AS] [--out DIR] [--dry-run]
  python3 -I contrib/deploy/adr0011/stale_rate.py collect --out DIR
  python3 -I contrib/deploy/adr0011/stale_rate.py analyse --out DIR
  python3 -I contrib/deploy/adr0011/stale_rate.py stop
"""

import argparse
import concurrent.futures
import datetime
import hashlib
import importlib.util
import ipaddress
import json
import math
import re
import shlex
import signal
import socket
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent.parent
HELPER = HERE / "stale_rate_remote.sh"
REMOTE_DIR = "/var/tmp/ltr-adr0011"
REMOTE_HELPER = REMOTE_DIR + "/stale_rate_remote.sh"


def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


# stale_equal, stale_weighted and SPACINGS: the same definitions as the emulated measurement.
propagation = _load("propagation", ROOT / "scripts" / "propagation.py")

NETWORK = "devnet"
DEVNET_GENESIS = "dbcd246cb4b8a7b5b1858684ec328938f49e3db4377e05397bdfd246aaeb9f66"
DEVNET_SPACING = 30
SPACINGS = [DEVNET_SPACING] + list(propagation.SPACINGS)
CRITERION = 0.02
RPC_PORT = 47432
# The only methods this script sends to a node.
READ_ONLY = frozenset({"getblockchaininfo", "getnetworkinfo", "getpeerinfo", "gethealth", "validateaddress",
                       "getblockhash", "getblock", "getblockcount", "getbestblockhash"})
UNITS_NOT_HERE = ("lataris-faucet", "lataris-explorer", "lataris-walletd", "lataris-pool")
BACKSTOP_S = 1800
EMULATED = "0.19 % warm, 0.48 % cold (6 emulated nodes, full 1.55 M WU blocks, ADR 0011)"


class RemoteError(Exception):
    pass


class RpcFailure(Exception):
    pass


# ---- pure parts (stale_rate_test.py) ------------------------------------------------------------

def parse_duration(text):
    """'7h', '90m', '1h30m', '45s' or plain seconds, to seconds."""
    text = str(text).strip()
    if re.fullmatch(r"\d+", text):
        return int(text)
    parts = re.findall(r"(\d+)([hms])", text)
    if not parts or "".join(a + b for a, b in parts) != text:
        raise ValueError(f"not a duration: {text!r} (use e.g. 7h, 90m, 1h30m, 3600)")
    return sum(int(a) * {"h": 3600, "m": 60, "s": 1}[b] for a, b in parts)


def parse_sections(text):
    """The helper's sysinfo: '@@ name' lines, each followed by that section's raw output."""
    out, name = {}, None
    for line in text.splitlines():
        if line.startswith("@@ "):
            name = line[3:].strip()
            out[name] = ""
        elif name is not None:
            out[name] += line + "\n"
    return out


def _kv(text):
    return dict(line.split("=", 1) for line in text.splitlines() if "=" in line)


UNIT_S = {"ns": 1e-9, "us": 1e-6, "µs": 1e-6, "ms": 1e-3, "s": 1.0}


def parse_ntp(sections):
    """The clock's state: chrony's tracking report if chrony runs, else systemd-timesyncd's.
    offset_s: the system clock minus NTP time as the daemon estimates it; root_distance_s: half the root
    delay plus the root dispersion (offset + root distance bounds the clock's error)."""
    ntp = _kv(sections.get("ntp", ""))
    synced = {"yes": True, "no": False}.get(ntp.get("NTPSynchronized"))
    out = {"synchronized": synced, "source": None, "offset_s": None, "root_distance_s": None}
    rows = [r for r in sections.get("chrony", "").splitlines() if r.strip()]
    if rows:
        f = rows[0].split(",")
        if len(f) >= 14:
            try:
                out.update(source="chrony", offset_s=float(f[4]),
                           root_distance_s=float(f[10]) / 2 + float(f[11]), leap=f[13])
                if synced is None:
                    out["synchronized"] = f[13] == "Normal"
                return out
            except ValueError:
                pass
    ts = sections.get("timesync", "")
    m = re.search(r"^\s*Offset:\s*([+-]?[\d.]+)\s*(ns|us|µs|ms|s)\b", ts, re.M)
    if m:
        out.update(source="timesyncd", offset_s=float(m[1]) * UNIT_S[m[2]])
    m = re.search(r"^\s*Root distance:\s*([\d.]+)\s*(ns|us|µs|ms|s)\b", ts, re.M)
    if m:
        out["root_distance_s"] = float(m[1]) * UNIT_S[m[2]]
    return out


def parse_sysinfo(text):
    s = parse_sections(text)
    try:
        nproc = int(s.get("nproc", "").strip() or 0)
    except ValueError:
        nproc = 0
    return {
        "helper_sha256": s.get("helper", "").strip(),
        "bash": s.get("bash", "").strip(),
        "hostname": s.get("hostname", "").strip(),
        "addresses": s.get("addresses", "").split(),
        "nproc": nproc,
        "tools": _kv(s.get("tools", "")),
        "versions": s.get("versions", "").strip(),
        "units": _kv(s.get("units", "")),
        "leftover": [r.split()[0] for r in s.get("leftover", "").splitlines() if r.strip()],
        "miners": [r.split() for r in s.get("miners", "").splitlines() if r.strip()],
        "clock": parse_ntp(s),
        "node_env": s.get("node_env", "").strip(),
    }


SI = {"": 1.0, "k": 1e3, "M": 1e6, "G": 1e9, "T": 1e12, "P": 1e15, "E": 1e18}


def parse_bench(text):
    """ltr-miner --bench: '7 threads: 12.34 MH/s (1.76 MH/s per thread)' -> (7, 12.34e6, 1.76e6)."""
    m = re.search(r"(\d+) threads: ([\d.]+)(?: ([kMGTPE]))?H/s \(([\d.]+)(?: ([kMGTPE]))?H/s per thread\)", text)
    if not m:
        return None
    return int(m[1]), float(m[2]) * SI[m[3] or ""], float(m[4]) * SI[m[5] or ""]


def balance_threads(per_thread, max_threads):
    """Threads per seed so that each seed's hash rate is about the slowest seed's full rate."""
    target = min(r * m for r, m in zip(per_thread, max_threads))
    return [max(1, min(m, round(target / r))) for r, m in zip(per_thread, max_threads)]


def peer_ip(addr):
    """'1.2.3.4:47433' or '[2001:db8::1]:47433' to an address (IPv4-mapped IPv6 as IPv4); None otherwise."""
    if addr.startswith("["):
        host = addr[1:addr.find("]")]
    elif addr.count(":") == 1:
        host = addr.rsplit(":", 1)[0]
    else:
        host = addr
    try:
        ip = ipaddress.ip_address(host)
    except ValueError:
        return None
    if ip.version == 6 and ip.ipv4_mapped:
        ip = ip.ipv4_mapped
    return ip


def seed_links(peerinfos, addresses):
    """Which seeds are connected to which, from each seed's getpeerinfo. `addresses`: per seed, the
    addresses it may connect from. Returns {(i, j) with i < j: {"connected", "rtt_s"}}; rtt_s is the
    smallest ping time either side measured (None before the first ping)."""
    addrs = [{peer_ip(a) for a in s} - {None} for s in addresses]
    n = len(addrs)
    links = {(i, j): {"connected": False, "rtt_s": None} for i in range(n) for j in range(i + 1, n)}
    for i, peers in enumerate(peerinfos):
        for p in peers or []:
            ip = peer_ip(p.get("addr", ""))
            for j in range(n):
                if j == i or ip not in addrs[j]:
                    continue
                link = links[(min(i, j), max(i, j))]
                if p.get("handshake"):
                    link["connected"] = True
                ping = p.get("pingtime")
                if ping and (link["rtt_s"] is None or ping < link["rtt_s"]):
                    link["rtt_s"] = ping
    return links


def parse_events(text):
    """The events unit's log: [(time, kind, hash, height)]; kind is block, disconnect, lagged (height:
    the count missed), connect or eof (hash and height None). Lines that do not parse are skipped."""
    out = []
    for line in text.splitlines():
        parts = line.split(" ", 2)
        try:
            t = float(parts[0])
        except ValueError:
            continue
        kind = parts[1] if len(parts) > 1 else ""
        try:
            if kind in ("block", "disconnect") and len(parts) == 3:
                d = json.loads(parts[2])
                out.append((t, kind, str(d["hash"]), int(d["height"])))
            elif kind == "lagged" and len(parts) == 3:
                out.append((t, kind, None, int(json.loads(parts[2]).get("missed", 0))))
            elif kind in ("connect", "eof"):
                out.append((t, kind, None, None))
        except (ValueError, KeyError, TypeError, AttributeError):
            continue
    return out


def arrivals(events):
    """One node's view. fresh: hash -> the time the node connected it as a new best height (an arrival:
    the moment it stopped mining on the old tip). seen: hash -> (first connect time, height), arrivals and
    reorganisations alike. reorgs: the depth (blocks disconnected) of each reorganisation. lagged: events
    the node's stream dropped; gaps: reconnections of the recorder (events in between are missing)."""
    fresh, seen, reorgs = {}, {}, []
    best, run, lagged, gaps, connects = None, 0, 0, 0, 0
    for t, kind, h, height in events:
        if kind == "block":
            if run:
                reorgs.append(run)
                run = 0
            seen.setdefault(h, (t, height))
            if best is None or height > best:
                fresh.setdefault(h, t)
                best = height
        elif kind == "disconnect":
            run += 1
        elif kind == "lagged":
            lagged += height or 0
        elif kind == "connect":
            connects += 1
    if run:
        reorgs.append(run)
    gaps = max(0, connects - 1)
    return {"fresh": fresh, "seen": seen, "reorgs": reorgs, "lagged": lagged, "gaps": gaps}


NOT_ACCEPTED = re.compile(r"^(\d+(?:\.\d+)?) .*block not accepted height=(\d+) hash=([0-9a-f]{64}) "
                          r"result=\"?([^\"\s]+)", re.M)


def miner_not_accepted(log):
    """Blocks a seed's miner found that its node did not take as its tip, from the miner's journal
    (short-unix): [(time, height, hash, result)]. "inconclusive" is a valid block the node keeps on a side
    branch: its node had switched to another block at that height first, so no event shows it."""
    return [(float(m[1]), int(m[2]), m[3], m[4]) for m in NOT_ACCEPTED.finditer(log or "")]


def agreed_height(chains, start_height):
    """The highest height up to which every seed's active chain (height -> hash) is the same."""
    h = start_height
    while all((h + 1) in c for c in chains) and len({c[h + 1] for c in chains}) == 1:
        h += 1
    return h


def miner_of(coinbase_hex, tags):
    """Which seed's tag starts the coinbase data (ltr-miner puts tag || worker || extranonce there)."""
    if not coinbase_hex:
        return None
    for k, tag in enumerate(tags):
        if coinbase_hex.lower().startswith(tag.encode().hex()):
            return k
    return None


def _log_binom_pmf(i, n, p):
    return (math.lgamma(n + 1) - math.lgamma(i + 1) - math.lgamma(n - i + 1)
            + i * math.log(p) + (n - i) * math.log1p(-p))


def binom_cdf(k, n, p):
    """P(X <= k) for X ~ Binomial(n, p)."""
    if p <= 0:
        return 1.0
    if p >= 1:
        return 1.0 if k >= n else 0.0
    return min(1.0, sum(math.exp(_log_binom_pmf(i, n, p)) for i in range(0, k + 1)))


def upper_bound(k, n, alpha=0.05):
    """One-sided Clopper-Pearson upper bound: the p at which seeing k or fewer in n has probability alpha."""
    if n <= 0:
        return 1.0
    if k >= n:
        return 1.0
    lo, hi = k / n, 1.0
    for _ in range(200):
        mid = (lo + hi) / 2
        if binom_cdf(k, n, mid) > alpha:
            lo = mid
        else:
            hi = mid
    return (lo + hi) / 2


def _num(x, nd=6):
    return None if x is None or (isinstance(x, float) and math.isnan(x)) else round(x, nd)


def analyse(raw):
    """Every figure of the result from the collected data (raw.json). Pure: no network, no clock."""
    seeds = raw["seeds"]
    n = len(seeds)
    labels = [s["label"] for s in seeds]
    tags = [s["tag"] for s in seeds]
    per = [arrivals(parse_events(t)) for t in raw["events"]]
    start_h = int(raw["start_height"])
    chains = [{int(h): v for h, v in c.items()} for c in raw["chains"]]
    blocks = raw.get("blocks", {})
    agreed = agreed_height(chains, start_h)
    main = {h: chains[0][h] for h in range(start_h + 1, agreed + 1)}

    def when(b):
        times = [p["seen"][b][0] for p in per if b in p["seen"]]
        if times:
            return min(times)
        t = blocks.get(b, {}).get("time")
        return float(t) if t is not None else None

    t_lo = float(raw["started_at"]) + float(raw.get("warmup_s", 0))
    t_hi = float(raw["stopped_at"])
    window = [h for h, b in main.items() if when(b) is not None and t_lo <= when(b) <= t_hi]
    result = {"run": raw.get("run"), "nodes": n, "seeds": labels, "regions": [s.get("region") for s in seeds],
              "criterion": CRITERION, "network": raw.get("network", NETWORK),
              "testnet_spacing_s": DEVNET_SPACING,
              "window": {"from": t_lo, "to": t_hi, "start_height": start_h, "agreed_height": agreed}}
    if not window:
        result["reading"] = "inconclusive"
        result["reading_why"] = "no block on the final chain was found inside the measured window"
        return result
    lo, hi = min(window), max(window)
    result["window"].update(first_height=lo, last_height=hi)

    heights = {}
    for p in per:
        for b, (_, height) in p["seen"].items():
            heights.setdefault(b, height)
    stale = sorted(b for b, h in heights.items() if lo <= h <= hi and main.get(h) != b)
    unresolved = sorted(b for b, h in heights.items() if h > agreed)
    # A seed's own blocks its node never connected (see miner_not_accepted): stale, and its miner's.
    unseen, not_accepted = {}, {}
    for k, log in enumerate(raw.get("miner_logs") or []):
        for _, h, b, res in miner_not_accepted(log):
            not_accepted[res] = not_accepted.get(res, 0) + 1
            if res == "inconclusive" and lo <= h <= hi and main.get(h) != b and b not in heights:
                unseen[b] = k

    found = [0] * n
    found_stale = [0] * n
    other = {"main": 0, "stale": 0, "unknown": 0}
    for h in range(lo, hi + 1):
        cb = blocks.get(main[h], {}).get("coinbase")
        m = miner_of(cb, tags)
        if m is not None:
            found[m] += 1
        else:
            other["main" if cb else "unknown"] += 1
    for b in stale:
        cb = blocks.get(b, {}).get("coinbase")
        m = miner_of(cb, tags)
        if m is not None:
            found[m] += 1
            found_stale[m] += 1
        else:
            other["stale" if cb else "unknown"] += 1
    for b, m in unseen.items():
        found[m] += 1
        found_stale[m] += 1
    stale = stale + sorted(unseen)
    total_found = sum(found)
    shares = [f / total_found for f in found] if total_found else [1 / n] * n

    rounds, incomplete, negative = [], 0, 0
    for h in range(lo, hi + 1):
        b = main[h]
        m = miner_of(blocks.get(b, {}).get("coinbase"), tags)
        if m is None:
            continue
        t0 = per[m]["fresh"].get(b)
        ts = {i: per[i]["fresh"].get(b) for i in range(n) if i != m}
        if t0 is None or any(t is None for t in ts.values()):
            incomplete += 1
            continue
        delays = {}
        for i, t in ts.items():
            d = t - t0
            if d < 0:
                negative += 1
            delays[str(i)] = round(max(d, 0.0), 6)
        rounds.append({"height": h, "hash": b, "miner": m, "delays": delays})

    all_d = [v for r in rounds for v in r["delays"].values()]
    spread = [max(r["delays"].values()) for r in rounds]
    if all_d:
        q = statistics.quantiles(all_d, n=10) if len(all_d) > 1 else [all_d[0]] * 9
        result["delay_s"] = {"median": _num(statistics.median(all_d)), "mean": _num(statistics.mean(all_d)),
                             "p90": _num(q[8]), "max": _num(max(all_d))}
        result["slowest_node_per_round_s"] = {"median": _num(statistics.median(spread)),
                                              "max": _num(max(spread))}
        equal = {str(t): _num(propagation.stale_equal(rounds, n, t), 8) for t in SPACINGS}
        weighted, unmeasured = {}, []
        for t in SPACINGS:
            w, unmeasured = propagation.stale_weighted(rounds, shares, t)
            weighted[str(t)] = _num(w, 8)
        adr = {str(t): _num(1 - math.exp(-statistics.median(spread) / t), 8) for t in SPACINGS}
    else:
        result["delay_s"] = result["slowest_node_per_round_s"] = None
        equal = weighted = adr = {str(t): None for t in SPACINGS}
        unmeasured = [m for m in range(n) if shares[m] > 0]
    result.update(stale_rate_equal_shares=equal, stale_rate_work_weighted=weighted,
                  stale_rate_adr_formula=adr, miners_without_rounds=unmeasured,
                  shares=[round(s, 6) for s in shares], rounds=len(rounds), incomplete_rounds=incomplete,
                  negative_delays=negative)

    pairs = {}
    for r in rounds:
        for i, d in r["delays"].items():
            pairs.setdefault(f"{labels[r['miner']]}->{labels[int(i)]}", []).append(d)
    result["delay_by_pair_s"] = {k: {"median": _num(statistics.median(v)), "n": len(v)}
                                 for k, v in sorted(pairs.items())}

    k = len(stale)
    total = (hi - lo + 1) + k
    first, last = when(main[lo]), when(main[hi])
    interval = (last - first) / (hi - lo) if hi > lo else None
    rate = k / total
    upper = upper_bound(k, total)
    scale = interval / 60 if interval else None
    result["observed"] = {
        "blocks_main": hi - lo + 1, "blocks_stale": k, "stale_rate": _num(rate, 8),
        "stale_rate_upper95": _num(upper, 8), "mean_interval_s": _num(interval, 3),
        "stale_rate_at_60s_first_order": _num(rate * scale, 8) if scale else None,
        "upper95_at_60s_first_order": _num(upper * scale, 8) if scale else None,
        "found_by_seed": found, "stale_by_seed": found_stale, "found_by_others": other,
        "stale_hashes": stale, "stale_never_connected": len(unseen), "miner_not_accepted": not_accepted,
        "unresolved_at_end": unresolved,
    }
    result["reorgs"] = {labels[i]: {"count": len(p["reorgs"]), "deepest": max(p["reorgs"], default=0),
                                    "lagged_events": p["lagged"], "recorder_gaps": p["gaps"]}
                        for i, p in enumerate(per)}
    addresses = raw.get("addresses") or [[] for _ in range(n)]
    links = seed_links(raw.get("peers_end") or [[] for _ in range(n)], addresses)
    result["measured_ping_s"] = {f"{labels[i]}-{labels[j]}": _num(v["rtt_s"]) for (i, j), v in links.items()}
    result["seeds_connected_at_end"] = all(v["connected"] for v in links.values())
    offsets = [c.get("offset_s") for c in (raw.get("clocks_end") or []) + (raw.get("clocks_start") or [])
               if c and c.get("offset_s") is not None]
    result["clock"] = {"max_abs_offset_s": _num(max((abs(o) for o in offsets), default=None)),
                       "start": raw.get("clocks_start"), "end": raw.get("clocks_end")}
    result["miner_summary"] = raw.get("miner_summary")
    result["interrupted"] = bool(raw.get("interrupted"))
    result["incidents"] = raw.get("incidents", [])
    result["reading"], result["reading_why"] = reading(result)
    result["detail"] = rounds
    return result


def reading(result):
    """How the figures stand against ADR 0011's 2 % criterion. Says how they read, not what to decide."""
    o = result["observed"]
    r60 = o.get("stale_rate_at_60s_first_order")
    u60 = o.get("upper95_at_60s_first_order")
    w60 = result["stale_rate_work_weighted"].get("60")
    if r60 is None or w60 is None:
        return "inconclusive", "too few blocks or no complete round: no 60 s figure"
    if r60 >= CRITERION or w60 >= CRITERION:
        return "above", "a 60 s figure is at or above 2 %"
    if u60 < CRITERION:
        return "below", "the counted rate's 95 % upper bound and the model are both below 2 % at 60 s"
    return "inconclusive", "the model is below 2 % but the counted rate's 95 % upper bound is not: run longer"


def pct(x, nd=2):
    return "n/a" if x is None else f"{x * 100:.{nd}f} %"


def ms(x):
    return "n/a" if x is None else f"{x * 1000:.0f} ms"


def utc(t):
    return datetime.datetime.fromtimestamp(t, datetime.timezone.utc).strftime("%Y-%m-%d %H:%M UTC")


def summary(result):
    """A short Markdown summary of a result."""
    lines = [f"# ADR 0011 stale-rate measurement, run {result.get('run')}", ""]
    names = [f"{s} ({r})" if r else s for s, r in zip(result["seeds"], result["regions"])]
    w = result["window"]
    lines.append(f"Seeds: {', '.join(names)}. Measured window: {utc(w['from'])} to {utc(w['to'])}.")
    if "observed" not in result:
        lines += ["", f"**Reading: {result['reading']}** ({result['reading_why']})."]
        return "\n".join(lines) + "\n"
    o = result["observed"]
    lines.append(f"Heights {w['first_height']} to {w['last_height']}: {o['blocks_main']} blocks on the final "
                 f"chain, {o['blocks_stale']} stale ({o['stale_never_connected']} of them known only from their "
                 f"miner's log); mean interval {o['mean_interval_s']} s (the testnet aims at "
                 f"{DEVNET_SPACING} s). Blocks found per seed: {o['found_by_seed']}; by other miners: "
                 f"{o['found_by_others']['main'] + o['found_by_others']['stale']}.")
    lines += ["", "| Figure | Value |", "|---|---|"]
    lines.append(f"| Stale blocks counted, at the testnet's {o['mean_interval_s']} s blocks | {o['blocks_stale']} of "
                 f"{o['blocks_main'] + o['blocks_stale']} = {pct(o['stale_rate'])} (95 % upper bound "
                 f"{pct(o['stale_rate_upper95'])}) |")
    lines.append(f"| The same at 60 s blocks, first order (x interval / 60) | "
                 f"{pct(o['stale_rate_at_60s_first_order'])} (95 % upper bound "
                 f"{pct(o['upper95_at_60s_first_order'])}) |")
    lines.append(f"| Expected at 60 s, work-weighted (propagation.py) | "
                 f"{pct(result['stale_rate_work_weighted']['60'])} |")
    lines.append(f"| Expected at 60 s, equal shares (propagation.py) | "
                 f"{pct(result['stale_rate_equal_shares']['60'])} |")
    s = result["slowest_node_per_round_s"]
    lines.append(f"| ADR 0011's formula at 60 s, 1 - e^(-d/T), d = median slowest node "
                 f"({ms(s['median'] if s else None)}) | {pct(result['stale_rate_adr_formula']['60'])} |")
    lines.append(f"| Emulated, for comparison | {EMULATED} |")
    lines.append(f"| ADR 0011's exit criterion | below {pct(CRITERION, 0)} at 60 s blocks |")
    d = result["delay_s"]
    if d:
        lines += ["", f"Delay to a node over {result['rounds']} rounds: median {ms(d['median'])}, p90 {ms(d['p90'])}, "
                      f"max {ms(d['max'])}; slowest node per round: median {ms(s['median'])}, max {ms(s['max'])}. "
                      f"Incomplete rounds left out: {result['incomplete_rounds']}; negative delays (clock error) "
                      f"counted as 0: {result['negative_delays']}."]
    lines.append("Round trips between seeds (getpeerinfo): "
                 + ", ".join(f"{k} {ms(v)}" for k, v in result["measured_ping_s"].items()) + ".")
    lines.append(f"Largest clock offset reported by NTP: {ms(result['clock']['max_abs_offset_s'])}.")
    by = ", ".join(f"{k}: {v['count']} (deepest {v['deepest']})" for k, v in result["reorgs"].items())
    lines.append(f"Reorganisations per seed: {by}.")
    if result["interrupted"]:
        lines.append("The run was interrupted: the window is shorter than planned.")
    for i in result["incidents"]:
        lines.append(f"Incident: {i}")
    lines += ["", f"**Reading: {result['reading']}** ({result['reading_why']}). ADR 0011's decision is the "
                  "maintainers'; this is a measurement, not that decision."]
    return "\n".join(lines) + "\n"


def evaluate_preflight(labels, infos, rpcs, benches, *, network, genesis, max_offset_s, address,
                       local_sha, extra_addresses):
    """Checks on what each seed reported. Returns {"ok", "checks": [(level, seed, message)], ...}."""
    checks = []

    def add(level, seed, msg):
        checks.append((level, seed, msg))

    n = len(labels)
    chain_info = [None] * n
    peers = [None] * n
    for k, (label, info, r) in enumerate(zip(labels, infos, rpcs)):
        tools = info["tools"]
        for t in ("curl", "systemd-run", "journalctl", "runuser", "timeout", "ltr-miner"):
            if not tools.get(t):
                add("fail", label, f"{t} is not installed" + (" (apt install curl)" if t == "curl" else ""))
        if not info["bash"] or int(info["bash"].split(".")[0]) < 5:
            add("fail", label, f"bash {info['bash'] or '?'}: the recorder needs bash 5 (EPOCHREALTIME)")
        if info["helper_sha256"] != local_sha:
            add("fail", label, "the helper on the seed differs from stale_rate_remote.sh here")
        if info["node_env"] != "readable":
            add("fail", label, "/etc/lataris/node-rpc.env is missing (LTR_RPCUSER, LTR_RPCPASSWORD)")
        if info["units"].get("lataris-node") != "active":
            add("fail", label, f"lataris-node.service is {info['units'].get('lataris-node') or 'unknown'}")
        for u in UNITS_NOT_HERE:
            if info["units"].get(u) == "active":
                add("fail", label, f"{u}.service runs here: this measurement runs on seed servers only")
        if info["leftover"]:
            add("fail", label, f"units of an earlier measurement exist ({', '.join(info['leftover'])}): "
                               "run `stale_rate.py stop` first")
        if info["miners"]:
            add("warn", label, f"{len(info['miners'])} other ltr-miner process(es) run here: they add hash "
                               "rate the shares do not see")
        c = info["clock"]
        if c["offset_s"] is None:
            add("fail", label, "no NTP offset could be read (install chrony or enable systemd-timesyncd)")
        elif not c["synchronized"]:
            add("fail", label, "the clock is not NTP-synchronised")
        elif abs(c["offset_s"]) > max_offset_s:
            add("fail", label, f"clock offset {ms(abs(c['offset_s']))} is above {ms(max_offset_s)}")
        if isinstance(r, Exception) or r is None:
            add("fail", label, f"RPC failed: {r}")
            continue
        bci, _, pinfo, health = r[0], r[1], r[2], r[3]
        for x in (bci, pinfo, health):
            if isinstance(x, Exception):
                add("fail", label, f"RPC: {x}")
        if isinstance(bci, Exception) or isinstance(pinfo, Exception):
            continue
        chain_info[k], peers[k] = bci, pinfo
        if bci.get("chain") != network:
            add("fail", label, f"the node is on {bci.get('chain')}, not {network}")
        if bci.get("genesishash") != genesis:
            add("fail", label, f"genesis {bci.get('genesishash')} is not the testnet's {genesis}")
        if bci.get("initialblockdownload"):
            add("fail", label, "the node is still in its initial block download")
        if bci.get("blocks") != bci.get("headers"):
            add("fail", label, f"blocks {bci.get('blocks')} behind headers {bci.get('headers')}")
        if not isinstance(health, Exception):
            for w in health.get("warnings") or []:
                add("warn", label, f"gethealth: {w.get('code')}")
        if address and len(r) > 4:
            v = r[4]
            if isinstance(v, Exception) or not v.get("isvalid") or v.get("network") not in (None, network):
                add("fail", label, f"{address} is not a valid {network} address here")
    tips = [c for c in chain_info if c]
    if len(tips) == n:
        heights = [c["blocks"] for c in tips]
        if max(heights) - min(heights) > 1:
            add("fail", "all", f"the seeds are at different heights {heights}")
        elif len({c["bestblockhash"] for c in tips}) > 1:
            add("warn", "all", f"the seeds' tips differ (heights {heights}); a block was in flight")
    links = {}
    if all(p is not None for p in peers):
        addrs = [list(info["addresses"]) + list(extra) for info, extra in zip(infos, extra_addresses)]
        links = seed_links(peers, addrs)
        for (i, j), v in links.items():
            if not v["connected"]:
                add("fail", "all", f"{labels[i]} and {labels[j]} are not connected to each other: list each "
                                   "seed's address in the others' addnode (/etc/lataris/lataris.toml)")
    bench = [parse_bench(b) if isinstance(b, str) else None for b in (benches or [None] * n)]
    if benches is not None:
        for label, b in zip(labels, bench):
            if b is None:
                add("fail", label, "ltr-miner --bench gave no hash rate")
        rates = [b[1] for b in bench if b]
        if len(rates) == n and max(rates) > 3 * min(rates):
            add("warn", "all", "the seeds' full hash rates differ by more than 3x; --threads balance evens them")
    return {"ok": not any(c[0] == "fail" for c in checks), "checks": checks, "bench": bench,
            "chain": chain_info, "links": {f"{labels[i]}-{labels[j]}": v for (i, j), v in links.items()}}


def choose_threads(spec, nprocs, per_thread):
    """--threads: auto (CPUs - 1 each), balance (from the benchmark), N, or N,N,N."""
    maxes = [max(1, p - 1) for p in nprocs]
    if spec == "auto":
        return maxes
    if spec == "balance":
        if not per_thread or any(r is None or r <= 0 for r in per_thread):
            raise ValueError("--threads balance needs the benchmark (--bench-secs above 0)")
        return balance_threads(per_thread, maxes)
    parts = [int(x) for x in spec.split(",")]
    if len(parts) == 1:
        parts = parts * len(nprocs)
    if len(parts) != len(nprocs) or any(p < 1 for p in parts):
        raise ValueError(f"--threads needs 1 or {len(nprocs)} numbers of at least 1")
    return parts


def tag_for(run, k):
    return f"/adr0011-s{k + 1}-{run}/"


# ---- talking to the seeds -----------------------------------------------------------------------

class Remote:
    """The seeds, over ssh. With dry_run every command is printed and none is run."""

    def __init__(self, hosts, user=None, ssh_opts=(), sudo=None, dry_run=False, say=print, timeout=600):
        self.hosts, self.user, self.ssh_opts = list(hosts), user, list(ssh_opts)
        self.sudo = (user != "root") if sudo is None else sudo
        self.dry_run, self.say, self.timeout = dry_run, say, timeout

    def argv(self, host, remote_cmd):
        argv = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20",
                "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=8"]
        for o in self.ssh_opts:
            argv += ["-o", o]
        if self.user:
            argv += ["-l", self.user]
        prefix = ["sudo", "-n"] if self.sudo else []
        return argv + ["--", host, shlex.join(prefix + [str(a) for a in remote_cmd])]

    def call(self, k, remote_cmd, stdin=None, what=None, timeout=None, check=True):
        argv = self.argv(self.hosts[k], remote_cmd)
        if self.dry_run:
            self.say("$ " + shlex.join(argv) + (f"    < {what}" if what else ""))
            return None
        try:
            p = subprocess.run(argv, input=stdin, capture_output=True, timeout=timeout or self.timeout)
        except subprocess.TimeoutExpired as e:
            raise RemoteError(f"{self.hosts[k]}: timed out: {shlex.join(remote_cmd)}") from e
        out = p.stdout.decode(errors="replace")
        if check and p.returncode != 0:
            err = p.stderr.decode(errors="replace").strip() or out.strip()
            raise RemoteError(f"{self.hosts[k]}: exit {p.returncode}: {err}")
        return out

    def helper(self, k, *args, **kw):
        return self.call(k, ["/bin/bash", REMOTE_HELPER, *args], **kw)

    def install(self, k):
        script = (f"umask 022 && install -d -o root -g root -m 0755 {REMOTE_DIR} && "
                  f"cat > {REMOTE_HELPER}.new && chmod 0755 {REMOTE_HELPER}.new && "
                  f"mv -f {REMOTE_HELPER}.new {REMOTE_HELPER}")
        return self.call(k, ["sh", "-c", script], stdin=HELPER.read_bytes(), what=f"{HELPER.name} (copied)")

    def rpc(self, k, calls, port):
        """A batch of read-only calls on seed k's node: [result or RpcFailure], in order."""
        for method, _ in calls:
            if method not in READ_ONLY:
                raise ValueError(f"{method} is not a read-only method this script may call")
        body = json.dumps([{"jsonrpc": "2.0", "id": i, "method": m, "params": list(p)}
                           for i, (m, p) in enumerate(calls)]).encode()
        names = sorted({m for m, _ in calls})
        text = self.call(k, ["/bin/bash", REMOTE_HELPER, "rpc", port], stdin=body,
                         what=f"JSON-RPC batch of {len(calls)}: {', '.join(names)}")
        if text is None:
            return None
        try:
            reply = json.loads(text)
        except ValueError as e:
            raise RemoteError(f"{self.hosts[k]}: RPC answer is not JSON: {text.strip()[:200]}") from e
        if isinstance(reply, dict):
            err = (reply.get("error") or {}).get("message", reply)
            raise RemoteError(f"{self.hosts[k]}: RPC: {err}")
        by_id = {x.get("id"): x for x in reply}
        out = []
        for i in range(len(calls)):
            x = by_id.get(i, {})
            out.append(RpcFailure((x.get("error") or {}).get("message", "no answer")) if x.get("error") or not x
                       else x.get("result"))
        return out

    def rpc_chunked(self, k, calls, port, size=25):
        out = []
        for i in range(0, len(calls), size):
            part = self.rpc(k, calls[i:i + size], port)
            if part is None:
                return None
            out += part
        return out

    def each(self, fn, tolerate=False):
        """fn(k) for every seed, in parallel (in order when dry). tolerate: exceptions are returned."""
        def one(k):
            try:
                return fn(k)
            except Exception as e:  # noqa: BLE001 - reported to the caller
                if tolerate:
                    return e
                raise
        if self.dry_run:
            return [one(k) for k in range(len(self.hosts))]
        with concurrent.futures.ThreadPoolExecutor(len(self.hosts)) as ex:
            return list(ex.map(one, range(len(self.hosts))))


def resolve(host):
    try:
        return sorted({a[4][0] for a in socket.getaddrinfo(host, None)})
    except OSError:
        return []


def preflight(remote, cfg, labels):
    say = remote.say
    bad = [(labels[k], e) for k, e in enumerate(remote.each(remote.install, tolerate=True))
           if isinstance(e, Exception)]
    if bad:
        for label, e in bad:
            say(f"FAIL {label}: {e}")
        say("preflight: FAILED (SSH, or sudo without a password, is needed on every seed)")
        return {"ok": False, "checks": [("fail", label, str(e)) for label, e in bad]}
    infos = remote.each(lambda k: remote.helper(k, "sysinfo"))
    calls = [("getblockchaininfo", []), ("getnetworkinfo", []), ("getpeerinfo", []), ("gethealth", [])]
    if cfg.address:
        calls.append(("validateaddress", [cfg.address]))
    rpcs = remote.each(lambda k: remote.rpc(k, calls, cfg.rpc_port), tolerate=True)
    benches = None
    if cfg.bench_secs > 0:
        benches = remote.each(lambda k: remote.helper(k, "bench", cfg.bench_secs, 0,
                                                      timeout=cfg.bench_secs + 120), tolerate=True)
    if remote.dry_run:
        return None
    parsed = [parse_sysinfo(i) for i in infos]
    extra = [resolve(h) + [ip for host, ip in cfg.peer_ip if host in (h, labels[k])]
             for k, h in enumerate(remote.hosts)]
    pf = evaluate_preflight(labels, parsed, rpcs, benches, network=NETWORK, genesis=cfg.genesis,
                            max_offset_s=cfg.max_clock_offset_ms / 1000, address=cfg.address,
                            local_sha=hashlib.sha256(HELPER.read_bytes()).hexdigest(), extra_addresses=extra)
    pf["sysinfo"] = parsed
    pf["addresses"] = [list(p["addresses"]) + list(e) for p, e in zip(parsed, extra)]
    for k, label in enumerate(labels):
        c = parsed[k]["clock"]
        b = pf["bench"][k]
        ch = pf["chain"][k] or {}
        say(f"{label}: {parsed[k]['hostname']}, {parsed[k]['nproc']} CPUs, height {ch.get('blocks')}, "
            f"clock {c['source']} offset {ms(c['offset_s'])}"
            + (f", {b[0]} threads {b[1] / 1e6:.2f} MH/s" if b else ""))
    for name, v in pf["links"].items():
        say(f"{name}: {'connected' if v['connected'] else 'NOT connected'}, round trip {ms(v['rtt_s'])}")
    for level, seed, msg in pf["checks"]:
        say(f"{level.upper()} {seed}: {msg}")
    say("preflight: " + ("passed" if pf["ok"] else "FAILED"))
    return pf


def measure(remote, cfg, meta, sleep=time.sleep, clock=time.monotonic, save=None):
    """Start the units, wait, stop the miners, settle, stop the recorders. Whatever happens after the first
    start command, every seed is told to stop its miner and then its recorder."""
    say, run, n = remote.say, meta["run"], len(remote.hosts)
    backstop = cfg.duration + cfg.settle + BACKSTOP_S
    meta.update(interrupted=False, incidents=[])
    try:
        outs = remote.each(lambda k: remote.helper(k, "start", run, cfg.rpc_port, backstop, meta["threads"][k],
                                                   cfg.address, meta["tags"][k]))
        if remote.dry_run:
            say(f"(then every {cfg.poll} s for {cfg.duration} s:)")
            remote.helper(0, "status", run)
        else:
            meta["started_at"] = max(float(_kv(o)["started"]) for o in outs)
            if save:
                save(meta)
            say(f"started run {run} on {n} seeds; mining for {cfg.duration} s "
                f"(first {cfg.warmup} s are warm-up); Ctrl-C stops early")
            end = clock() + cfg.duration
            warned = set()
            while clock() < end:
                sleep(max(0.0, min(cfg.poll, end - clock())))
                if clock() >= end:
                    break
                status = remote.each(lambda k: _kv(remote.helper(k, "status", run)), tolerate=True)
                parts = []
                for k, s in enumerate(status):
                    if isinstance(s, Exception):
                        parts.append(f"{meta['labels'][k]}: no answer")
                        continue
                    parts.append(f"{meta['labels'][k]}: miner {s.get('miner')}, events {s.get('events')}, "
                                 f"{s.get('blocks_seen')} blocks seen")
                    for unit in ("miner", "events"):
                        if s.get(unit) != "active" and (k, unit) not in warned:
                            warned.add((k, unit))
                            meta["incidents"].append(f"{meta['labels'][k]}: {unit} unit {s.get(unit)} at "
                                                     f"{utc(float(s.get('time', 0)))}")
                say(time.strftime("%H:%M:%S ") + " | ".join(parts))
    except KeyboardInterrupt:
        meta["interrupted"] = True
        say("interrupted: stopping the miners")
    finally:
        stops = remote.each(lambda k: remote.helper(k, "stop-miner", run), tolerate=True)
        try:
            if not remote.dry_run:
                for k, s in enumerate(stops):
                    if isinstance(s, Exception):
                        meta["incidents"].append(f"{meta['labels'][k]}: stop-miner failed: {s}")
                        say(f"WARNING {meta['labels'][k]}: could not stop the miner ({s}); it ends by itself "
                            f"at its deadline, or run `stale_rate.py stop`")
                good = [float(_kv(s)["stopped"]) for s in stops if isinstance(s, str) and "stopped=" in s]
                meta["stopped_at"] = min(good) if good else time.time()
                say(f"miners stopped; settling for {cfg.settle} s (Ctrl-C skips)")
                try:
                    sleep(cfg.settle)
                except KeyboardInterrupt:
                    meta["interrupted"] = True
            else:
                say(f"(waits {cfg.settle} s for the last blocks)")
        finally:
            ends = remote.each(lambda k: remote.helper(k, "stop", run), tolerate=True)
            for k, e in enumerate(ends):
                if isinstance(e, Exception):
                    meta["incidents"].append(f"{meta['labels'][k]}: stop failed: {e}")
                    say(f"WARNING {meta['labels'][k]}: could not stop the recorder ({e}); run `stale_rate.py stop`")


def _coinbase(block):
    try:
        return block["tx"][0]["vin"][0]["coinbase"]
    except (KeyError, IndexError, TypeError):
        return None


def collect(remote, cfg, meta):
    """Read back what the seeds recorded and the final chains. Returns raw (None when dry)."""
    run, port, n = meta["run"], cfg.rpc_port, len(remote.hosts)
    events = remote.each(lambda k: remote.helper(k, "events", run), tolerate=True)
    for k, e in enumerate(events):
        if isinstance(e, Exception):
            meta.setdefault("incidents", []).append(f"{meta['labels'][k]}: no event log: {e}")
    events = [e if isinstance(e, str) else "" for e in events]
    logs = remote.each(lambda k: remote.helper(k, "miner-log", run), tolerate=True)
    infos = remote.each(lambda k: remote.helper(k, "sysinfo"), tolerate=True)
    ends = remote.each(lambda k: remote.rpc(k, [("getblockchaininfo", []), ("getpeerinfo", [])], port))
    start_h = meta["start_height"]
    if remote.dry_run:
        remote.say(f"(then, with the rpc command above: getblockhash for heights {start_h}+1 to each seed's tip, "
                   "and getblock with verbosity 2 for every hash on a chain or in an event log, 25 per batch)")
        remote.each(lambda k: remote.helper(k, "cleanup", run))
        return None
    for k, e in enumerate(ends):
        for x in e:
            if isinstance(x, Exception):
                raise RemoteError(f"{meta['labels'][k]}: {x}")
    tips = [e[0]["blocks"] for e in ends]
    chains = []
    for k in range(n):
        hs = list(range(start_h + 1, tips[k] + 1))
        res = remote.rpc_chunked(k, [("getblockhash", [h]) for h in hs], port, 500)
        chains.append({str(h): r for h, r in zip(hs, res) if not isinstance(r, Exception)})
    want = {}
    for k in range(n):
        for b in chains[k].values():
            want.setdefault(b, k)
    for k in range(n):
        for t, kind, b, h in parse_events(events[k]):
            if kind == "block" and h > start_h:
                want.setdefault(b, k)
    blocks = {}
    for k in range(n):
        mine = [b for b, s in want.items() if s == k]
        res = remote.rpc_chunked(k, [("getblock", [b, 2]) for b in mine], port)
        for b, r in zip(mine, res):
            if not isinstance(r, Exception):
                blocks[b] = {"height": r.get("height"), "time": r.get("time"), "coinbase": _coinbase(r),
                             "weight": r.get("weight"), "ntx": r.get("ntx")}
    clocks_end = [parse_sysinfo(i)["clock"] if isinstance(i, str) else None for i in infos]
    raw = dict(meta)
    raw.update(events=events, miner_logs=[x if isinstance(x, str) else str(x) for x in logs], chains=chains,
               blocks=blocks, peers_end=[e[1] for e in ends], tips_end=tips, clocks_end=clocks_end,
               miner_summary=[_miner_summary(x) if isinstance(x, str) else None for x in logs])
    return raw


def _miner_summary(log):
    m = re.search(r"found (\d+) accepted (\d+) rejected (\d+) \| .*?= ([\d.]+(?: [kMGTPE])?)H/s", log)
    return {"found": int(m[1]), "accepted": int(m[2]), "rejected": int(m[3]), "rate": m[4] + "H/s"} if m else None


def write(out, name, obj):
    p = out / name
    p.write_text(json.dumps(obj, indent=2) + "\n" if not isinstance(obj, str) else obj)
    return p


def finish(remote, cfg, meta, out):
    if not remote.dry_run and "started_at" not in meta:
        print("the measurement never started: nothing to collect")
        return
    if not remote.dry_run and "stopped_at" not in meta:
        meta["stopped_at"] = meta["started_at"] + meta["duration_s"]
        meta.setdefault("incidents", []).append("this script did not stop the run: the window ends at the "
                                                "planned end")
    raw = collect(remote, cfg, meta)
    if raw is None:
        return
    write(out, "raw.json", raw)
    report(out, raw)
    if not cfg.keep_remote:
        remote.each(lambda k: remote.helper(k, "cleanup", meta["run"]), tolerate=True)


def report(out, raw):
    result = analyse(raw)
    write(out, "result.json", result)
    text = summary(result)
    write(out, "summary.md", text)
    print("\n" + text)
    print(f"written: {out / 'raw.json'}, {out / 'result.json'}, {out / 'summary.md'}")


# ---- command line -------------------------------------------------------------------------------

def default_seeds():
    hosts = {}
    site = ROOT / "contrib" / "deploy" / "site.env"
    if site.exists():
        for line in site.read_text().splitlines():
            m = re.fullmatch(r"(SEED[123]_HOST)=(\S+)", line.strip())
            if m:
                hosts[m[1]] = m[2]
    if len(hosts) == 3:
        return ",".join(hosts[k] for k in sorted(hosts))
    return "seed1.lataris.com,seed2.lataris.com,seed3.lataris.com"


def labels_for(hosts):
    labels = [h.split(".")[0] if not peer_ip(h) else h for h in hosts]
    return labels if len(set(labels)) == len(labels) else list(hosts)


def parse_args(argv):
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--seeds", default=default_seeds(),
                        help="the three seeds' SSH hosts, comma-separated (default: contrib/deploy/site.env)")
    common.add_argument("--ssh-user", help="SSH user (default: ssh's own configuration)")
    common.add_argument("--ssh-opt", action="append", default=[], metavar="OPTION",
                        help="an ssh -o option, e.g. Port=2222 or IdentityFile=~/.ssh/ops (repeatable)")
    common.add_argument("--no-sudo", action="store_true", help="the SSH user is root on the seeds")
    common.add_argument("--rpc-port", type=int, default=RPC_PORT)
    common.add_argument("--dry-run", action="store_true", help="print every remote command, run none")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("preflight", "run"):
        p = sub.add_parser(name, parents=[common])
        p.add_argument("--address", required=name == "run", help="the testnet address (tlt1...) mined to")
        p.add_argument("--genesis", default=DEVNET_GENESIS)
        p.add_argument("--max-clock-offset-ms", type=float, default=10.0)
        p.add_argument("--bench-secs", type=int, default=10, help="ltr-miner benchmark per seed (0: none)")
        p.add_argument("--peer-ip", action="append", default=[], metavar="SEED=IP",
                       help="another address a seed connects from (behind NAT; repeatable)")
        p.add_argument("--regions", help="labels for the summary, e.g. EU,US,AS")
        if name == "run":
            p.add_argument("--duration", default="7h", help="mining time, warm-up included (default 7h)")
            p.add_argument("--warmup", default="1h", help="mining left out at the start (default 1h)")
            p.add_argument("--settle", default="180", help="wait after stopping the miners (default 180 s)")
            p.add_argument("--poll", default="600", help="status every this many seconds (default 600)")
            p.add_argument("--threads", default="balance", help="balance (default), auto, N, or N,N,N")
            p.add_argument("--out", help="result directory (default ./adr0011-<run>)")
            p.add_argument("--keep-remote", action="store_true", help="keep the seeds' event logs")
    for name in ("collect", "analyse"):
        p = sub.add_parser(name, parents=[common])
        p.add_argument("--out", required=True, help="the run's result directory")
        p.add_argument("--keep-remote", action="store_true")
    sub.add_parser("stop", parents=[common])
    a = ap.parse_args(argv)
    a.hosts = [h for h in a.seeds.split(",") if h]
    if len(a.hosts) != 3 or len(set(a.hosts)) != 3:
        ap.error("--seeds needs three different hosts")
    for name in ("duration", "warmup", "settle", "poll"):
        if hasattr(a, name):
            try:
                setattr(a, name, parse_duration(getattr(a, name)))
            except ValueError as e:
                ap.error(str(e))
    if a.cmd == "run" and a.warmup >= a.duration:
        ap.error("--warmup must be shorter than --duration")
    if getattr(a, "address", None) and not re.fullmatch(r"tlt1[a-z0-9]{8,}", a.address):
        ap.error("--address must be a testnet address (tlt1...)")
    a.peer_ip = [tuple(x.split("=", 1)) for x in getattr(a, "peer_ip", []) if "=" in x]
    a.regions = a.regions.split(",") if getattr(a, "regions", None) else [None] * 3
    if len(a.regions) != 3:
        ap.error("--regions needs three labels")
    return a


def _interrupt(signum, frame):
    raise KeyboardInterrupt


def main(argv=None):
    a = parse_args(sys.argv[1:] if argv is None else argv)
    remote = Remote(a.hosts, a.ssh_user, a.ssh_opt, sudo=False if a.no_sudo else None, dry_run=a.dry_run)
    labels = labels_for(a.hosts)
    if a.dry_run:
        print("dry run: these commands would run; none does.")
    if a.cmd == "stop":
        remote.each(remote.install, tolerate=True)
        outs = remote.each(lambda k: remote.helper(k, "stop", "all"), tolerate=True)
        if not a.dry_run:
            for label, o in zip(labels, outs):
                print(f"{label}: {o if not isinstance(o, str) else o.strip() or 'nothing to stop'}")
        return 0
    if a.cmd == "preflight":
        pf = preflight(remote, a, labels)
        return 0 if pf is None or pf["ok"] else 1
    if a.cmd in ("collect", "analyse"):
        out = Path(a.out)
        need = out / ("raw.json" if a.cmd == "analyse" else "run.json")
        if not need.exists():
            print(f"{need} does not exist: --out must be a run's result directory")
            return 1
        if a.cmd == "analyse":
            report(out, json.loads((out / "raw.json").read_text()))
            return 0
        meta = json.loads((out / "run.json").read_text())
        a.rpc_port = meta.get("rpc_port", a.rpc_port)
        remote = Remote(meta["hosts"], a.ssh_user, a.ssh_opt, sudo=False if a.no_sudo else None,
                        dry_run=a.dry_run)
        # The run is over once it is collected: its units stop first (nothing happens if they had).
        remote.each(lambda k: remote.helper(k, "stop-miner", meta["run"]), tolerate=True)
        remote.each(lambda k: remote.helper(k, "stop", meta["run"]), tolerate=True)
        finish(remote, a, meta, out)
        return 0

    # run
    for s in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, _interrupt)
    if a.out and Path(a.out).exists() and not a.dry_run:
        print(f"{a.out} exists: give a new --out")
        return 1
    pf = preflight(remote, a, labels)
    if pf is not None and not pf["ok"]:
        print("not started: fix what preflight reports, then run again")
        return 1
    run = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    if remote.dry_run:
        threads = ["<threads>"] * 3
        start_h, addresses, clocks = "<tip>", None, None
    else:
        nprocs = [s["nproc"] for s in pf["sysinfo"]]
        per_thread = [b[2] if b else None for b in pf["bench"]]
        try:
            threads = choose_threads(a.threads, nprocs, per_thread)
        except ValueError as e:
            print(e)
            return 1
        start_h = min(c["blocks"] for c in pf["chain"])
        addresses = pf["addresses"]
        clocks = [s["clock"] for s in pf["sysinfo"]]
        rates = [t * p if p else None for t, p in zip(threads, per_thread)]
        print("threads: " + ", ".join(f"{label} {t}" + (f" (~{r / 1e6:.2f} MH/s)" if r else "")
                                      for label, t, r in zip(labels, threads, rates)))
    meta = {"run": run, "hosts": a.hosts, "labels": labels, "network": NETWORK, "address": a.address,
            "seeds": [{"host": h, "label": label, "region": r, "tag": tag_for(run, k), "threads": t}
                      for k, (h, label, r, t) in enumerate(zip(a.hosts, labels, a.regions, threads))],
            "tags": [tag_for(run, k) for k in range(3)], "threads": threads, "start_height": start_h,
            "duration_s": a.duration, "warmup_s": a.warmup, "settle_s": a.settle, "addresses": addresses,
            "clocks_start": clocks, "rpc_port": a.rpc_port}
    out = Path(a.out or f"adr0011-{run}")
    if not remote.dry_run:
        out.mkdir(parents=True, exist_ok=False)
        write(out, "preflight.json", pf)
        write(out, "run.json", meta)
    try:
        measure(remote, a, meta, save=None if remote.dry_run else lambda m: write(out, "run.json", m))
    except RemoteError as e:
        print(f"stopped on an error: {e}\nthe seeds were told to stop; `stale_rate.py collect --out {out}` "
              "collects what was recorded")
        return 1
    finally:
        if not remote.dry_run:
            write(out, "run.json", meta)
    finish(remote, a, meta, out)
    if remote.dry_run:
        print("dry run: nothing was run.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
