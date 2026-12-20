"""Stage 0 of docs/design/p2pool.md: a discrete-event model of the share chain.

Standard library only, deterministic from a seed. The building blocks (ASERT step, share weight, window, split,
lottery, uncle rules) follow the design document's text; where the text leaves a choice open, the choice made
here is named in the README ("Interpretations"). Experiments live in experiments.py; tests in sim_test.py.

Two models:

- Engine: the full share chain with latency. Every miner runs a node with its own view, fork choice by
  cumulative work (uncles' work included, ties to the first seen), ASERT share targets, uncles (at most
  max_uncles, at most uncle_depth heights below the new share, penalty 20 %), propagation delays drawn per
  delivery, and optionally a selfish share miner. Rewards are counted as the exact expectation over main-block
  luck: every share (on any branch) is a main block with a probability proportional to its work, and as a
  block it pays its own window; so a miner's expected reward is the work-weighted mean of its fraction of each
  share's window.
- Linear chain: no latency and no forks, for the split, the lottery and K (where forks do not matter).
"""
import bisect
import hashlib
import heapq
import math
import random
from collections import deque

TWO256 = 1 << 256
UNIT = 100_000_000          # units per LTR
SUBSIDY = 5 * UNIT          # [SUBSIDY-1]


def compact_size_len(n):
    """Bytes of a CompactSize (SPEC §2)."""
    return 1 if n < 253 else 3 if n <= 0xFFFF else 5 if n <= 0xFFFF_FFFF else 9


# Sizes from the encodings (crates/ltr-primitives/src/transaction.rs, SPEC §3-§4); weight = 4 x base + witness.
OUTPUT_BYTES = 8 + 1 + compact_size_len(32) + 32                       # value, lock version, program: 42
OUTPUT_WU = 4 * OUTPUT_BYTES                                            # 168
P2PQH_WITNESS = 1 + compact_size_len(1_952) + 1_952 + compact_size_len(3_309) + 3_309      # 5,268 bytes
P2PQH_INPUT_WU = 4 * (32 + 4 + 4) + P2PQH_WITNESS                       # outpoint, sequence; 5,428 WU
P2PQH_SPEND_VB = P2PQH_INPUT_WU // 4                                    # 1,357 vB
BLOCK_WU = 800_000                                                      # main's max_block_weight ([BLK-4])
BLOCK_VB = BLOCK_WU // 4


def coinbase_weight(n_outputs, item_len=45):
    """Weight of a pool coinbase: version, one null input, n P2PQH outputs, lock time, one witness item."""
    base = 4 + compact_size_len(1) + 40 + compact_size_len(n_outputs) + n_outputs * OUTPUT_BYTES + 8
    return 4 * base + compact_size_len(1) + compact_size_len(item_len) + item_len


def block_overhead_weight(n_txs):
    """[BLK-4]: 4 x (header and transaction count)."""
    return 4 * (120 + compact_size_len(n_txs))


class Params:
    """The share chain's parameters (design §17), with the defaults proposed there."""

    def __init__(self, **kw):
        self.spacing = 10
        self.half_life = 1_800
        self.min_work = 1 << 16
        self.window = 4_320
        self.max_uncles = 4
        self.uncle_depth = 3          # an uncle's height is at least the new share's height minus this
        self.penalty_num = 1          # the uncle's miner gets work - floor(work * num / den); the namer the rest
        self.penalty_den = 5
        self.K = 128
        self.pot_floor = 50_000
        self.fork_uncles = True       # the fork choice counts named uncles' work (design §5.5)
        self.fork_uncle_den = 1       # ... at 1/den of their work (1: in full; 5: a fifth)
        self.fork_once = False        # comparing two branches, an uncle that is the other branch's own share
                                      # counts for that branch only (each share's work counted once)
        self.pay = "parent"           # a block pays its parent's window and its own work to its finder (§6.2);
                                      # "own": its own window, the uncles it names included (the first version)
        for k, v in kw.items():
            if not hasattr(self, k):
                raise TypeError(f"unknown parameter {k}")
            setattr(self, k, v)


# --------------------------------------------------------------------------------------------- ASERT, work

def trunc_div(a, b):
    """Signed division truncating toward zero ([DIFF-1])."""
    q = abs(a) // abs(b)
    return q if (a >= 0) == (b > 0) else -q


def asert(anchor_target, max_target, anchor_time, spacing, half_life, parent_height, parent_time, anchor_height=0):
    """[DIFF-1]'s ASERT step, as scripts/vectors/consensus_ref.py (sim_test checks they agree). The share chain
    anchors at its genesis (height 0): the genesis' child has anchor_target."""
    exponent = trunc_div(((parent_time - anchor_time) - spacing * (parent_height - anchor_height)) * 65536,
                         half_life)
    shifts = exponent >> 16
    frac = exponent & 0xFFFF
    factor = 65536 + ((195766423245049 * frac + 971821376 * frac ** 2 + 5127 * frac ** 3 + 2 ** 47) >> 48)
    t = anchor_target * factor
    t = t << shifts if shifts >= 0 else t >> -shifts
    t >>= 16
    if t == 0:
        return 1
    return min(t, max_target)


def work_of(target):
    """A share's weight ([CHAIN-1]'s formula, design §5.3)."""
    return TWO256 // (target + 1)


def target_for_work(work):
    return TWO256 // work - 1


# --------------------------------------------------------------------------------------------- split, lottery

def lottery_seed(tag):
    """Stands in for TaggedHash("LTR/p2plottery", chain id ‖ parent share id): 256 uniform bits."""
    return int.from_bytes(hashlib.sha256(b"LTR/p2plottery-sim" + repr(tag).encode()).digest(), "big")


def split(weights, finder, value, K, seed, pot_floor=50_000):
    """The split of design §6.2 and the lottery of §6.4. weights: {lock: weight} of the window (the finder's
    lock included, uncles adjusted); locks are ints whose order is their encoding's order. Returns
    {lock: amount}; the amounts sum to exactly `value`."""
    W = sum(weights.values())
    out = {}
    paid = 0
    pot = []
    for lock in sorted(weights):
        w = weights[lock]
        if w <= 0:
            continue
        if lock == finder or w * K >= W:
            a = value * w // W
            out[lock] = a
            paid += a
        else:
            pot.append((lock, w))
    if finder not in out:            # a finder with no weight in the window (cannot happen: its share is in it)
        out[finder] = 0
    P = value - paid
    if not pot or P < pot_floor:
        out[finder] += P
        return out
    W_p = sum(w for _, w in pot)
    k = max(1, -(-W_p * K // W))
    _draw(pot, W_p, k, P, seed % W_p, out)
    return out


def _draw(pot, W_p, k, P, u, out):
    """Point j at weight position floor((j W_p + u) / k) pays floor(P (j+1) / k) - floor(P j / k)."""
    i = 0
    edge = pot[0][1]                  # the end (exclusive) of lock i's weight interval
    for j in range(k):
        pos = (j * W_p + u) // k
        while pos >= edge:
            i += 1
            edge += pot[i][1]
        lock = pot[i][0]
        out[lock] = out.get(lock, 0) + P * (j + 1) // k - P * j // k


def pot_key(seed, lock):
    """Stands in for TaggedHash("LTR/p2plottery", seed ‖ lock encoding): the pot's order in one draw."""
    return hashlib.sha256(b"LTR/p2plottery-order" + seed.to_bytes(32, "big") + lock.to_bytes(8, "big")).digest()


def split_parent_fixed(parent_weights, own_work, finder, value, K, seed, pot_floor=50_000, seed_order=False):
    """The split of design §6.2 as changed after Stage 0: the direct set, the pot, k and the draw come from the
    parent's window alone; the new share's own work is paid to its finder directly. Nothing the share's miner
    chooses (its lock, its uncles) can move a point. seed_order=False orders the pot by lock encoding (the
    first version); True orders it by pot_key(seed, lock), as the design now says (§6.4), so that nobody can
    place its locks against the points' spacing."""
    Wpar = sum(parent_weights.values())
    W = Wpar + own_work
    if Wpar == 0:                          # the parent is the genesis: the finder is paid everything
        return {finder: value}
    out = {finder: value * own_work // W}
    paid = out[finder]
    pot = []
    for lock in sorted(parent_weights):
        w = parent_weights[lock]
        if w <= 0:
            continue
        if w * K >= Wpar:
            a = value * w // W
            out[lock] = out.get(lock, 0) + a
            paid += a
        else:
            pot.append((lock, w))
    P = value - paid
    if not pot or P < pot_floor:
        out[finder] += P
        return out
    if seed_order:
        pot.sort(key=lambda lw: pot_key(seed, lw[0]))
    W_p = sum(w for _, w in pot)
    k = max(1, -(-W_p * K // Wpar))
    _draw(pot, W_p, k, P, seed % W_p, out)
    return out


def split_design(parent_weights, own_work, finder, value, K, seed, pot_floor=50_000):
    """The split exactly as design §6.2–6.4 now state it (parent's window, pot in seed order)."""
    return split_parent_fixed(parent_weights, own_work, finder, value, K, seed, pot_floor, seed_order=True)


# --------------------------------------------------------------------------------------------- uncles

def eligible_uncles(parent, height, depth, known, by_height, max_uncles, accept=None):
    """Uncles a new share at `height` on `parent` may name (design §5.4, read as in the README): shares u with
    height(u) >= height - depth and < height, whose parent is an ancestor of the new share, that are not its
    ancestors and not named by an ancestor. known(u) says whether the miner has u; accept(u) is a miner's own
    filter. Oldest first, at most max_uncles."""
    if depth <= 0 or max_uncles <= 0:
        return []
    anc = []                                  # anc[d]: the ancestor at height - 1 - d
    x = parent
    for _ in range(depth + 1):
        if x is None:
            break
        anc.append(x)
        x = x.parent
    named = set()
    for a in anc[:depth]:
        for u in a.uncles:
            named.add(u.sid)
    out = []
    for hu in range(max(1, height - depth), height):
        same = anc[height - 1 - hu]
        par = anc[height - hu] if height - hu < len(anc) else None
        if par is None:
            continue
        for u in by_height.get(hu, ()):
            if u is same or u.parent is not par or u.sid in named or not known(u):
                continue
            if accept is not None and not accept(u):
                continue
            out.append(u)
            if len(out) == max_uncles:
                return out
    return out


# --------------------------------------------------------------------------------------------- the engine

class Share:
    __slots__ = ("sid", "parent", "height", "node", "time", "work", "uncles", "cw", "cum", "jump", "ctime",
                 "published", "child_target", "block")

    def ancestor(self, h):
        """The ancestor at height h (jump pointers: O(log n))."""
        x = self
        while x.height > h:
            j = x.jump
            x = j if j is not None and j.height >= h else x.parent
        return x


class NodeSpec:
    def __init__(self, label, kind, rate, access, verify, strategy="honest", uncle_policy="all"):
        self.label = label        # a name
        self.kind = kind          # a class for the tables ("big", "desktop", "slow", "phone", "attacker")
        self.rate = rate          # hashes per second
        self.access = access      # one-way access delay to the network core, seconds
        self.verify = verify      # time to verify a received share, seconds
        self.strategy = strategy  # "honest", "selfish" or "stubborn:<flags>" (Engine._flags)
        self.uncle_policy = uncle_policy   # "all", "own" (only its own shares) or "none"


class _Node:
    __slots__ = ("idx", "spec", "rate", "known", "pending", "tip", "gen", "private", "pub_tip")


class Net:
    """Delay of a share from node i to node j: (access_i + access_j + core + hops * relay) * jitter + verify_j,
    with a lognormal jitter of sigma `jitter` (median 1)."""

    def __init__(self, core=0.05, hops=2, relay=0.015, jitter=0.3, scale=1.0):
        self.core, self.hops, self.relay, self.jitter, self.scale = core, hops, relay, jitter, scale


FIND, RECV, RATE = 0, 1, 2


class Engine:
    def __init__(self, params, specs, seed, net=None, warm=43_200.0, end=172_800.0, init_rate=None,
                 main_ratio=None, rate_events=(), record_arrivals_at=None):
        self.p = params
        self.rng = random.Random(seed)
        self.net = net or Net()
        self.warm, self.end = warm, end
        self.n = len(specs)
        self.nodes = []
        for i, s in enumerate(specs):
            nd = _Node()
            nd.idx, nd.spec, nd.rate = i, s, s.rate
            nd.known = bytearray()
            nd.pending = {}
            nd.gen = 0
            nd.private = []
            self.nodes.append(nd)
        total = init_rate if init_rate is not None else sum(s.rate for s in specs)
        self.max_target = target_for_work(params.min_work)
        self.anchor_target = target_for_work(max(params.min_work, int(total * params.spacing)))
        # The main target: a share meets it with probability work(share) / main_work. Only its ceiling role
        # (the share target is never harder) matters here; main_ratio = main work / share work at the start.
        self.main_target = target_for_work(int(total * params.spacing * main_ratio)) if main_ratio else 1
        g = Share()
        g.sid, g.parent, g.height, g.node, g.time, g.work = 0, None, 0, -1, 0, 0
        g.uncles, g.cw, g.cum, g.jump, g.ctime, g.published = (), 0, (0,) * self.n, None, 0.0, True
        g.child_target, g.block = None, False
        self.genesis = g
        self.shares = [g]
        self.by_height = {0: [g]}
        for nd in self.nodes:
            self._mark_known(nd, g)
            nd.tip = g
            nd.pub_tip = g
        self.heap = []
        self.seq = 0
        self.now = 0.0
        self.rev = [0.0] * self.n           # expected reward (work-weighted window fractions)
        self.rev_total = 0.0
        self.found_work = [0] * self.n      # work found in the measured period, any branch
        self.hash_time = [0.0] * self.n     # hashes done in the measured period
        self.uncle_overflow = 0             # shares with more eligible uncles than max_uncles
        self.arrivals = [] if record_arrivals_at is not None else None
        self.arrivals_at = record_arrivals_at
        for t, i, r in rate_events:
            self._push(t, RATE, i, r)
        self._last_rate_t = 0.0

    # -- helpers
    def _push(self, t, kind, a, b):
        self.seq += 1
        heapq.heappush(self.heap, (t, self.seq, kind, a, b))

    @staticmethod
    def _mark_known(nd, s):
        k = nd.known
        if s.sid >= len(k):
            k.extend(b"\0" * (s.sid - len(k) + 4096))
        k[s.sid] = 1

    @staticmethod
    def _knows(nd, s):
        return s.sid < len(nd.known) and nd.known[s.sid] == 1

    def child_target(self, parent):
        t = parent.child_target
        if t is None:
            p = self.p
            t = asert(self.anchor_target, self.max_target, 0, p.spacing, p.half_life, parent.height, parent.time)
            t = max(t, self.main_target)
            parent.child_target = t
        return t

    def _mtp(self, s):
        times = []
        x = s
        while x is not None and len(times) < 11:
            times.append(x.time)
            x = x.parent
        times.sort()
        return times[len(times) // 2]

    def _delay(self, i, j):
        a, b, net = self.nodes[i].spec, self.nodes[j].spec, self.net
        base = (a.access + b.access) * net.scale + net.core + net.hops * net.relay
        return base * self.rng.lognormvariate(0.0, net.jitter) + b.verify

    def _reschedule(self, nd):
        nd.gen += 1
        if nd.rate > 0:
            w = work_of(self.child_target(nd.tip))
            self._push(self.now + self.rng.expovariate(nd.rate / w), FIND, nd.idx, nd.gen)

    def diff(self, a, b):
        """How much more work the branch ending at a has than the one ending at b, under the fork choice."""
        d = a.cw - b.cw
        if not self.p.fork_once or not self.p.fork_uncles:
            return d
        x, y = a, b
        if x.height > y.height:
            x = x.ancestor(y.height)
        elif y.height > x.height:
            y = y.ancestor(x.height)
        if x is y:
            return d                                  # one extends the other: no fork
        while x.parent is not y.parent:
            x, y = x.parent, y.parent
        # x and y are the first shares after the fork, on a's and b's sides. Only they can be named as uncles
        # by the other side (an uncle's parent is an ancestor of its namer), by shares at most uncle_depth above.
        den = self.p.fork_uncle_den
        if self._names(a, x.height, y):
            d -= y.work // den
        if self._names(b, y.height, x):
            d += x.work // den
        return d

    def _names(self, tip, h, u):
        """Whether a share of tip's line at heights h + 1 .. h + uncle_depth names u."""
        top = h + self.p.uncle_depth
        z = tip if tip.height <= top else tip.ancestor(top)
        while z is not None and z.height > h:
            if u in z.uncles:
                return True
            z = z.parent
        return False

    # -- shares
    def _make_share(self, nd):
        p = self.p
        parent = nd.tip
        s = Share()
        s.sid = len(self.shares)
        s.parent = parent
        s.height = parent.height + 1
        s.node = nd.idx
        s.time = max(int(self.now), self._mtp(parent) + 1)
        s.work = work_of(self.child_target(parent))
        pol = nd.spec.uncle_policy
        accept = None
        if pol == "own":
            accept = lambda u, i=nd.idx: u.node == i
        elif pol == "none":
            accept = lambda u: False
        cands = eligible_uncles(parent, s.height, p.uncle_depth, lambda u: self._knows(nd, u), self.by_height,
                                p.max_uncles + 1, accept)
        if len(cands) > p.max_uncles:
            self.uncle_overflow += 1
            cands = cands[:p.max_uncles]
        s.uncles = tuple(cands)
        c = [0] * self.n
        c[nd.idx] += s.work
        cw = parent.cw + s.work
        for u in s.uncles:
            pen = u.work * p.penalty_num // p.penalty_den
            c[u.node] += u.work - pen
            c[nd.idx] += pen
            if p.fork_uncles:
                cw += u.work // p.fork_uncle_den
        s.cw = cw
        s.cum = tuple(map(int.__add__, parent.cum, c))
        j = parent.jump
        if j is not None and j.jump is not None and parent.height - j.height == j.height - j.jump.height:
            s.jump = j.jump
        else:
            s.jump = parent
        s.ctime = self.now
        s.published = False
        s.child_target = None
        s.block = False
        self.shares.append(s)
        self.by_height.setdefault(s.height, []).append(s)
        self._mark_known(nd, s)
        if self.warm <= self.now <= self.end:
            self._account(s)
        return s

    def window(self, s):
        """Per-node weights of s's window: s and its window-1 nearest ancestors, with the uncles they name."""
        h0 = s.height - self.p.window
        if h0 <= 0:
            return s.cum
        base = s.ancestor(h0).cum
        return tuple(map(int.__sub__, s.cum, base))

    def _account(self, s):
        """s is a main block with a probability proportional to its work; as a block it pays, in expectation
        over the lottery (which is exact), each lock its PPLNS amount of the window it pays (design §6.2)."""
        if self.p.pay == "own":
            win = list(self.window(s))
        else:
            win = list(self.window(s.parent))
            win[s.node] += s.work
        W = sum(win)
        f = s.work / W
        rev = self.rev
        for k in range(self.n):
            if win[k]:
                rev[k] += f * win[k]
        self.rev_total += s.work
        self.found_work[s.node] += s.work

    def _publish(self, nd, s):
        s.published = True
        i = nd.idx
        for j in range(self.n):
            if j != i:
                self._push(self.now + self._delay(i, j), RECV, j, s)
        if self.arrivals is not None and i == self.arrivals_at:
            self.arrivals.append((self.now, s.sid, i))

    # -- events
    def _on_find(self, nd, gen):
        if gen != nd.gen:
            return
        s = self._make_share(nd)
        if nd.spec.strategy != "honest":
            self._selfish_found(nd, s)
        else:
            nd.tip = s
            self._publish(nd, s)
            nd.pub_tip = s
        self._reschedule(nd)

    def _on_recv(self, nd, s):
        if self._knows(nd, s):
            return
        missing = None
        if not self._knows(nd, s.parent):
            missing = s.parent
        else:
            for u in s.uncles:
                if not self._knows(nd, u):
                    missing = u
                    break
        if missing is not None:
            nd.pending.setdefault(missing.sid, []).append(s)
            return
        self._mark_known(nd, s)
        if self.arrivals is not None and nd.idx == self.arrivals_at:
            self.arrivals.append((self.now, s.sid, s.node))
        if nd.spec.strategy != "honest":
            self._selfish_recv(nd, s)
        elif self.diff(s, nd.tip) > 0:
            nd.tip = s
            self._reschedule(nd)
        waiting = nd.pending.pop(s.sid, None)
        if waiting:
            for w in waiting:
                self._on_recv(nd, w)

    def _on_rate(self, nd, r):
        self._integrate_hash()
        nd.rate = r
        self._reschedule(nd)

    def _integrate_hash(self):
        lo = max(self._last_rate_t, self.warm)
        hi = min(self.now, self.end)
        if hi > lo:
            for nd in self.nodes:
                self.hash_time[nd.idx] += nd.rate * (hi - lo)
        self._last_rate_t = self.now

    # -- the selfish share miner (Eyal and Sirer's strategy, measured in cumulative work), and the stubborn
    #    variants of Nayak, Kumar, Miller and Shi (2016): strategy "selfish", or "stubborn:" followed by any of
    #    L (lead-stubborn: when ahead and the public chain gains, publish only enough to tie, never to win),
    #    F (equal-fork-stubborn: a share found during a tie is kept private) and T<n> (trail-stubborn: keep
    #    mining the private branch while at most n shares behind, instead of giving up).
    @staticmethod
    def _flags(nd):
        st = nd.spec.strategy
        if not st.startswith("stubborn:"):
            return False, False, 0
        f = st.split(":", 1)[1]
        trail = 0
        if "T" in f:
            trail = int(f[f.index("T") + 1:])
        return "L" in f, "F" in f, trail

    def _publish_all(self, nd):
        for x in nd.private:
            self._publish(nd, x)
        nd.private.clear()

    def _selfish_found(self, nd, s):
        lead_st, fork_st, trail = self._flags(nd)
        race = (not nd.private) and nd.tip is not nd.pub_tip and self.diff(nd.tip, nd.pub_tip) >= 0
        trailing = trail > 0 and self.diff(nd.tip, nd.pub_tip) < 0
        nd.tip = s
        if race and not fork_st:
            self._publish(nd, s)
            nd.pub_tip = s
            return
        nd.private.append(s)
        if trailing and 2 * self.diff(s, nd.pub_tip) > -s.work:
            # caught up from behind (trail-stubborn): tie (publish all) or overtake (publish all and win)
            self._publish_all(nd)
            if self.diff(s, nd.pub_tip) > 0:
                nd.pub_tip = s

    def _selfish_recv(self, nd, s):
        if self.diff(s, nd.pub_tip) <= 0:
            return
        lead_st, fork_st, trail = self._flags(nd)
        nd.pub_tip = s
        lead = self.diff(nd.tip, s)
        if (trail and lead < 0 and 2 * lead >= -(2 * trail + 1) * s.work
                and s.ancestor(nd.tip.height) is not nd.tip):
            return                                     # trail-stubborn: keep mining its own branch
        if lead < 0:                                   # behind: give up, publish the abandoned shares
            self._publish_all(nd)
            nd.tip = s
            self._reschedule(nd)
        elif 2 * lead < 3 * s.work and not lead_st:    # level or one ahead: publish all (race, or win)
            self._publish_all(nd)
            if lead > 0:
                nd.pub_tip = nd.tip
        else:                                          # publish up to the public chain's work (a tie at most)
            while nd.private and self.diff(nd.private[0], s) <= s.work // 2:
                x = nd.private.pop(0)
                self._publish(nd, x)

    # -- run
    def run(self):
        for nd in self.nodes:
            self._reschedule(nd)
        heap = self.heap
        nodes = self.nodes
        stop = self.end + 120.0
        while heap:
            t, _, kind, a, b = heapq.heappop(heap)
            if t > stop:
                break
            self.now = t
            if kind == FIND:
                self._on_find(nodes[a], b)
            elif kind == RECV:
                self._on_recv(nodes[a], b)
            else:
                self._on_rate(nodes[a], b)
        self.now = stop
        self._integrate_hash()
        return self

    # -- results
    def best_tip(self):
        best = self.genesis
        for s in self.shares:
            if s.published and self.diff(s, best) > 0:
                best = s
        return best

    def chain_stats(self, t0=None, t1=None):
        """Per node: shares found, on the best chain, uncled (orphaned but named), lost; credited work
        (main-line work + 80 % of uncled work + the 20 % bonuses for naming) against found work."""
        t0 = self.warm if t0 is None else t0
        t1 = self.end - 60.0 if t1 is None else t1
        tip = self.best_tip()
        main = set()
        uncled = set()
        x = tip
        while x is not None:
            main.add(x.sid)
            for u in x.uncles:
                uncled.add(u.sid)
            x = x.parent
        p = self.p
        st = {i: dict(found=0, main=0, uncle=0, lost=0, fwork=0, cwork=0) for i in range(self.n)}
        for s in self.shares[1:]:
            if not (t0 <= s.ctime <= t1):
                continue
            d = st[s.node]
            d["found"] += 1
            d["fwork"] += s.work
            if s.sid in main:
                d["main"] += 1
                d["cwork"] += s.work
                for u in s.uncles:
                    st[s.node]["cwork"] += u.work * p.penalty_num // p.penalty_den
            elif s.sid in uncled:
                d["uncle"] += 1
                d["cwork"] += s.work - s.work * p.penalty_num // p.penalty_den
            else:
                d["lost"] += 1
        return st, tip


# --------------------------------------------------------------------------------------------- populations

def lognorm(rng, median, sigma=0.5):
    return median * rng.lognormvariate(0.0, sigma)


def population(name, rng, total=60_000.0):
    """Node populations for the engine. Fractions are of the pool's hash rate; access delays are one-way to
    the network core (seconds); verify is the time to check one share (desktop light-mode JIT 15 ms,
    design §2; a phone 100 ms, a conservative reading of "some tens of hashes a second")."""
    specs = []

    def add(kind, n, frac, access_median, verify, sigma=0.5):
        for i in range(n):
            specs.append(NodeSpec(f"{kind}{i}", kind, total * frac / n, lognorm(rng, access_median, sigma), verify))

    if name == "today":            # one miner with most of the hash power, a tail of desktops, slow links, phones
        add("big", 1, 0.85, 0.01, 0.0016, 0.0)
        add("desktop", 16, 0.08, 0.04, 0.015)
        add("slow", 4, 0.02, 0.5, 0.015)
        add("phone", 19, 0.05, 0.2, 0.10)
    elif name == "nobig":          # the same tail without the big miner
        add("desktop", 16, 0.65, 0.04, 0.015)
        add("slow", 4, 0.15, 0.5, 0.015)
        add("phone", 20, 0.20, 0.2, 0.10)
    else:
        raise ValueError(name)
    return specs


def honest_for_attack(rng, alpha, total=60_000.0):
    """An attacker (well connected, all its hash in one node) and 12 honest nodes sharing 1 - alpha."""
    specs = [NodeSpec("attacker", "attacker", total * alpha, 0.01, 0.0016, strategy="selfish", uncle_policy="own")]
    h = total * (1 - alpha)
    for i in range(8):
        specs.append(NodeSpec(f"desktop{i}", "desktop", h * 0.8 / 8, lognorm(rng, 0.04), 0.015))
    for i in range(2):
        specs.append(NodeSpec(f"slow{i}", "slow", h * 0.1 / 2, lognorm(rng, 0.5), 0.015))
    for i in range(2):
        specs.append(NodeSpec(f"phone{i}", "phone", h * 0.1 / 2, lognorm(rng, 0.2), 0.10))
    return specs


# --------------------------------------------------------------------------------------------- statistics

_T975 = {1: 12.706, 2: 4.303, 3: 3.182, 4: 2.776, 5: 2.571, 6: 2.447, 7: 2.365, 8: 2.306, 9: 2.262, 10: 2.228,
         11: 2.201, 12: 2.179, 13: 2.160, 14: 2.145, 15: 2.131, 16: 2.120, 17: 2.110, 18: 2.101, 19: 2.093,
         20: 2.086, 24: 2.064, 29: 2.045, 39: 2.023, 59: 2.001}


def mean_ci(xs):
    """Mean and the half-width of a 95 % confidence interval (Student's t over independent runs)."""
    n = len(xs)
    m = sum(xs) / n
    if n < 2:
        return m, float("nan")
    sd = math.sqrt(sum((x - m) ** 2 for x in xs) / (n - 1))
    df = n - 1
    t = _T975.get(df) or _T975[max(k for k in _T975 if k <= df)]
    return m, t * sd / math.sqrt(n)


def quantile(xs, q):
    ys = sorted(xs)
    if not ys:
        return float("nan")
    return ys[min(len(ys) - 1, int(q * len(ys)))]
