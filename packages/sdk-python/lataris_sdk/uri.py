"""Payment links (SPEC [WAL-8]): ``lataris:<address>?amount=<LTR>&label=<text>&message=<text>``.

The same steps, in the same order, as ``PaymentUri::parse`` and its ``Display`` in
``crates/ltr-wallet/src/payreq.rs`` (and ``packages/sdk/src/uri.ts``), so a link one accepts the other
accepts, and the canonical text is byte for byte the same. Vectors: ``packages/sdk/vectors/wal8.json``.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Optional

from .address import parse_address
from .amount import MAX_MONEY, format_ltr, parse_ltr
from .errors import AddressError, AmountError, PaymentUriError, TextError

#: The URI scheme (compared without regard to ASCII case).
URI_SCHEME = "lataris"
#: The longest link the wallets read, in UTF-8 bytes.
MAX_URI_LEN = 4_096
#: The longest label or message, in characters (Unicode code points).
MAX_TEXT_CHARS = 256

# Rust's `str::trim` removes Unicode White_Space. Python's `str.strip` uses another set (it also strips
# U+001C..U+001F), so the set is spelled out.
_WS = "\t\n\x0b\x0c\r \x85\xa0                　"
_SURROGATE = re.compile("[\ud800-\udfff]")
#: Control characters (Unicode Cc) and the text-direction controls (Unicode Bidi_Control).
_FORBIDDEN = re.compile("[\x00-\x1f\x7f-\x9f؜‎‏‪-‮⁦-⁩]")
_UNRESERVED = frozenset(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~")
_HEX = frozenset(b"0123456789ABCDEFabcdef")
_KEYS = ("amount", "label", "message")


@dataclass
class PaymentRequest:
    """What a payment link asks for. Label and message are shown to the payer, never trusted."""

    #: The address, canonical (lowercase) once parsed.
    address: str
    #: The exact amount, in units.
    amount: Optional[int] = None
    label: Optional[str] = None
    message: Optional[str] = None


def trim_white_space(text: str) -> str:
    """``text`` without leading and trailing Unicode White_Space, as Rust's ``str::trim``."""
    return text.strip(_WS)


def _ascii_lower(text: str) -> str:
    return "".join(chr(ord(c) + 32) if "A" <= c <= "Z" else c for c in text)


def utf8_length(text: str) -> int:
    """``text``'s length in UTF-8 bytes."""
    return len(text.encode("utf-8"))


def check_text(field: str, text: str) -> Optional[str]:
    """A label or message checked as the services check it: ``None`` when empty; ``TextError`` when
    longer than 256 characters or holding control or text-direction characters (U+061C, U+200E, U+200F,
    U+202A-U+202E, U+2066-U+2069), which can make text display in another order than stored."""
    if text == "":
        return None
    if len(text) > MAX_TEXT_CHARS:
        raise TextError("length", field, f"the {field} is longer than {MAX_TEXT_CHARS} characters")
    if _FORBIDDEN.search(text) or _SURROGATE.search(text):
        raise TextError("characters", field, f"the {field} contains control or text-direction characters")
    return text


def _percent_decode(raw: str, key: str) -> str:
    """``%XX`` escapes decoded into UTF-8 text; ``+`` stays a plus sign (RFC 3986, not form encoding)."""
    data = raw.encode("utf-8")
    out = bytearray()
    i = 0
    while i < len(data):
        b = data[i]
        if b == 0x25:
            pair = data[i + 1 : i + 3]
            if len(pair) != 2 or pair[0] not in _HEX or pair[1] not in _HEX:
                raise PaymentUriError("encoding", "a % must be followed by two hex digits", key=key)
            out.append(int(pair, 16))
            i += 3
        else:
            out.append(b)
            i += 1
    try:
        return bytes(out).decode("utf-8")
    except UnicodeDecodeError as e:
        raise PaymentUriError("encoding", "percent-encoded text is not UTF-8", key=key) from e


def percent_encode(text: str) -> str:
    """Percent-encode every UTF-8 byte except the RFC 3986 unreserved characters ``A-Z a-z 0-9 - . _ ~``."""
    return "".join(chr(b) if b in _UNRESERVED else f"%{b:02X}" for b in text.encode("utf-8"))


def is_payment_uri(text: str) -> bool:
    """True when ``text`` is meant as a payment link (its scheme is ``lataris:``); it may be invalid."""
    s = trim_white_space(text)
    colon = s.find(":")
    return colon >= 0 and _ascii_lower(s[:colon]) == URI_SCHEME


def parse_payment_uri(text: str, network: str) -> PaymentRequest:
    """Parse a payment link for ``network`` ([WAL-8]).

    Raises ``PaymentUriError`` (its ``reason`` says why; ``__cause__`` holds an ``AddressError``,
    ``AmountError`` or ``TextError``) for: another scheme; a link longer than 4,096 bytes; an address
    that is invalid or for another network (never "converted"); a parameter without ``=``; ``amount``,
    ``label`` or ``message`` given twice; bad ``%`` escapes or UTF-8; an amount that is malformed, zero
    or above 21,000,000 LTR; a label or message ``check_text`` refuses; any parameter whose name starts
    with ``req-`` (in any case: none is understood). Other parameters are ignored, and so is surrounding
    white space.
    """
    s = trim_white_space(text)
    if _SURROGATE.search(s):
        raise PaymentUriError("encoding", "the link is not valid text")
    if utf8_length(s) > MAX_URI_LEN:
        raise PaymentUriError("length", f"longer than {MAX_URI_LEN} bytes")
    colon = s.find(":")
    if colon < 0 or _ascii_lower(s[:colon]) != URI_SCHEME:
        raise PaymentUriError("scheme", "not a lataris: URI")
    rest = s[colon + 1 :]
    q = rest.find("?")
    address_text = rest if q < 0 else rest[:q]
    try:
        address = parse_address(address_text, network).address
    except AddressError as e:
        raise PaymentUriError("address", f"address: {e}") from e
    out = PaymentRequest(address=address)
    if q < 0:
        return out
    seen = set()
    for pair in rest[q + 1 :].split("&"):
        eq = pair.find("=")
        if eq < 0:
            raise PaymentUriError("parameter", f"parameter {pair!r} has no '='")
        name = pair[:eq]
        if name not in _KEYS:
            if _ascii_lower(name).startswith("req-"):
                raise PaymentUriError(
                    "required", f"it requires {name!r}, which this wallet does not understand", key=name
                )
            continue
        if name in seen:
            raise PaymentUriError("duplicate", f"{name} is given twice", key=name)
        seen.add(name)
        value = _percent_decode(pair[eq + 1 :], name)
        if name == "amount":
            try:
                units = parse_ltr(value)
            except AmountError as e:
                raise PaymentUriError(
                    "amount", "amount must be a decimal number of LTR with at most 8 decimals", key=name
                ) from e
            if units == 0:
                raise PaymentUriError("amount", "amount must be more than zero", key=name) from AmountError(
                    "zero", "the amount must be more than zero"
                )
            out.amount = units
        else:
            try:
                checked = check_text(name, value)
            except TextError as e:
                raise PaymentUriError("text", str(e), key=name) from e
            if checked is not None:
                setattr(out, name, checked)
    return out


def format_payment_uri(request: PaymentRequest, network: Optional[str] = None) -> str:
    """The canonical link: lowercase scheme and address, then ``amount`` (shortest decimal), ``label``
    and ``message`` (percent-encoded), each only when present, exactly as the wallet service writes it.

    With ``network``, the address must be for that network. Raises ``AddressError``, ``AmountError``
    (zero, not an ``int``, or above 21,000,000 LTR), ``TextError``, or ``PaymentUriError`` with reason
    ``length`` when the link would be longer than 4,096 bytes, which wallets refuse to read.
    """
    address = parse_address(request.address, network).address
    parts = []
    if request.amount is not None:
        amount = request.amount
        if not isinstance(amount, int) or isinstance(amount, bool):
            raise AmountError("type", "amount must be int units")
        if amount <= 0:
            raise AmountError("zero", "the amount must be more than zero")
        if amount > MAX_MONEY:
            raise AmountError("range", "more than 21,000,000 LTR")
        parts.append(f"amount={format_ltr(amount)}")
    for key in ("label", "message"):
        value = getattr(request, key)
        checked = None if value is None else check_text(key, value)
        if checked is not None:
            parts.append(f"{key}={percent_encode(checked)}")
    out = f"{URI_SCHEME}:{address}" + ("?" + "&".join(parts) if parts else "")
    n = utf8_length(out)
    if n > MAX_URI_LEN:
        raise PaymentUriError(
            "length",
            f"the label and message make the payment link {n} bytes long once encoded; at most {MAX_URI_LEN} are allowed",
        )
    return out
