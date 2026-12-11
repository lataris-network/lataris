"""[ADDR-1]: the shared vectors of the TypeScript SDK and the consensus address vectors."""

from __future__ import annotations

import unittest

from lataris_sdk import AddressError, encode_address, is_valid_address, parse_address

from .vectors import RULES, WAL8


class SharedVectors(unittest.TestCase):
    def test_valid_vectors_parse_and_encode_back(self) -> None:
        for v in WAL8["address_vectors"]["valid"]:
            with self.subTest(address=v["address"]):
                active = v.get("active_versions", [])
                a = parse_address(v["address"], active_versions=active)
                self.assertEqual(a.network, v["network"])
                self.assertEqual(a.kind, v["kind"])
                self.assertEqual(a.program.hex(), v["program"])
                self.assertEqual(encode_address(v["network"], v["kind"], bytes.fromhex(v["program"])), v["address"])
                self.assertEqual(parse_address(v["address"].upper(), active_versions=active).address, v["address"])
                self.assertTrue(is_valid_address(v["address"], v["network"], active_versions=active))

    def test_invalid_vectors_fail_with_the_expected_reason(self) -> None:
        for v in WAL8["address_vectors"]["invalid"]:
            with self.subTest(address=v["address"], why=v["why"]):
                with self.assertRaises(AddressError) as cm:
                    parse_address(v["address"], active_versions=v.get("active_versions", []))
                self.assertEqual(cm.exception.reason, v["reason"])

    def test_savings_addresses_only_when_the_caller_says_they_are_active(self) -> None:
        """ADR 0020: versions 3 and 4 are refused by default, and with a list naming only the other."""
        savings = [v for v in WAL8["address_vectors"]["valid"] if "active_versions" in v]
        self.assertGreaterEqual(len(savings), 4)
        for v in savings:
            with self.subTest(address=v["address"]):
                for active in ((), [], [1, 2]):
                    with self.assertRaises(AddressError) as cm:
                        parse_address(v["address"], v["network"], active_versions=active)
                    self.assertEqual(cm.exception.reason, "inactive")
                self.assertFalse(is_valid_address(v["address"], v["network"]))
                other = 4 if v["kind"] == "p2slh" else 3
                self.assertFalse(is_valid_address(v["address"], v["network"], active_versions=[other]))
                self.assertTrue(is_valid_address(v["address"], v["network"], active_versions=[1, 2, 3, 4]))
        for bad in (0, 6, 255):
            with self.assertRaises(AddressError):
                parse_address(WAL8["addresses"]["A"], active_versions=[bad])

    def test_a_policy_tree_address_only_when_the_caller_says_it_is_active(self) -> None:
        """ADR 0019: version 5 is opt-in; without it, it is an unsupported version."""
        tree = WAL8["policy_tree_vectors"]
        self.assertGreaterEqual(len(tree["valid"]), 3)
        for v in tree["valid"]:
            with self.subTest(address=v["address"]):
                a = parse_address(v["address"], v["network"], active_versions=v["active_versions"])
                self.assertEqual((a.kind, a.network, a.program.hex()), ("p2pt", v["network"], v["program"]))
                self.assertEqual(encode_address(v["network"], "p2pt", bytes.fromhex(v["program"])), v["address"])
                for active in ((), [], [3, 4]):
                    with self.assertRaises(AddressError) as cm:
                        parse_address(v["address"], v["network"], active_versions=active)
                    self.assertEqual(cm.exception.reason, "version")
                self.assertTrue(is_valid_address(v["address"], v["network"], active_versions=[1, 2, 3, 4, 5]))
        for v in tree["invalid"]:
            with self.subTest(address=v["address"], why=v["why"]):
                with self.assertRaises(AddressError) as cm:
                    parse_address(v["address"], active_versions=v.get("active_versions", []))
                self.assertEqual(cm.exception.reason, v["reason"])

    def test_another_networks_address_names_both(self) -> None:
        main = WAL8["addresses"]["MAIN"]
        with self.assertRaises(AddressError) as cm:
            parse_address(main, "regtest")
        self.assertEqual((cm.exception.reason, cm.exception.found, cm.exception.expected), ("network", "main", "regtest"))
        self.assertFalse(is_valid_address(main, "regtest"))


class ConsensusVectors(unittest.TestCase):
    """``testdata/consensus/rules.json``: the address vectors every implementation must agree on."""

    def test_every_address_vector(self) -> None:
        vectors = RULES["addresses"]
        self.assertGreaterEqual(len(vectors), 18)
        for v in vectors:
            with self.subTest(address=v["address"], comment=v["comment"]):
                if v["valid"]:
                    a = parse_address(v["address"], v["network"])
                    self.assertEqual(a.version, v["version"])
                    self.assertEqual(a.program.hex(), v["program"])
                    self.assertEqual(a.address, v["address"].lower())
                    self.assertEqual(encode_address(a.network, a.kind, a.program), v["address"].lower())
                else:
                    with self.assertRaises(AddressError):
                        parse_address(v["address"], v["network"])


class Edges(unittest.TestCase):
    def test_surrounding_space_and_non_ascii_are_refused(self) -> None:
        a = WAL8["addresses"]["A"]
        for bad in (f" {a}", f"{a}\n", a.replace("q", "q́", 1), a + "x" * 60):
            with self.subTest(bad=bad):
                with self.assertRaises(AddressError) as cm:
                    parse_address(bad)
                self.assertEqual(cm.exception.reason, "encoding")

    def test_encode_refuses_a_wrong_length(self) -> None:
        with self.assertRaises(AddressError):
            encode_address("main", "p2pqh", bytes(31))


if __name__ == "__main__":
    unittest.main()
