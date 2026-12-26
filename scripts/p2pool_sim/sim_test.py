"""Tests of the share-chain simulator's building blocks (a few seconds).

  python3 -I scripts/p2pool_sim/sim_test.py
"""
import importlib.util
import pathlib
import random
import unittest

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


sim = load("p2pool_sim", HERE / "sim.py")
experiments = load("p2pool_experiments", HERE / "experiments.py")


class Asert(unittest.TestCase):
    def test_agrees_with_the_consensus_reference(self):
        ref = load("consensus_ref", ROOT / "scripts" / "vectors" / "consensus_ref.py")
        rng = random.Random(1)
        for _ in range(500):
            anchor = rng.randrange(1, 1 << 240)
            limit = 1 << 240
            h = rng.randrange(1, 100_000)
            t = rng.randrange(0, 2_000_000)
            ah = rng.randrange(1, h + 1)
            self.assertEqual(sim.asert(anchor, limit, 0, 10, 1800, h, t, ah),
                             ref.asert(anchor, limit, 0, 10, 1800, h, t, ah))

    def test_on_schedule_keeps_the_target_and_a_half_life_late_doubles_it(self):
        a = 1 << 200
        self.assertEqual(sim.asert(a, 1 << 240, 0, 10, 1800, 100, 1000), a)
        self.assertEqual(sim.asert(a, 1 << 240, 0, 10, 1800, 100, 1000 + 1800), 2 * a)
        self.assertEqual(sim.asert(a, 1 << 240, 0, 10, 1800, 100, 1000 - 1800), a // 2)

    def test_the_floor_caps_the_target(self):
        self.assertEqual(sim.asert(1 << 239, 1 << 240, 0, 10, 1800, 1, 10 ** 6), 1 << 240)

    def test_work_and_target(self):
        for w in (1 << 16, 200_000, 123_456_789):
            self.assertAlmostEqual(sim.work_of(sim.target_for_work(w)) / w, 1.0, places=6)


def weights(rng, n, big=None):
    ws = {rng.getrandbits(64): rng.randrange(1, 1000) for _ in range(n)}
    if big:
        ws[rng.getrandbits(64)] = big
    return ws


class Split(unittest.TestCase):
    def test_exact_sum_bounded_outputs_and_no_dust(self):
        rng = random.Random(2)
        V = sim.SUBSIDY
        for case in range(400):
            K = rng.choice([16, 64, 128, 256])
            ws = weights(rng, rng.randrange(1, 600), big=rng.choice([None, 10 ** 5]))
            finder = rng.choice(list(ws))
            out = sim.split(ws, finder, V, K, rng.getrandbits(256))
            self.assertEqual(sum(out.values()), V)
            self.assertLessEqual(len(out), K + 2)
            self.assertIn(finder, out)
            W = sum(ws.values())
            for lock, a in out.items():
                if lock != finder and ws[lock] * K >= W:
                    self.assertGreaterEqual(a, V // K)
                elif lock != finder:
                    self.assertGreaterEqual(a, min(50_000, V // (2 * K)) - 1)

    def test_small_pot_goes_to_the_finder(self):
        ws = {1: 10 ** 9, 2: 1}
        out = sim.split(ws, 1, 100_000, 128, 7)
        self.assertEqual(out, {1: 100_000})

    def test_parent_fixed_variant_sums_exactly(self):
        rng = random.Random(3)
        for _ in range(200):
            ws = weights(rng, rng.randrange(1, 400), big=rng.choice([None, 10 ** 5]))
            finder = rng.choice(list(ws) + [999])
            out = sim.split_parent_fixed(ws, 500, finder, sim.SUBSIDY, 128, rng.getrandbits(256))
            self.assertEqual(sum(out.values()), sim.SUBSIDY)
            self.assertLessEqual(len(out), 128 + 2)


class DesignSplit(unittest.TestCase):
    """The split as the design now states it (§6.2-6.4): parent's window, pot in seed order."""

    def test_exact_sum_and_at_most_k_plus_one_outputs(self):
        rng = random.Random(11)
        V = sim.SUBSIDY
        for case in range(400):
            K = rng.choice([4, 16, 64, 128])
            ws = weights(rng, rng.randrange(1, 700), big=rng.choice([None, 10 ** 5]))
            finder = rng.choice(list(ws) + [7])
            own = rng.randrange(1, 2_000)
            out = sim.split_design(ws, own, finder, V, K, rng.getrandbits(256))
            self.assertEqual(sum(out.values()), V)
            self.assertLessEqual(len(out), K + 1)
            self.assertIn(finder, out)
            Wpar, W = sum(ws.values()), sum(ws.values()) + own
            for lock, a in out.items():
                if lock in ws and ws[lock] * K >= Wpar:
                    self.assertGreaterEqual(a, V * ws[lock] // W)

    def test_the_bound_k_plus_one_is_reached(self):
        # Many equal small locks: the pot is the whole window, k = K points on K distinct locks, plus the finder.
        K = 64
        ws = {lock: 1 for lock in range(1_000, 1_000 + 64 * 50)}
        out = sim.split_design(ws, 1, 1, sim.SUBSIDY, K, 12345)
        self.assertEqual(len(out), K + 1)

    def test_genesis_parent_pays_the_finder(self):
        self.assertEqual(sim.split_design({}, 10, 3, 500, 64, 1), {3: 500})

    def test_points_are_exact_in_expectation_for_any_pot_order(self):
        # For a fixed order (as one seed gives), every offset u in [0, W_p) once: each lock's mean is P w / W_p.
        rng = random.Random(12)
        for _ in range(30):
            pot = [(lock, rng.randrange(1, 60)) for lock in range(rng.randrange(2, 25))]
            rng.shuffle(pot)
            W_p = sum(w for _, w in pot)
            k = rng.randrange(1, 12)
            P = rng.randrange(50_000, 10 ** 7)
            tot = {l: 0 for l, _ in pot}
            for u in range(W_p):
                out = {}
                sim._draw(pot, W_p, k, P, u, out)
                self.assertEqual(sum(out.values()), P)
                for l, a in out.items():
                    tot[l] += a
            for l, w in pot:
                self.assertLessEqual(abs(tot[l] / W_p - P * w / W_p), 1.0)

    def test_seed_order_changes_with_the_seed_and_not_with_the_encoding(self):
        locks = list(range(100))
        a = sorted(locks, key=lambda l: sim.pot_key(1, l))
        b = sorted(locks, key=lambda l: sim.pot_key(2, l))
        self.assertNotEqual(a, b)
        self.assertNotEqual(a, locks)


class Sizes(unittest.TestCase):
    def test_sizes_from_the_encodings(self):
        self.assertEqual(sim.OUTPUT_BYTES, 42)
        self.assertEqual(sim.OUTPUT_WU, 168)
        self.assertEqual(sim.P2PQH_INPUT_WU, 5_428)
        self.assertEqual(sim.P2PQH_SPEND_VB, 1_357)
        self.assertEqual(sim.coinbase_weight(65), 11_183)
        self.assertEqual(sim.coinbase_weight(1), 431)
        self.assertEqual(sim.block_overhead_weight(1), 484)


class Lottery(unittest.TestCase):
    def test_expected_points_are_exact_and_amounts_within_a_unit(self):
        # Every seed residue u in [0, W_p) once: the expectation over a uniform u, computed exactly.
        rng = random.Random(4)
        for _ in range(20):
            K = 16
            ws = {lock: rng.randrange(1, 40) for lock in range(10, 10 + rng.randrange(3, 30))}
            ws[1] = 400                              # a direct lock, the finder
            W = sum(ws.values())
            pot = {l: w for l, w in ws.items() if l != 1 and w * K < W}
            if not pot:
                continue
            W_p = sum(pot.values())
            k = max(1, -(-W_p * K // W))
            V = 10 ** 7
            tot = {l: 0 for l in pot}
            P = None
            for u in range(W_p):
                out = sim.split(ws, 1, V, K, u)
                if P is None:
                    P = V - sum(a for l, a in out.items() if l not in pot)
                for l in pot:
                    tot[l] += out.get(l, 0)
            for l, w in pot.items():
                # mean amount = P * w / W_p, up to one unit (points differ by at most one unit)
                self.assertLessEqual(abs(tot[l] / W_p - P * w / W_p), 1.0, (l, w, k))


class Uncles(unittest.TestCase):
    def mk(self, sid, parent, uncles=()):
        s = sim.Share()
        s.sid, s.parent = sid, parent
        s.height = 0 if parent is None else parent.height + 1
        s.uncles = tuple(uncles)
        return s

    def test_rules(self):
        g = self.mk(0, None)
        a1 = self.mk(1, g)
        a2 = self.mk(2, a1)
        a3 = self.mk(3, a2)
        a4 = self.mk(4, a3)
        b1 = self.mk(5, g)        # sibling of a1: parent g
        b2 = self.mk(6, a1)       # sibling of a2
        b3 = self.mk(7, a2)       # sibling of a3
        c3 = self.mk(8, b2)       # child of an orphan: its parent is not an ancestor
        b4 = self.mk(9, a3)       # sibling of a4
        allshares = [g, a1, a2, a3, a4, b1, b2, b3, c3, b4]
        by_h = {}
        for s in allshares:
            by_h.setdefault(s.height, []).append(s)
        known = lambda u: True
        # a new share at height 5 on a4: uncles at heights 2..4 whose parent is an ancestor
        got = sim.eligible_uncles(a4, 5, 3, known, by_h, 4)
        self.assertEqual([u.sid for u in got], [6, 7, 9])          # b1 too deep (height 1), c3 parent not ancestor
        self.assertEqual([u.sid for u in sim.eligible_uncles(a4, 5, 1, known, by_h, 4)], [9])
        self.assertEqual(sim.eligible_uncles(a4, 5, 0, known, by_h, 4), [])
        self.assertEqual([u.sid for u in sim.eligible_uncles(a4, 5, 3, known, by_h, 2)], [6, 7])
        self.assertEqual([u.sid for u in sim.eligible_uncles(a4, 5, 3, lambda u: u.sid != 7, by_h, 4)], [6, 9])
        # already named by an ancestor
        a4b = self.mk(10, a3, uncles=[b2])
        by_h[4].append(a4b)
        self.assertEqual([u.sid for u in sim.eligible_uncles(a4b, 5, 3, known, by_h, 4)], [7, 4, 9])


class ForkChoice(unittest.TestCase):
    def mk(self, sid, parent, work, uncles=()):
        s = sim.Share()
        s.sid, s.parent, s.work, s.uncles = sid, parent, work, tuple(uncles)
        s.height = 0 if parent is None else parent.height + 1
        s.jump = parent
        s.cw = (0 if parent is None else parent.cw) + work + sum(u.work for u in uncles)
        return s

    def test_an_uncle_from_the_other_branch_counts_once_when_asked(self):
        g = self.mk(0, None, 0)
        f = self.mk(1, g, 10)
        x1, y1 = self.mk(2, f, 10), self.mk(3, f, 10)
        x2 = self.mk(4, x1, 10, uncles=[y1])          # the private branch names the other branch's first share
        y2 = self.mk(5, y1, 10)
        spec = [sim.NodeSpec("n", "desktop", 1.0, 0.0, 0.0)]
        full = sim.Engine(sim.Params(), spec, 1)
        once = sim.Engine(sim.Params(fork_once=True), spec, 1)
        self.assertEqual(full.diff(x2, y2), 10)       # y1 counted on both sides
        self.assertEqual(once.diff(x2, y2), 0)        # counted for its own branch only: a tie
        self.assertEqual(once.diff(x2, x1), x2.cw - x1.cw)
        y3 = self.mk(6, y2, 10, uncles=[x1])          # the other side names x1 back: the corrections cancel
        self.assertEqual(once.diff(x2, y3), -10)
        self.assertEqual(full.diff(x2, y3), -10)


class EngineChecks(unittest.TestCase):
    def specs(self):
        rng = random.Random(9)
        return sim.population("nobig", rng, total=20_000.0)

    def run_small(self, seed):
        p = sim.Params(window=50)
        return sim.Engine(p, self.specs(), seed, warm=600.0, end=4_000.0).run()

    def test_deterministic_from_the_seed(self):
        a, b = self.run_small(5), self.run_small(5)
        self.assertEqual(len(a.shares), len(b.shares))
        self.assertEqual(a.rev, b.rev)
        self.assertNotEqual(self.run_small(6).rev, a.rev)

    def test_window_matches_a_walk_over_the_ancestors(self):
        e = self.run_small(7)
        p = e.p
        for s in e.shares[-200:]:
            want = [0] * e.n
            x = s
            for _ in range(p.window):
                if x.parent is None:
                    break
                want[x.node] += x.work
                for u in x.uncles:
                    pen = u.work * p.penalty_num // p.penalty_den
                    want[u.node] += u.work - pen
                    want[x.node] += pen
                x = x.parent
            self.assertEqual(list(e.window(s)), want)
            h = s.height // 2
            y = s
            while y.height > h:
                y = y.parent
            self.assertIs(s.ancestor(h), y)

    def test_one_node_without_latency_never_forks_and_keeps_the_interval(self):
        p = sim.Params(window=100)
        e = sim.Engine(p, [sim.NodeSpec("solo", "desktop", 20_000.0, 0.0, 0.0)], 1, warm=0.0, end=40_000.0).run()
        st, tip = e.chain_stats(0.0, 40_000.0)
        self.assertEqual(st[0]["lost"] + st[0]["uncle"], 0)
        self.assertAlmostEqual(tip.time / tip.height, 10.0, delta=0.5)

    def test_expected_rewards_add_up_under_either_payout_rule(self):
        for pay in ("parent", "own"):
            p = sim.Params(window=50, pay=pay)
            e = sim.Engine(p, self.specs(), 5, warm=600.0, end=4_000.0).run()
            self.assertAlmostEqual(sum(e.rev) / e.rev_total, 1.0, places=9)

    def test_stubborn_strategies_run_and_keep_the_accounts(self):
        for strategy in ("selfish", "stubborn:L", "stubborn:F", "stubborn:T1", "stubborn:LFT2"):
            rng = random.Random(3)
            specs = sim.honest_for_attack(rng, 0.4, total=20_000.0)
            specs[0].strategy, specs[0].uncle_policy = strategy, "all"
            e = sim.Engine(sim.Params(window=200), specs, 4, warm=600.0, end=6_000.0).run()
            self.assertAlmostEqual(sum(e.rev) / e.rev_total, 1.0, places=9)
            tip = e.best_tip()
            self.assertGreater(tip.height, 100)

    def test_below_the_floor_the_interval_stretches(self):
        # 5 kH/s x 10 s = 50,000 hashes < 2^16: shares need 65,536 hashes, one per 13.1 s
        p = sim.Params(window=100)
        e = sim.Engine(p, [sim.NodeSpec("solo", "desktop", 5_000.0, 0.0, 0.0)], 1, warm=0.0, end=40_000.0).run()
        tip = e.best_tip()
        self.assertAlmostEqual(tip.time / tip.height, 65_536 / 5_000, delta=0.7)


class ForkStart(unittest.TestCase):
    """The comparison of design §5.5, in the terms of the `forkstart` experiment."""

    N = experiments.FS_N

    def chain(self, rate, begin, end, to):
        """Sums of a chain that makes `rate` at each main height but from `begin` to `end`."""
        out = [0.0]
        for h in range(1, to + 1):
            out.append(out[-1] + (0.0 if begin < h <= end else rate))
        return out

    def test_a_steady_chain_is_worth_its_rate_and_one_that_has_begun_half_of_it_at_most(self):
        n = self.N
        c = self.chain(1.0, 0, 0, 6 * n)
        self.assertAlmostEqual(experiments.fs_shown(c, 6 * n), 1.0)
        self.assertAlmostEqual(experiments.fs_shown(c, n // 2), 0.5)

    def test_a_node_that_ran_through_a_pause_remembers_what_a_joining_one_does_not_see(self):
        n = self.N
        c = self.chain(1.0, 5 * n, 7 * n, 7 * n)
        self.assertEqual(experiments.fs_shown(c, 7 * n), 0.0)
        # A window of full work that ended two windows ago, spread over the three since it began.
        self.assertAlmostEqual(experiments.fs_own(c, 7 * n, 0), 1 / 3)
        # What it needs falls as the pause goes on and never to nothing.
        d = self.chain(1.0, 5 * n, 9 * n, 9 * n)
        self.assertAlmostEqual(experiments.fs_own(d, 9 * n, 0), 1 / 5)

    def test_the_rule_as_built_leads_no_node_round(self):
        got = experiments.fs_circles(7, 3_000)
        self.assertEqual(got["built"], 0)
        self.assertGreater(got["older"], 0)


class Pause(unittest.TestCase):
    """What of a gap the schedule skips (design §5.3), in the terms of the `pause` experiment."""

    BUILT, NONE = experiments.PA_RULES[2][1:], experiments.PA_RULES[0][1:]

    def test_the_work_before_a_pause_keeps_its_pay(self):
        before, after, _ = experiments.pa_pause(*self.NONE, 12)
        self.assertLess(before, .55)
        self.assertGreater(after, 3)
        before, after, _ = experiments.pa_pause(*self.BUILT, 12)
        self.assertGreater(before, .97)
        self.assertLess(after, 1.05)

    def test_a_pool_that_lost_most_of_its_rate_finds_its_way(self):
        first, second, _, settled = experiments.pa_loss(*self.BUILT, .02, 12, 1)
        self.assertEqual(first, experiments.pa_loss(*self.NONE, .02, 12, 1)[0])
        self.assertLess(second, 1.0)
        self.assertLess(settled, 4.0)

    def test_header_times_neither_make_nor_repeat_a_gap(self):
        def interval(gap, latest, seed):
            return experiments.pa_interval(gap, latest, .02, .6, experiments.pa_oldest, seed)
        for seed in range(4):
            self.assertLess(interval(*self.BUILT, seed), 10.5)
        # With the last share's own time as the clock the same hour is skipped twice, and the pool stops.
        self.assertGreater(interval(1_800, False, 3), 1_000)

    def test_a_pool_too_weak_for_the_floor_does_not_owe_shares_when_it_is_stronger(self):
        shares, window, settled = experiments.pa_weak(False, 2e3, 7, 1e5)
        self.assertGreater(shares, 50_000)
        self.assertLess(window, 50)
        self.assertGreater(settled, 9)
        for days in (1, 7):
            shares, window, settled = experiments.pa_weak(True, 2e3, days, 1e5)
            self.assertLess(shares, 1.1 * 8_640)
            self.assertGreater(window, 600)
            self.assertLess(settled, 2)

    def test_a_party_alone_before_the_pool_is_back_takes_less_with_the_limit(self):
        pays = [experiments.pa_alone(limit, 1e6, .01, 3_600)[0] for limit in (False, True)]
        self.assertLess(pays[0], .55)
        self.assertGreater(pays[1], .8)

    def test_one_share_with_an_old_time_does_not_stop_a_pool_after_a_pause(self):
        self.assertLess(experiments.pa_old_time(*self.BUILT, 12), 10)
        self.assertGreater(experiments.pa_old_time(1_800, False, 12), 365 * 86_400)


class Ceiling(unittest.TestCase):
    """A schedule that asks for more than main does (design §5.3), in the terms of the `ceiling` experiment."""

    NEITHER, AHEAD, BUILT = (rule[1:] for rule in experiments.CE_RULES)

    def test_far_from_the_ceiling_it_is_the_model_of_a_pause(self):
        for hours in (1, 12):
            a = experiments.pa_pause(1_800, True, hours)
            b = experiments.ce_pause("main", hours, *self.BUILT)
            self.assertAlmostEqual(b[1], a[1], delta=.02)
            self.assertEqual(b, experiments.ce_pause("main", hours, *self.NEITHER))

    def test_shares_are_easier_than_blocks_again_as_soon_as_main_allows(self):
        before, built = (experiments.ce_jump("main", 1.0, 30, *rule, 1, days=2)[0] for rule in (self.NEITHER, self.BUILT))
        self.assertGreater(before, 24)
        self.assertLess(built, 12)

    def test_a_party_on_easy_main_parents_does_not_push_the_schedule(self):
        neither, ahead, built = (experiments.ce_push("testnet", 1.0, 1.0, 12, *rule, 1)
                                 for rule in (self.NEITHER, self.AHEAD, self.BUILT))
        self.assertGreater(neither[1], 1.5 * 86_400)
        self.assertEqual(ahead[1], 86_400)
        self.assertGreater(ahead[0], 24)
        self.assertLess(built[1], 1_800)
        self.assertEqual(built[0], 0)


if __name__ == "__main__":
    unittest.main()
