"""Exact amounts.

An amount is an ``int`` number of base units (10^8 per LTR) or a decimal string of LTR. Nothing here
passes through a ``float``: ``0.1 + 0.2`` is not ``0.3``. The decimal syntax is the services' own
(``Amount::from_str`` in ``crates/ltr-primitives/src/amount.rs``, mirrored by
``packages/sdk/src/amount.ts``): 1 to 9 integer digits, then optionally a point and 1 to 8 decimals; no
sign, exponent, grouping or spaces.
"""

from __future__ import annotations

import re
from typing import Union

from .errors import AmountError, ResponseError

#: Base units in one LTR.
UNITS_PER_LTR = 100_000_000
#: The most that can ever exist: 21,000,000 LTR, in units (SPEC §0, ``MAX_MONEY``).
MAX_MONEY = 21_000_000 * UNITS_PER_LTR
#: The smallest output relayed ([POL-3]), and the smallest amount an invoice may ask for.
DUST_LIMIT = 5_000

_DECIMAL = re.compile(r"([0-9]{1,9})(?:\.([0-9]{1,8}))?", re.ASCII)
_TOO_PRECISE = re.compile(r"[0-9]{1,9}\.[0-9]{9,}", re.ASCII)

AmountInput = Union[int, str]


def parse_ltr(text: str) -> int:
    """``"1.5"`` -> ``150000000``. Raises ``AmountError`` for anything the wallet service would
    refuse. Zero is valid here; payment links and invoices refuse it separately."""
    if not isinstance(text, str):
        raise AmountError("type", 'an amount of LTR must be a decimal string, for example "1.5"')
    m = _DECIMAL.fullmatch(text)
    if m is None:
        if _TOO_PRECISE.fullmatch(text):
            raise AmountError("precision", f"{text!r} has more than 8 decimals")
        raise AmountError(
            "syntax",
            f"{text!r} is not a decimal number of LTR (digits, then optionally a point and up to 8 decimals)",
        )
    units = int(m.group(1)) * UNITS_PER_LTR + int((m.group(2) or "").ljust(8, "0"))
    if units > MAX_MONEY:
        raise AmountError("range", f"{text} LTR is more than 21,000,000 LTR")
    return units


def _check_units(units: int) -> int:
    # bool is an int subclass: True is not one unit.
    if not isinstance(units, int) or isinstance(units, bool):
        raise AmountError("type", "units must be an int (a float can lose precision)")
    if units < 0:
        raise AmountError("range", "an amount cannot be negative")
    return units


def format_ltr(units: int) -> str:
    """Units as the shortest decimal of LTR: ``150000000`` -> ``"1.5"``, ``1`` -> ``"0.00000001"``,
    ``0`` -> ``"0"``. The form payment links and the wallet API's parameters use."""
    u = _check_units(units)
    whole, frac = divmod(u, UNITS_PER_LTR)
    frac_text = str(frac).rjust(8, "0").rstrip("0")
    return f"{whole}.{frac_text}" if frac_text else str(whole)


def format_ltr_fixed(units: int) -> str:
    """Units with all 8 decimals, as the services' results show them: ``"1.50000000"``."""
    u = _check_units(units)
    whole, frac = divmod(u, UNITS_PER_LTR)
    return f"{whole}.{str(frac).rjust(8, '0')}"


def to_units(amount: AmountInput) -> int:
    """Units from ``int`` units or a decimal string of LTR, between 0 and 21,000,000 LTR. A ``float``
    is refused."""
    if isinstance(amount, str):
        return parse_ltr(amount)
    u = _check_units(amount)
    if u > MAX_MONEY:
        raise AmountError("range", "more than 21,000,000 LTR")
    return u


def to_positive_units(amount: AmountInput) -> int:
    """Like ``to_units``, and more than zero."""
    u = to_units(amount)
    if u == 0:
        raise AmountError("zero", "the amount must be more than zero")
    return u


def read_amount(obj: dict, key: str) -> int:
    """The amount ``key`` of a service result, in units. Results carry every amount twice
    (``"1.50000000"`` and ``key + "_units"``: ``150000000``); both are read and must agree."""
    if key not in obj or f"{key}_units" not in obj:
        raise ResponseError(f"the result has no {key} and {key}_units")
    text, units = obj[key], obj[f"{key}_units"]
    if not isinstance(text, str) or not isinstance(units, int) or isinstance(units, bool):
        raise ResponseError(f"{key} is not a decimal string with integer units")
    try:
        from_text = parse_ltr(text)
    except AmountError as e:
        raise ResponseError(f"{key}: {e}") from e
    if from_text != units:
        raise ResponseError(f"{key} ({text}) and {key}_units ({units}) disagree")
    return units
