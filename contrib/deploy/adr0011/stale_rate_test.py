"""Tests of stale_rate.py's pure parts and of its stop-on-interrupt and dry-run behaviour (no SSH, no node,
no network; well under a second).

  python3 -I contrib/deploy/adr0011/stale_rate_test.py
"""
import contextlib
import importlib.util
import io
import json
import math
import pathlib
import signal
import subprocess
import tempfile
import threading
import types
import unittest

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("stale_rate", HERE / "stale_rate.py")
sr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sr)

TAGS = ["/adr0011-s1-test/", "/adr0011-s2-test/", "/adr0011-s3-test/"]


def cb(tag):
    """A coinbase's data as ltr-miner writes it: tag || worker (u16 LE) || extranonce (u64 LE)."""
    return tag.encode().hex() + "0000" + "00" * 8


def ev(t, kind, h=None, height=None):
    if kind in ("connect", "eof"):
        return f"{t:.6f} {kind}"
    return f"{t:.6f} {kind} " + json.dumps({"hash": h, "height": height})


H = {name: (name.lower() * 64)[:64] for name in ("A", "B", "C", "D", "E", "F")}
H["C2"] = "c2" * 32
H["G"] = "ab" * 32
H["G2"] = "cd" * 32


def worked_example():
    """Three seeds; seed 1 (index 0) mines A and C2, seed 2 B and E, seed 3 C and D; F is another miner's.
    At height 103 seed 3's C and seed 1's C2 race: seed 2 takes C, seed 1 keeps C2 until D (on C) arrives
    and it reorganises. At height 107 G (seed 1) and G2 (seed 2) race and the run ends unresolved.

        block (miner)   seed 1      seed 2      seed 3      delays from the miner
        101 A  (s1)     1010.000    1010.100    1010.250    s2 0.100, s3 0.250
        102 B  (s2)     1040.080    1040.000    1040.200    s1 0.080, s3 0.200
        103 C  (s3)     reorg       1070.150    1070.000    incomplete: seed 1 took it in a reorg
        103 C2 (s1)     1070.100    -           -           stale
        104 D  (s3)     1100.300    1100.200    1100.000    s1 0.300, s2 0.200
        105 E  (s2)     1130.090    1130.000    1130.190    s1 0.090, s3 0.190
        106 F  (other)  1160.000    1160.050    1160.100    not a round
        107 G / G2      G           G2          G           beyond the agreed height 106
    """
    s1 = [ev(1000, "connect"), ev(1010.0, "block", H["A"], 101), ev(1040.08, "block", H["B"], 102),
          ev(1070.1, "block", H["C2"], 103), ev(1100.3, "disconnect", H["C2"], 103),
          ev(1100.3, "block", H["C"], 103), ev(1100.3, "block", H["D"], 104), ev(1130.09, "block", H["E"], 105),
          ev(1160.0, "block", H["F"], 106), ev(1190.05, "block", H["G"], 107), ev(2000.5, "eof")]
    s2 = [ev(1000, "connect"), ev(1010.1, "block", H["A"], 101), ev(1040.0, "block", H["B"], 102),
          ev(1070.15, "block", H["C"], 103), ev(1100.2, "block", H["D"], 104), ev(1130.0, "block", H["E"], 105),
          ev(1160.05, "block", H["F"], 106), ev(1190.0, "block", H["G2"], 107), "this line is garbage",
          '1195.000000 lagged {"missed": 2}', "1196.0 block {not json"]
    s3 = [ev(1000, "connect"), ev(1010.25, "block", H["A"], 101), ev(1040.2, "block", H["B"], 102),
          ev(1070.0, "block", H["C"], 103), ev(1100.0, "block", H["D"], 104), ev(1130.19, "block", H["E"], 105),
          ev(1160.1, "block", H["F"], 106), ev(1190.2, "block", H["G"], 107), ev(1500.0, "eof"),
          ev(1501.0, "connect")]
    common = {str(100 + i): H[x] for i, x in enumerate(["A", "B", "C", "D", "E", "F"], start=1)}
    chains = [dict(common, **{"107": H["G"]}), dict(common, **{"107": H["G2"]}), dict(common, **{"107": H["G"]})]
    miner = {"A": 0, "B": 1, "C": 2, "C2": 0, "D": 2, "E": 1, "G": 0, "G2": 1}
    blocks = {H[x]: {"height": None, "time": 1000, "coinbase": cb(TAGS[m])} for x, m in miner.items()}
    blocks[H["F"]] = {"height": 106, "time": 1160, "coinbase": cb("/ltr-miner/")}
    peers = [
        [{"addr": "198.51.100.2:47433", "handshake": True, "pingtime": 0.081},
         {"addr": "[2001:db8::3]:50123", "handshake": True, "pingtime": 0.221},
         {"addr": "192.0.2.99:47433", "handshake": True, "pingtime": 0.010}],
        [{"addr": "[::ffff:198.51.100.1]:47433", "handshake": True, "pingtime": 0.083},
         {"addr": "203.0.113.3:47433", "handshake": True, "pingtime": 0.150}],
        [{"addr": "198.51.100.1:51000", "handshake": True, "pingtime": 0.219},
         {"addr": "203.0.113.2:47433", "handshake": False, "pingtime": 0}],
    ]
    return {
        "run": "test", "network": "devnet", "start_height": 100, "started_at": 1000.0, "warmup_s": 0,
        "stopped_at": 1200.0,
        "seeds": [{"label": f"seed{k + 1}", "region": r, "tag": TAGS[k]} for k, r in enumerate(["EU", "US", "AS"])],
        "events": ["\n".join(s1), "\n".join(s2), "\n".join(s3)], "chains": chains, "blocks": blocks,
        "peers_end": peers,
        "addresses": [["198.51.100.1", "10.0.0.5"], ["198.51.100.2"], ["203.0.113.3", "2001:db8::3"]],
        "clocks_start": [{"offset_s": 0.001}, {"offset_s": -0.003}, {"offset_s": 0.002}],
        "clocks_end": [{"offset_s": 0.0005}, None, {"offset_s": 0.004}],
    }


class Parsing(unittest.TestCase):
    def test_duration(self):
        self.assertEqual(sr.parse_duration("7h"), 25200)
        self.assertEqual(sr.parse_duration("1h30m"), 5400)
        self.assertEqual(sr.parse_duration("90m"), 5400)
        self.assertEqual(sr.parse_duration("3600"), 3600)
        self.assertEqual(sr.parse_duration("45s"), 45)
        for bad in ("", "7x", "h", "1h 30m", "-5"):
            with self.assertRaises(ValueError):
                sr.parse_duration(bad)

    def test_sysinfo_with_chrony(self):
        text = "\n".join([
            "@@ helper", "ab" * 32, "@@ bash", "5.2.15(1)-release", "@@ hostname", "seed1.lataris.com",
            "@@ addresses", "198.51.100.1 10.0.0.5 2001:db8::1 ", "@@ nproc", "8", "@@ time", "1733750000.5",
            "@@ tools", "curl=/usr/bin/curl", "systemd-run=/usr/bin/systemd-run", "chronyc=/usr/bin/chronyc",
            "ltr-miner=/usr/local/bin/ltr-miner", "timedatectl=", "@@ versions", "ltr-miner 0.1.0",
            "@@ units", "lataris-node=active", "lataris-faucet=inactive", "@@ leftover",
            "ltr-adr0011-miner-x.service loaded active running ADR 0011 measurement: ltr-miner (run x)",
            "@@ miners", "  4242 lataris  100", "@@ ntp", "NTP=yes", "NTPSynchronized=yes", "@@ timesync",
            "@@ chrony",
            "C0A80001,192.168.0.1,3,1733750000.123456789,-0.000012345,0.000001,0.0000234,-12.345,-0.001,"
            "0.023,0.012000000,0.001000000,64.2,Normal",
            "@@ node_env", "readable"])
        s = sr.parse_sysinfo(text)
        self.assertEqual(s["nproc"], 8)
        self.assertEqual(s["addresses"], ["198.51.100.1", "10.0.0.5", "2001:db8::1"])
        self.assertEqual(s["tools"]["curl"], "/usr/bin/curl")
        self.assertEqual(s["tools"]["timedatectl"], "")
        self.assertEqual(s["units"]["lataris-node"], "active")
        self.assertEqual(s["leftover"], ["ltr-adr0011-miner-x.service"])
        self.assertEqual(len(s["miners"]), 1)
        c = s["clock"]
        self.assertEqual(c["source"], "chrony")
        self.assertTrue(c["synchronized"])
        self.assertAlmostEqual(c["offset_s"], -0.000012345)
        self.assertAlmostEqual(c["root_distance_s"], 0.012 / 2 + 0.001)

    def test_timesyncd(self):
        sections = {"ntp": "NTP=yes\nNTPSynchronized=yes\n", "chrony": "",
                    "timesync": "       Server: 185.125.190.56 (ntp.ubuntu.com)\n"
                                "Root distance: 30.380ms (max: 5s)\n       Offset: -1.032ms\n"
                                "        Delay: 37.587ms\n"}
        c = sr.parse_ntp(sections)
        self.assertEqual(c["source"], "timesyncd")
        self.assertAlmostEqual(c["offset_s"], -0.001032)
        self.assertAlmostEqual(c["root_distance_s"], 0.03038)
        c = sr.parse_ntp({"ntp": "NTPSynchronized=yes\n", "timesync": "       Offset: +250us\n"})
        self.assertAlmostEqual(c["offset_s"], 0.00025)
        self.assertIsNone(sr.parse_ntp({"ntp": "NTPSynchronized=no\n"})["offset_s"])

    def test_bench(self):
        self.assertEqual(sr.parse_bench("7 threads: 12.34 MH/s (1.76 MH/s per thread)\n"), (7, 12.34e6, 1.76e6))
        self.assertEqual(sr.parse_bench("1 threads: 950H/s (950H/s per thread)"), (1, 950.0, 950.0))
        self.assertIsNone(sr.parse_bench("error"))

    def test_threads(self):
        # Full rates 7, 6 and 7.5 MH/s: each seed gets about the slowest seed's 6 MH/s.
        self.assertEqual(sr.balance_threads([1.0, 2.0, 0.5], [7, 3, 15]), [6, 3, 12])
        self.assertEqual(sr.choose_threads("auto", [8, 2, 1], None), [7, 1, 1])
        self.assertEqual(sr.choose_threads("4", [8, 8, 8], None), [4, 4, 4])
        self.assertEqual(sr.choose_threads("1,2,3", [8, 8, 8], None), [1, 2, 3])
        with self.assertRaises(ValueError):
            sr.choose_threads("balance", [8, 8, 8], None)
        with self.assertRaises(ValueError):
            sr.choose_threads("1,2", [8, 8, 8], None)

    def test_peer_addresses(self):
        self.assertEqual(str(sr.peer_ip("198.51.100.2:47433")), "198.51.100.2")
        self.assertEqual(str(sr.peer_ip("[2001:db8::3]:50123")), "2001:db8::3")
        self.assertEqual(str(sr.peer_ip("[::ffff:198.51.100.1]:47433")), "198.51.100.1")
        self.assertIsNone(sr.peer_ip("abcdefghijklmnop.onion:47433"))

    def test_events_and_arrivals(self):
        raw = worked_example()
        e = sr.parse_events(raw["events"][1])
        self.assertEqual([x[1] for x in e], ["connect"] + ["block"] * 7 + ["lagged"])
        a = [sr.arrivals(sr.parse_events(t)) for t in raw["events"]]
        # Seed 1 connected C only in its reorganisation: seen, not an arrival.
        self.assertIn(H["C"], a[0]["seen"])
        self.assertNotIn(H["C"], a[0]["fresh"])
        self.assertEqual(a[0]["fresh"][H["D"]], 1100.3)
        self.assertEqual(a[0]["reorgs"], [1])
        self.assertEqual(a[1]["lagged"], 2)
        self.assertEqual(a[2]["gaps"], 1)


class UpperBound(unittest.TestCase):
    def test_values(self):
        # k = 0: (1 - p)^n = 0.05, closed form.
        self.assertAlmostEqual(sr.upper_bound(0, 100), 1 - 0.05 ** (1 / 100), places=9)
        # Published one-sided 95 % Clopper-Pearson bounds: 1 of 10 -> 0.3942, 1 of 7 -> 0.5207.
        self.assertAlmostEqual(sr.upper_bound(1, 10), 0.3942, places=4)
        self.assertAlmostEqual(sr.upper_bound(1, 7), 0.5207, places=4)
        self.assertAlmostEqual(sr.binom_cdf(3, 400, sr.upper_bound(3, 400)), 0.05, places=9)
        self.assertEqual(sr.upper_bound(5, 5), 1.0)


class Analysis(unittest.TestCase):
    def test_worked_example(self):
        r = sr.analyse(worked_example())
        w, o = r["window"], r["observed"]
        self.assertEqual((w["agreed_height"], w["first_height"], w["last_height"]), (106, 101, 106))
        self.assertEqual(o["stale_hashes"], [H["C2"]])
        self.assertEqual(sorted(o["unresolved_at_end"]), sorted([H["G"], H["G2"]]))
        self.assertEqual((o["blocks_main"], o["blocks_stale"]), (6, 1))
        self.assertEqual(o["found_by_seed"], [2, 2, 2])
        self.assertEqual(o["stale_by_seed"], [1, 0, 0])
        self.assertEqual(o["found_by_others"], {"main": 1, "stale": 0, "unknown": 0})
        self.assertAlmostEqual(o["stale_rate"], 1 / 7, places=7)
        self.assertAlmostEqual(o["stale_rate_upper95"], 0.52070297, places=6)
        # A (1010.000) to F (1160.000) over 5 intervals.
        self.assertAlmostEqual(o["mean_interval_s"], 30.0)
        self.assertAlmostEqual(o["stale_rate_at_60s_first_order"], 1 / 14, places=7)
        self.assertAlmostEqual(o["upper95_at_60s_first_order"], 0.52070297 / 2, places=6)

        self.assertEqual(r["rounds"], 4)
        self.assertEqual(r["incomplete_rounds"], 1)
        self.assertEqual(r["negative_delays"], 0)
        self.assertEqual(r["shares"], [round(1 / 3, 6)] * 3)
        self.assertEqual([x["height"] for x in r["detail"]], [101, 102, 104, 105])
        self.assertEqual(r["detail"][2]["delays"], {"0": 0.3, "1": 0.2})
        # Delays 0.10 0.25 0.08 0.20 0.30 0.20 0.09 0.19.
        self.assertAlmostEqual(r["delay_s"]["median"], 0.195)
        self.assertAlmostEqual(r["delay_s"]["mean"], 1.41 / 8)
        self.assertAlmostEqual(r["delay_s"]["max"], 0.3)
        # statistics.quantiles' default ("exclusive", as in propagation.py) extrapolates for 8 values:
        # (-1 x 0.25 + 11 x 0.30) / 10.
        self.assertAlmostEqual(r["delay_s"]["p90"], 0.305)
        # Slowest node per round: 0.25, 0.20, 0.30, 0.19.
        self.assertAlmostEqual(r["slowest_node_per_round_s"]["median"], 0.225)
        self.assertAlmostEqual(r["slowest_node_per_round_s"]["max"], 0.3)

        # Equal shares: mean over rounds of sum_i (1 - exp(-d_i / (3 T))).
        rounds = [[0.10, 0.25], [0.08, 0.20], [0.30, 0.20], [0.09, 0.19]]
        for t, expect in ((30, 0.0039121474), (60, 0.0019572030)):
            by_hand = sum(sum(1 - math.exp(-d / (3 * t)) for d in x) for x in rounds) / 4
            self.assertAlmostEqual(by_hand, expect, places=9)
            self.assertAlmostEqual(r["stale_rate_equal_shares"][str(t)], expect, places=8)
        # Work-weighted, shares 1/3: sum_m s_m mean_m(1 - exp(-sum_i s_i d_mi / T)); seed 2 has 2 rounds.
        for t, expect in ((30, 0.0041759219), (60, 0.0020902750)):
            p = [1 - math.exp(-sum(x) / 3 / t) for x in rounds]
            by_hand = (p[0] + (p[1] + p[3]) / 2 + p[2]) / 3
            self.assertAlmostEqual(by_hand, expect, places=9)
            self.assertAlmostEqual(r["stale_rate_work_weighted"][str(t)], expect, places=8)
        # ADR 0011's formula with the median slowest node, 0.225 s.
        self.assertAlmostEqual(r["stale_rate_adr_formula"]["60"], 1 - math.exp(-0.225 / 60), places=8)
        self.assertEqual(r["delay_by_pair_s"]["seed2->seed1"], {"median": 0.085, "n": 2})

        self.assertEqual(r["measured_ping_s"], {"seed1-seed2": 0.081, "seed1-seed3": 0.219, "seed2-seed3": 0.15})
        self.assertTrue(r["seeds_connected_at_end"])
        self.assertEqual(r["reorgs"]["seed1"], {"count": 1, "deepest": 1, "lagged_events": 0, "recorder_gaps": 0})
        self.assertEqual(r["reorgs"]["seed2"]["lagged_events"], 2)
        self.assertEqual(r["reorgs"]["seed3"]["recorder_gaps"], 1)
        self.assertAlmostEqual(r["clock"]["max_abs_offset_s"], 0.004)
        # 1 stale of 7 is far above 2 %, whatever the model says.
        self.assertEqual(r["reading"], "above")
        text = sr.summary(r)
        self.assertIn("**Reading: above**", text)
        self.assertIn("1 of 7 = 14.29 %", text)
        json.dumps(r)

    def test_blocks_only_the_miner_saw(self):
        # Seed 2's miner found D2 at height 104 just after its node had switched to D: the node keeps it on a
        # side branch without an event. Its log is the only trace. Height 107 is beyond the agreed height.
        raw = worked_example()
        prefix = "seed2 ltr-miner[4242]: 2026-12-09T15:00:00.150000Z"
        raw["miner_logs"] = ["", "\n".join([
            f"1100.150000 {prefix}  INFO ltr_miner::miner: block accepted height=102 hash={H['B']}",
            f'1100.250000 {prefix}  WARN ltr_miner::miner: block not accepted height=104 hash={"d2" * 32} '
            'result="inconclusive"',
            f'1100.350000 {prefix}  WARN ltr_miner::miner: block not accepted height=105 hash={H["E"]} '
            'result="duplicate"',
            f'1190.100000 {prefix}  WARN ltr_miner::miner: block not accepted height=107 hash={"e7" * 32} '
            'result="inconclusive"']), ""]
        self.assertEqual(len(sr.miner_not_accepted(raw["miner_logs"][1])), 3)
        o = sr.analyse(raw)["observed"]
        self.assertEqual((o["blocks_main"], o["blocks_stale"], o["stale_never_connected"]), (6, 2, 1))
        self.assertEqual(o["stale_hashes"], [H["C2"], "d2" * 32])
        self.assertEqual(o["found_by_seed"], [2, 3, 2])
        self.assertEqual(o["stale_by_seed"], [1, 1, 0])
        self.assertEqual(o["miner_not_accepted"], {"inconclusive": 2, "duplicate": 1})
        self.assertAlmostEqual(o["stale_rate"], 2 / 8)

    def test_warmup_and_negative_delay(self):
        raw = worked_example()
        # Leave out the first 50 s: A (1010) and B (1040) are warm-up, the window is 103..106.
        raw["warmup_s"] = 50
        r = sr.analyse(raw)
        self.assertEqual((r["window"]["first_height"], r["window"]["last_height"]), (103, 106))
        self.assertEqual(r["observed"]["blocks_main"], 4)
        # Seed 3's clock 0.25 s slow: it "receives" E 0.06 s before seed 2 mined it; counted as 0.
        raw = worked_example()
        raw["events"][2] = raw["events"][2].replace("1130.190000", "1129.940000")
        r = sr.analyse(raw)
        self.assertEqual(r["negative_delays"], 1)
        self.assertEqual(r["detail"][3]["delays"]["2"], 0.0)

    def test_reading(self):
        def res(r60, u60, w60):
            return {"observed": {"stale_rate_at_60s_first_order": r60, "upper95_at_60s_first_order": u60},
                    "stale_rate_work_weighted": {"60": w60}}
        self.assertEqual(sr.reading(res(0.002, 0.008, 0.003))[0], "below")
        self.assertEqual(sr.reading(res(0.002, 0.03, 0.003))[0], "inconclusive")
        self.assertEqual(sr.reading(res(0.025, 0.04, 0.003))[0], "above")
        self.assertEqual(sr.reading(res(0.001, 0.008, 0.021))[0], "above")
        self.assertEqual(sr.reading(res(None, None, None))[0], "inconclusive")

    def test_no_window(self):
        raw = worked_example()
        raw["warmup_s"] = 10_000
        r = sr.analyse(raw)
        self.assertEqual(r["reading"], "inconclusive")
        self.assertIn("**Reading: inconclusive**", sr.summary(r))


GENESIS = sr.DEVNET_GENESIS
IPS = ["198.51.100.1", "198.51.100.2", "203.0.113.3"]


def good_seed(k):
    tools = {t: "/usr/bin/" + t for t in ("curl", "systemd-run", "journalctl", "runuser", "timeout", "ltr-miner")}
    info = {"tools": tools, "bash": "5.2.15(1)-release", "helper_sha256": "sha", "node_env": "readable",
            "units": {"lataris-node": "active", "lataris-faucet": "inactive"}, "leftover": [], "miners": [],
            "clock": {"synchronized": True, "offset_s": 0.001, "source": "chrony", "root_distance_s": 0.01},
            "addresses": [IPS[k]], "nproc": 4}
    peers = [{"addr": f"{IPS[j]}:47433", "handshake": True, "pingtime": 0.1} for j in range(3) if j != k]
    bci = {"chain": "devnet", "genesishash": GENESIS, "initialblockdownload": False, "blocks": 500,
           "headers": 500, "bestblockhash": "ab" * 32}
    return info, [bci, {}, peers, {"warnings": []}, {"isvalid": True, "network": "devnet"}]


def preflight_with(change=None):
    seeds = [good_seed(k) for k in range(3)]
    if change:
        change(seeds)
    return sr.evaluate_preflight(["seed1", "seed2", "seed3"], [s[0] for s in seeds], [s[1] for s in seeds],
                                 ["3 threads: 3.00 MH/s (1.00 MH/s per thread)"] * 3, network="devnet",
                                 genesis=GENESIS, max_offset_s=0.010, address="tlt1" + "q" * 40,
                                 local_sha="sha", extra_addresses=[[], [], []])


class Preflight(unittest.TestCase):
    def test_good(self):
        pf = preflight_with()
        self.assertTrue(pf["ok"], pf["checks"])
        self.assertTrue(all(v["connected"] for v in pf["links"].values()))

    def failing(self, change, words):
        pf = preflight_with(change)
        self.assertFalse(pf["ok"])
        self.assertTrue(any(words in c[2] for c in pf["checks"] if c[0] == "fail"), pf["checks"])

    def test_failures(self):
        self.failing(lambda s: s[2][1][0].update(genesishash="00" * 32), "genesis")
        self.failing(lambda s: s[1][1][0].update(chain="main"), "not devnet")
        self.failing(lambda s: s[0][1][0].update(blocks=499), "behind headers")
        self.failing(lambda s: s[0][0]["clock"].update(offset_s=0.05), "clock offset")
        self.failing(lambda s: s[0][0]["units"].update({"lataris-faucet": "active"}), "seed servers only")
        self.failing(lambda s: s[0][0]["tools"].update(curl=""), "curl is not installed")
        self.failing(lambda s: s[0][0].update(helper_sha256="other"), "helper")
        self.failing(lambda s: s[1][1].__setitem__(4, {"isvalid": False}), "not a valid")

        def cut(s):  # seed 2 and seed 3 do not know each other
            s[1][1][2] = [p for p in s[1][1][2] if not p["addr"].startswith(IPS[2])]
            s[2][1][2] = [p for p in s[2][1][2] if not p["addr"].startswith(IPS[1])]
        self.failing(cut, "seed2 and seed3 are not connected")


class FakeRemote(sr.Remote):
    """Records the helper commands; answers as the helper would."""

    def __init__(self, fail_start=None):
        super().__init__(["h1", "h2", "h3"], say=lambda *a: None)
        self.calls, self.lock, self.fail_start = [], threading.Lock(), fail_start

    def call(self, k, remote_cmd, stdin=None, what=None, timeout=None, check=True):
        sub = remote_cmd[2]
        with self.lock:
            self.calls.append((k, sub))
        if sub == "start":
            if k == self.fail_start:
                raise sr.RemoteError("start failed")
            return f"started=1000.{k}\nthreads=2\n"
        if sub == "status":
            return "time=1001\nminer=active\nevents=active\nblocks_seen=3\n"
        if sub == "stop-miner":
            return f"stopped=2000.{k}\n"
        return "stopped=2001\n"


CFG = types.SimpleNamespace(duration=3600, settle=5, poll=600, warmup=0, rpc_port=47432, address="tlt1" + "q" * 40)


def meta():
    return {"run": "r1", "threads": [2, 2, 2], "tags": TAGS, "labels": ["h1", "h2", "h3"]}


class Stopping(unittest.TestCase):
    def assert_all_stopped(self, remote):
        for k in range(3):
            order = [sub for kk, sub in remote.calls if kk == k]
            self.assertIn("stop-miner", order)
            self.assertIn("stop", order)
            self.assertLess(order.index("stop-miner"), order.index("stop"))

    def test_interrupt_stops_miners_then_recorders(self):
        remote, m, sleeps = FakeRemote(), meta(), []

        def sleep(s):
            sleeps.append(s)
            if len(sleeps) == 1:
                raise KeyboardInterrupt
        sr.measure(remote, CFG, m, sleep=sleep)
        self.assert_all_stopped(remote)
        self.assertTrue(m["interrupted"])
        self.assertEqual(m["started_at"], 1000.2)
        self.assertEqual(m["stopped_at"], 2000.0)
        self.assertEqual(sleeps[-1], CFG.settle)

    def test_failed_start_still_stops_every_seed(self):
        remote = FakeRemote(fail_start=2)
        with self.assertRaises(sr.RemoteError):
            sr.measure(remote, CFG, meta(), sleep=lambda s: None)
        self.assert_all_stopped(remote)

    def test_rpc_refuses_other_methods(self):
        for method in ("stop", "invalidateblock", "setnetworkactive", "addnode", "submitblock"):
            with self.assertRaises(ValueError):
                FakeRemote().rpc(0, [(method, [])], 47432)


class DryRun(unittest.TestCase):
    def test_prints_every_command_and_runs_none(self):
        def refuse(*a, **k):
            raise AssertionError("dry run ran a command")
        saved = {s: signal.getsignal(s) for s in (signal.SIGTERM, signal.SIGHUP)}
        real = subprocess.run
        subprocess.run = refuse
        try:
            with tempfile.TemporaryDirectory() as d:
                out = pathlib.Path(d) / "result"
                buf = io.StringIO()
                with contextlib.redirect_stdout(buf):
                    code = sr.main(["run", "--dry-run", "--address", "tlt1" + "q" * 40, "--seeds",
                                    "a.example,b.example,c.example", "--ssh-user", "ops", "--out", str(out)])
                self.assertEqual(code, 0)
                self.assertFalse(out.exists())
        finally:
            subprocess.run = real
            for s, h in saved.items():
                signal.signal(s, h)
        text = buf.getvalue()
        lines = [x for x in text.splitlines() if x.startswith("$ ssh ")]
        for host in ("a.example", "b.example", "c.example"):
            mine = [x for x in lines if f" {host} " in x]
            for sub in ("sh -c", "sysinfo", " rpc 47432", " bench 10 0", " start ", " stop-miner ", " stop ",
                        " events ", " miner-log ", " cleanup "):
                self.assertTrue(any(sub in x for x in mine), (host, sub))
            self.assertTrue(all("-l ops" in x and "sudo -n" in x for x in mine))
        self.assertIn("nothing was run", text)


if __name__ == "__main__":
    unittest.main()
