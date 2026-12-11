"""Bech32m addresses (SPEC [ADDR-1], BIP350), checked in full.

The checks and their order follow ``Address::parse_active`` in ``crates/ltr-primitives/src/address.rs`` and
``packages/sdk/src/address.ts``: length and characters, case, separator, checksum and its variant,
version (and whether a savings version is active), padding, program length, prefix, network.

Savings addresses (ADR 0020): versions 3 (P2SLH, ``lt1r…``) and 4 (hybrid, ``lt1y…``) are accepted only
when the caller says they are active on the address's network (``active_versions``). This SDK knows no
chain state: read the activation from a node, or pass them only on a network that activates them at
genesis (regtest today). By default they are refused with reason ``inactive``.

Version 5 (a policy tree, ``p2pt``, ADR 0019, [PT-TREE]) is opt-in in the same way: it has an address only
where the caller names 5 in ``active_versions``; otherwise it is an unsupported version (reason
``version``), as in the Rust decoder (``crates/ltr-primitives``).
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import FrozenSet, Iterable, List, Optional, Sequence

from .errors import AddressError
from .network import HRP, NETWORKS

CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
_GENERATOR = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)
_BECH32_CONST = 1
_BECH32M_CONST = 0x2BC830A3
#: The longest segwit-style string BIP173 allows.
_MAX_LENGTH = 90

#: Output versions that have addresses: one ML-DSA-65 key, an M-of-N policy (SPEC §4), and, only where
#: savings outputs are active, one SLH-DSA key or a hybrid ML-DSA-65 and SLH-DSA pair (ADR 0020), and,
#: only where policy trees are active, the root of a policy tree (ADR 0019).
VERSIONS = {"p2pqh": 1, "p2pqms": 2, "p2slh": 3, "p2hyb": 4, "p2pt": 5}
_KIND_OF_VERSION = {v: k for k, v in VERSIONS.items()}
#: Versions with an address only where savings outputs are active.
SAVINGS_VERSIONS = frozenset({3, 4})
#: The policy tree: an address only where the caller says policy trees are active.
POLICY_TREE_VERSION = 5


def _active_versions(active_versions: Iterable[int]) -> FrozenSet[int]:
    """The opt-in versions (3, 4 and 5) named, refusing a list that names any version but 1 to 5."""
    out = set()
    for v in active_versions:
        if v in (1, 2):
            continue
        if v not in SAVINGS_VERSIONS and v != POLICY_TREE_VERSION:
            raise AddressError("version", f"active_versions may name only versions 3, 4 and 5, not {v!r}")
        out.add(v)
    return frozenset(out)


@dataclass(frozen=True)
class ParsedAddress:
    """A valid address."""

    #: The address in its canonical (lowercase) form.
    address: str
    network: str
    #: ``"p2pqh"``, ``"p2pqms"``, ``"p2slh"``, ``"p2hyb"`` or ``"p2pt"``.
    kind: str
    #: The 32-byte program.
    program: bytes

    @property
    def version(self) -> int:
        """The output version (1 to 4)."""
        return VERSIONS[self.kind]


def _polymod(values: Sequence[int]) -> int:
    chk = 1
    for v in values:
        top = chk >> 25
        chk = ((chk & 0x1FFFFFF) << 5) ^ v
        for i, g in enumerate(_GENERATOR):
            if (top >> i) & 1:
                chk ^= g
    return chk


def _hrp_expand(hrp: str) -> List[int]:
    codes = [ord(c) for c in hrp]
    return [c >> 5 for c in codes] + [0] + [c & 31 for c in codes]


def _checksum(hrp: str, data: Sequence[int]) -> List[int]:
    pm = _polymod(_hrp_expand(hrp) + list(data) + [0] * 6) ^ _BECH32M_CONST
    return [(pm >> (5 * (5 - i))) & 31 for i in range(6)]


def _to_five(data: bytes) -> List[int]:
    out: List[int] = []
    acc = bits = 0
    for b in data:
        acc = ((acc << 8) | b) & 0xFFF
        bits += 8
        while bits >= 5:
            bits -= 5
            out.append((acc >> bits) & 31)
    if bits:
        out.append((acc << (5 - bits)) & 31)
    return out


def _to_eight(groups: Sequence[int]) -> Optional[bytes]:
    """5-bit groups as bytes; ``None`` when the padding is 5 bits or more, or not zero."""
    out = bytearray()
    acc = bits = 0
    for g in groups:
        acc = ((acc << 5) | g) & 0x1FFF
        bits += 5
        while bits >= 8:
            bits -= 8
            out.append((acc >> bits) & 0xFF)
    if bits >= 5 or ((acc << (8 - bits)) & 0xFF) != 0:
        return None
    return bytes(out)


def parse_address(text: str, network: Optional[str] = None, *, active_versions: Iterable[int] = ()) -> ParsedAddress:
    """Parse an address and, when ``network`` is given, require it to be for that network.

    Upper-case addresses (as QR codes carry them) are accepted; mixed case is not. The text is taken as
    it is: surrounding spaces make it invalid. Savings addresses (versions 3 and 4) only when
    ``active_versions`` names them; otherwise reason ``inactive``. A policy-tree address (version 5) likewise,
    otherwise reason ``version``. Raises ``AddressError``.
    """
    active = _active_versions(active_versions)
    if not isinstance(text, str) or not text:
        raise AddressError("encoding", "no address given")
    if len(text) > _MAX_LENGTH:
        raise AddressError("encoding", "too long to be an address")
    if any(not 33 <= ord(c) <= 126 for c in text):
        raise AddressError("encoding", "an address holds only letters and digits")
    lower = text.lower()
    if text != lower and text != text.upper():
        raise AddressError("case", "an address is all lowercase or all uppercase, never mixed")
    sep = lower.rfind("1")
    if sep < 1 or len(lower) - sep - 1 < 6:
        raise AddressError("encoding", "not a bech32m address (no separator or too short)")
    hrp = lower[:sep]
    data: List[int] = []
    for c in lower[sep + 1 :]:
        v = CHARSET.find(c)
        if v < 0:
            raise AddressError("encoding", f"the character {c!r} is not used in addresses")
        data.append(v)
    pm = _polymod(_hrp_expand(hrp) + data)
    if pm == _BECH32_CONST:
        raise AddressError("variant", "the address has a plain Bech32 checksum; Lataris addresses use Bech32m")
    if pm != _BECH32M_CONST:
        raise AddressError("checksum", "the address checksum is wrong (a typo?)")
    payload = data[:-6]
    version = payload[0] if payload else None
    kind = _KIND_OF_VERSION.get(version) if version is not None else None
    if kind is None:
        raise AddressError("version", f"unsupported address version {'(none)' if version is None else version}")
    if version == POLICY_TREE_VERSION and version not in active:
        raise AddressError("version", f"unsupported address version {version}")
    if version in SAVINGS_VERSIONS and version not in active:
        raise AddressError(
            "inactive",
            f"savings address (version {version}) refused: accepted only where savings outputs are active, "
            "when the caller says so (active_versions)",
        )
    program = _to_eight(payload[1:])
    if program is None:
        raise AddressError("padding", "the address has invalid padding")
    if len(program) != 32:
        raise AddressError("length", f"the address program must be 32 bytes, got {len(program)}")
    found = next((n for n in NETWORKS if HRP[n] == hrp), None)
    if found is None:
        raise AddressError("prefix", f"unknown address prefix {hrp!r}")
    if network is not None and found != network:
        raise AddressError("network", f"address is for {found}, expected {network}", expected=network, found=found)
    return ParsedAddress(address=lower, network=found, kind=kind, program=program)


def is_valid_address(text: str, network: str, *, active_versions: Iterable[int] = ()) -> bool:
    """True when ``text`` is a valid address for ``network`` (savings addresses: see ``parse_address``)."""
    try:
        parse_address(text, network, active_versions=active_versions)
    except AddressError:
        return False
    return True


def encode_address(network: str, kind: str, program: bytes) -> str:
    """The address of a 32-byte program (``kind``: ``"p2pqh"``, ``"p2pqms"``, ``"p2slh"``, ``"p2hyb"`` or ``"p2pt"``).

    Hand out a savings kind's address only where savings outputs are active (ADR 0020), and a policy
    tree's only where policy trees are (ADR 0019).
    """
    if network not in HRP:
        raise AddressError("prefix", f"unknown network {network!r}")
    if kind not in VERSIONS:
        raise AddressError("version", f"no addresses for {kind!r}: p2pqh, p2pqms, p2slh, p2hyb or p2pt")
    if len(program) != 32:
        raise AddressError("length", f"the program must be 32 bytes, got {len(program)}")
    hrp = HRP[network]
    data = [VERSIONS[kind]] + _to_five(bytes(program))
    return hrp + "1" + "".join(CHARSET[d] for d in data + _checksum(hrp, data))
