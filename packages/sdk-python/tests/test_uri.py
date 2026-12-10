"""[WAL-8] payment links: the vectors shared with the TypeScript SDK and the Rust parser's tests."""

from __future__ import annotations

import unittest

from lataris_sdk import (
    AddressError,
    AmountError,
    PaymentRequest,
    PaymentUriError,
    TextError,
    check_text,
    format_payment_uri,
    is_payment_uri,
    parse_payment_uri,
)
from lataris_sdk.uri import MAX_TEXT_CHARS, MAX_URI_LEN

from .vectors import A, WAL8, fill

NET = WAL8["network"]


def want(request: dict) -> PaymentRequest:
    return PaymentRequest(
        address=fill(request["address"]),
        amount=int(request["amount"]) if "amount" in request else None,
        label=request.get("label"),
        message=request.get("message"),
    )


class SharedVectors(unittest.TestCase):
    def test_valid_links_and_their_canonical_form(self) -> None:
        for v in WAL8["uris"]["valid"]:
            with self.subTest(uri=v["uri"]):
                network = v.get("network", NET)
                got = parse_payment_uri(fill(v["uri"]), network)
                self.assertEqual(got, want(v["request"]))
                canonical = format_payment_uri(got, network)
                self.assertEqual(canonical, fill(v["canonical"]))
                self.assertEqual(parse_payment_uri(canonical, network), got)
                self.assertTrue(is_payment_uri(fill(v["uri"])))

    def test_invalid_links_fail_with_the_expected_reason(self) -> None:
        for v in WAL8["uris"]["invalid"]:
            with self.subTest(uri=v["uri"]):
                with self.assertRaises(PaymentUriError) as cm:
                    parse_payment_uri(fill(v["uri"]), NET)
                self.assertEqual(cm.exception.reason, v["reason"])
                if "why" in v:
                    self.assertIn(v["why"], str(cm.exception))

    def test_text_vectors(self) -> None:
        for text, expected in WAL8["text"]["valid"]:
            self.assertEqual(check_text("label", text), expected)
        for text in WAL8["text"]["invalid"]:
            with self.subTest(text=text):
                with self.assertRaises(TextError):
                    check_text("label", text)

    def test_causes(self) -> None:
        with self.assertRaises(PaymentUriError) as cm:
            parse_payment_uri(f"lataris:{A}?amount=0", NET)
        self.assertIsInstance(cm.exception.__cause__, AmountError)
        self.assertEqual(cm.exception.__cause__.reason, "zero")
        with self.assertRaises(PaymentUriError) as cm:
            parse_payment_uri(f"lataris:{A}?amount=0.000000001", NET)
        self.assertEqual(cm.exception.__cause__.reason, "precision")
        with self.assertRaises(PaymentUriError) as cm:
            parse_payment_uri(f"lataris:{A}?req-x=1", NET)
        self.assertEqual(cm.exception.key, "req-x")


class BuiltByRepetition(unittest.TestCase):
    """The cases the TypeScript tests build in code rather than in the vector file."""

    def test_256_characters_not_257(self) -> None:
        self.assertEqual(len(parse_payment_uri(f"lataris:{A}?label={'x' * MAX_TEXT_CHARS}", NET).label or ""), 256)
        with self.assertRaises(PaymentUriError) as cm:
            parse_payment_uri(f"lataris:{A}?label={'x' * (MAX_TEXT_CHARS + 1)}", NET)
        self.assertEqual(cm.exception.reason, "text")
        # Characters, not UTF-16 units or bytes.
        self.assertEqual(check_text("label", "\U0001F600" * 256), "\U0001F600" * 256)
        with self.assertRaises(TextError):
            check_text("label", "\U0001F600" * 257)

    def test_a_link_over_4096_bytes_is_refused_before_reading(self) -> None:
        with self.assertRaises(PaymentUriError) as cm:
            parse_payment_uri(f"lataris:{A}?x={'y' * MAX_URI_LEN}", NET)
        self.assertEqual(cm.exception.reason, "length")

    def test_will_not_write_a_link_too_long_to_read(self) -> None:
        long = "付" * MAX_TEXT_CHARS
        self.assertEqual(check_text("label", long), long)
        with self.assertRaises(PaymentUriError) as cm:
            format_payment_uri(PaymentRequest(address=A, amount=100_000_000, label=long, message=long))
        self.assertEqual(cm.exception.reason, "length")

    def test_format_refuses_float_zero_and_other_networks(self) -> None:
        with self.assertRaises(AmountError):
            format_payment_uri(PaymentRequest(address=A, amount=1.5))  # type: ignore[arg-type]
        with self.assertRaises(AmountError):
            format_payment_uri(PaymentRequest(address=A, amount=0))
        with self.assertRaises(AddressError):
            format_payment_uri(PaymentRequest(address=A), "main")

    def test_lone_surrogates_are_refused(self) -> None:
        with self.assertRaises(PaymentUriError) as cm:
            parse_payment_uri(f"lataris:{A}?label=\ud800", NET)
        self.assertEqual(cm.exception.reason, "encoding")


if __name__ == "__main__":
    unittest.main()
