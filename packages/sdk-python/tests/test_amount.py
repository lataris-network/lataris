"""Exact amounts: no float ever."""

from __future__ import annotations

import unittest
from decimal import Decimal

from lataris_sdk import (
    MAX_MONEY,
    AmountError,
    ResponseError,
    format_ltr,
    format_ltr_fixed,
    parse_ltr,
    read_amount,
    to_positive_units,
    to_units,
)

from .vectors import WAL8


class Amounts(unittest.TestCase):
    def test_shared_vectors(self) -> None:
        for units, text in WAL8["coins_text"]:
            with self.subTest(units=units):
                self.assertEqual(format_ltr(int(units)), text)
                self.assertEqual(parse_ltr(text), int(units))

    def test_parse(self) -> None:
        self.assertEqual(parse_ltr("1.5"), 150_000_000)
        self.assertEqual(parse_ltr("0.00000001"), 1)
        self.assertEqual(parse_ltr("21000000"), MAX_MONEY)
        self.assertEqual(parse_ltr("12.34500000"), 1_234_500_000)

    def test_refusals_name_a_reason(self) -> None:
        cases = {
            "0.000000001": "precision",
            "21000000.00000001": "range",
            "-1": "syntax",
            "+1": "syntax",
            "1e3": "syntax",
            ".5": "syntax",
            "5.": "syntax",
            "1,5": "syntax",
            " 1": "syntax",
            "1\n": "syntax",
            "1234567890": "syntax",
            "١": "syntax",  # an Arabic-Indic digit: not ASCII
        }
        for text, reason in cases.items():
            with self.subTest(text=text):
                with self.assertRaises(AmountError) as cm:
                    parse_ltr(text)
                self.assertEqual(cm.exception.reason, reason)

    def test_floats_and_bools_are_refused(self) -> None:
        for bad in (1.5, Decimal("1.5"), True):
            with self.subTest(bad=bad):
                with self.assertRaises(AmountError):
                    to_units(bad)  # type: ignore[arg-type]
        with self.assertRaises(AmountError):
            parse_ltr(1)  # type: ignore[arg-type]

    def test_units(self) -> None:
        self.assertEqual(to_units(5), 5)
        self.assertEqual(to_units("5"), 500_000_000)
        self.assertEqual(format_ltr_fixed(150_000_000), "1.50000000")
        with self.assertRaises(AmountError):
            to_units(MAX_MONEY + 1)
        with self.assertRaises(AmountError):
            to_units(-1)
        with self.assertRaises(AmountError) as cm:
            to_positive_units(0)
        self.assertEqual(cm.exception.reason, "zero")

    def test_results_carry_both_forms_and_they_must_agree(self) -> None:
        self.assertEqual(read_amount({"fee": "0.00001357", "fee_units": 1357}, "fee"), 1357)
        for bad in ({"fee": "0.00001357", "fee_units": 1358}, {"fee": "0.00001357"}, {"fee": 0.1, "fee_units": 1}):
            with self.subTest(bad=bad):
                with self.assertRaises(ResponseError):
                    read_amount(bad, "fee")


if __name__ == "__main__":
    unittest.main()
