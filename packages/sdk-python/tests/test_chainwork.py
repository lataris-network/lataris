"""Chain work: compact targets against the consensus vectors, and work on top of a block."""

from __future__ import annotations

import unittest
from fractions import Fraction
from typing import Any, Dict, List

from lataris_sdk import NodeClient, block_work, target_from_compact
from lataris_sdk.errors import ResponseError

from .vectors import CONSENSUS


class Compact(unittest.TestCase):
    def test_consensus_vectors(self) -> None:
        for v in CONSENSUS["compact"]:
            with self.subTest(bits=hex(v["bits"])):
                if v["target"] is None:
                    with self.assertRaises(ValueError):
                        target_from_compact(v["bits"])
                else:
                    self.assertEqual(target_from_compact(v["bits"]), int(v["target"], 16))

    def test_block_work(self) -> None:
        # Regtest's limit: target 0x7fffff << 232, so a block is worth 2 hashes.
        self.assertEqual(block_work(0x207FFFFF), 2)
        # Main's genesis bits: target 0xffff << 216, about 2^24 hashes.
        self.assertEqual(block_work(0x1E00FFFF), (1 << 256) // ((0xFFFF << 216) + 1))


class FakeRpc:
    """A chain of five blocks, each worth 100 hashes, one minute apart; block 'f' is off the chain."""

    def __init__(self) -> None:
        self.headers: Dict[str, Dict[str, Any]] = {}
        for h in range(5):
            self.headers[f"b{h}"] = {
                "hash": f"b{h}",
                "height": h,
                "time": 1_000 + 60 * h,
                "mediantime": 1_000 + 60 * max(0, h - 1),
                "chainwork": format(100 * (h + 1), "064x"),
                "confirmations": 5 - h,
                **({"previousblockhash": f"b{h - 1}"} if h else {}),
            }
        self.headers["f"] = {"hash": "f", "height": 4, "time": 0, "chainwork": "00", "confirmations": -1}
        self.calls: List[str] = []
        self.best = "b4"
        #: Called with the method name before each answer, to change the chain mid-way.
        self.before: Any = None

    def call(self, method: str, params: List[Any]) -> Any:
        self.calls.append(method)
        if self.before:
            self.before(self, method)
        if method == "getblockheader":
            return dict(self.headers[params[0]])
        if method == "getbestblockhash":
            return self.best
        if method == "getblockcount":
            return self.headers[self.best]["height"]
        if method == "getblockhash":
            active = [h for h in self.headers.values() if h["height"] == params[0] and h["confirmations"] >= 1]
            return active[0]["hash"]
        raise AssertionError(method)

    def reorg_to_fork(self) -> None:
        """Replace b3 and b4 by a heavier fork g3, g4, g5 (each 100 hashes, from b2)."""
        for h in (3, 4):
            self.headers[f"b{h}"]["confirmations"] = -1
        for h in (3, 4, 5):
            self.headers[f"g{h}"] = {
                "hash": f"g{h}",
                "height": h,
                "time": 1_000 + 60 * h,
                "mediantime": 1_000 + 60 * (h - 1),
                "chainwork": format(100 * (h + 1), "064x"),
                "confirmations": 6 - h,
                "previousblockhash": "b2" if h == 3 else f"g{h - 1}",
            }
        for h in (0, 1, 2):
            self.headers[f"b{h}"]["confirmations"] = 6 - h
        self.best = "g5"


class WorkOnTop(unittest.TestCase):
    def test_work_on_top_counts_the_block_itself_and_everything_after(self) -> None:
        node = NodeClient(FakeRpc())  # type: ignore[arg-type]
        self.assertEqual(node.work_on_top("b4"), 100)
        self.assertEqual(node.work_on_top("b2"), 300)
        self.assertEqual(node.work_on_top("b0"), 500)
        self.assertEqual(node.work_on_top("f"), 0)

    def test_rate_and_seconds(self) -> None:
        node = NodeClient(FakeRpc())  # type: ignore[arg-type]
        # Medians of b4 and b0: 1,180 and 1,000.
        self.assertEqual(node.work_rate(window=4), Fraction(400, 180))
        self.assertEqual(node.seconds_of_work_on_top("b2", window=4), Fraction(300) / Fraction(400, 180))

    def test_a_tip_stamped_ahead_does_not_lower_the_rate(self) -> None:
        # [BLK-8] lets the tip's time run 7,200 s ahead; the rate uses the median time past instead.
        rpc = FakeRpc()
        honest = NodeClient(rpc).work_rate(window=4)  # type: ignore[arg-type]
        rpc.headers["b4"]["time"] += 7_200
        self.assertEqual(NodeClient(rpc).work_rate(window=4), honest)  # type: ignore[arg-type]
        self.assertEqual(
            NodeClient(rpc).seconds_of_work_on_top("b4", window=4),  # type: ignore[arg-type]
            Fraction(100) / Fraction(400, 180),
        )

    def test_a_missing_median_time_is_an_error(self) -> None:
        rpc = FakeRpc()
        del rpc.headers["b4"]["mediantime"]
        with self.assertRaises(ResponseError):
            NodeClient(rpc).work_rate(window=4)  # type: ignore[arg-type]

    def test_a_reorganisation_while_reading_gives_zero(self) -> None:
        # The payment's block b3 is active when its header is read, then the node switches to a
        # fork that does not contain it before the tip is read again.
        rpc = FakeRpc()

        def switch(fake: FakeRpc, method: str) -> None:
            if method == "getblockhash" and fake.best == "b4":
                fake.reorg_to_fork()

        rpc.before = switch
        self.assertEqual(NodeClient(rpc).work_on_top("b3"), 0)  # type: ignore[arg-type]

    def test_a_reorganisation_after_the_header_read_gives_zero(self) -> None:
        rpc = FakeRpc()
        seen = []

        def switch(fake: FakeRpc, method: str) -> None:
            seen.append(method)
            if seen.count("getblockheader") == 2 and fake.best == "b4":
                fake.reorg_to_fork()  # after the payment header, before the tip header

        rpc.before = switch
        self.assertEqual(NodeClient(rpc).work_on_top("b4"), 0)  # type: ignore[arg-type]

    def test_a_block_still_on_the_new_chain_counts_the_new_tip(self) -> None:
        rpc = FakeRpc()

        def switch(fake: FakeRpc, method: str) -> None:
            if method == "getblockhash" and fake.best == "b4":
                fake.reorg_to_fork()

        rpc.before = switch
        # b2 survives the switch; the second attempt reads the new tip g5 (chainwork 600).
        self.assertEqual(NodeClient(rpc).work_on_top("b2"), 600 - 200)  # type: ignore[arg-type]


if __name__ == "__main__":
    unittest.main()
