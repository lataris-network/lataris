"""Typed helpers over ``JsonRpcClient`` for the calls an integrator uses most, and chain-work
arithmetic for judging how hard a payment is to undo (ADR 0014, docs/EXCHANGES.md).

Every other method is one ``call(method, params)`` away; docs/RPC.md and docs/WALLET.md list them.
"""

from __future__ import annotations

from dataclasses import dataclass
from fractions import Fraction
from typing import Any, Dict, Iterable, List, Mapping, Optional, Sequence, Tuple

from .address import parse_address
from .amount import AmountInput, format_ltr, read_amount, to_positive_units, to_units
from .errors import ResponseError
from .rpc import JsonRpcClient


def target_from_compact(bits: int) -> int:
    """The target of a compact ``bits`` value ([BLK-1]). ``ValueError`` for a
    negative, zero or overflowing encoding."""
    size, word = bits >> 24, bits & 0x007FFFFF
    if size <= 3:
        target = word >> (8 * (3 - size))
    else:
        target = word << (8 * (size - 3))
    if word and bits & 0x00800000:
        raise ValueError("negative compact target")
    if word and (size > 34 or (word > 0xFF and size > 33) or (word > 0xFFFF and size > 32)):
        raise ValueError("overflowing compact target")
    if target == 0 or target >= 1 << 256:
        raise ValueError("compact target out of range")
    return target


def block_work(bits: int) -> int:
    """The work of one block, ``floor(2^256 / (target + 1))`` ([CHAIN-1]): the expected number of
    header hashes it took."""
    return (1 << 256) // (target_from_compact(bits) + 1)


class NodeClient:
    """``latarisd``'s API (docs/RPC.md). Parameters are positional."""

    def __init__(self, rpc: JsonRpcClient) -> None:
        self.rpc = rpc

    def call(self, method: str, *params: Any) -> Any:
        return self.rpc.call(method, list(params))

    def get_blockchain_info(self) -> Dict[str, Any]:
        return self.call("getblockchaininfo")

    def get_block_count(self) -> int:
        return self.call("getblockcount")

    def get_best_block_hash(self) -> str:
        return self.call("getbestblockhash")

    def get_block_hash(self, height: int) -> str:
        return self.call("getblockhash", height)

    def get_block_header(self, block_hash: str) -> Dict[str, Any]:
        return self.call("getblockheader", block_hash, True)

    def get_block(self, block_hash: str, verbosity: int = 1) -> Any:
        return self.call("getblock", block_hash, verbosity)

    def get_raw_transaction(self, txid: str, verbose: bool = False, block_hash: Optional[str] = None) -> Any:
        return self.call("getrawtransaction", txid, verbose, *([block_hash] if block_hash else []))

    def send_raw_transaction(self, hex_tx: str) -> str:
        return self.call("sendrawtransaction", hex_tx)

    def estimate_smart_fee(self, conf_target: int) -> Dict[str, Any]:
        return self.call("estimatesmartfee", conf_target)

    def get_health(self) -> Dict[str, Any]:
        return self.call("gethealth")

    def validate_address(self, address: str) -> Dict[str, Any]:
        return self.call("validateaddress", address)

    # Chain work ------------------------------------------------------------------------------

    def chainwork(self, block_hash: str) -> int:
        """The cumulative work of the chain up to and including ``block_hash``."""
        return _hex_int(self.get_block_header(block_hash), "chainwork")

    def work_on_top(self, block_hash: str) -> int:
        """The work an attacker would have to redo to remove ``block_hash`` from the active chain:
        ``chainwork(tip) - chainwork(parent of block_hash)`` (ADR 0014), in expected header hashes.

        0 when the block is not in the active chain (``confirmations`` -1), also when a
        reorganisation removes it while this runs: the block must be the active block at its height
        while the tip that was read is still the best block, or the answer is 0. 0 also when the node's
        chain keeps moving under three attempts; ask again. Not detected: a chain that switches away
        and back to the same tip between two reads of one attempt."""
        for _ in range(3):
            tip_hash = self.get_best_block_hash()
            header = self.get_block_header(block_hash)
            if not isinstance(header.get("confirmations"), int) or header["confirmations"] < 1:
                return 0
            tip = self.get_block_header(tip_hash)
            height, tip_height = header.get("height"), tip.get("height")
            if not isinstance(height, int) or not isinstance(tip_height, int):
                raise ResponseError("height missing from the answer")
            on_chain = height <= tip_height and self.get_block_hash(height) == block_hash
            if self.get_best_block_hash() != tip_hash:
                continue  # the chain moved while we read it: read again
            if not on_chain:
                return 0
            parent = header.get("previousblockhash")
            parent_work = self.chainwork(parent) if isinstance(parent, str) else 0
            return _hex_int(tip, "chainwork") - parent_work
        return 0

    def work_rate(self, window: int = 1_440) -> Optional[Fraction]:
        """The active chain's recent work per second, over its last ``window`` blocks (default one day
        of one-minute blocks): ``(chainwork(tip) - chainwork(tip - window)) / (MTP(tip) - MTP(tip -
        window))``. The time span uses each end's median time past ([BLK-7], ``mediantime``), not the
        blocks' own times: a block's time may be up to 7,200 s ahead of the clock ([BLK-8]), and the
        tip's miner could otherwise stretch the span and lower the rate (raising
        ``seconds_of_work_on_top``). Whoever mines most of the last 11 blocks can still move the
        median. ``None`` when the window holds no time (a chain shorter than two blocks, or equal
        medians)."""
        height = self.get_block_count()
        start = max(0, height - window)
        if height == start:
            return None
        tip = self.get_block_header(self.get_block_hash(height))
        first = self.get_block_header(self.get_block_hash(start))
        seconds = _int(tip, "mediantime") - _int(first, "mediantime")
        if seconds <= 0:
            return None
        return Fraction(_hex_int(tip, "chainwork") - _hex_int(first, "chainwork"), seconds)

    def seconds_of_work_on_top(self, block_hash: str, window: int = 1_440) -> Optional[Fraction]:
        """``work_on_top`` expressed as seconds of the network's recent work rate: how long the whole
        network, at its recent pace, would need to redo it. An attacker with more hash power than the
        network needs less. The figure is relative to the network's own pace: when hash rate leaves
        and difficulty follows it ([DIFF-1]), it does not fall, so compare ``work_on_top`` with an
        absolute floor as well (docs/EXCHANGES.md). ``None`` when the rate is unknown."""
        rate = self.work_rate(window)
        if not rate:
            return None
        return Fraction(self.work_on_top(block_hash)) / rate


def _int(obj: Mapping[str, Any], key: str) -> int:
    value = obj.get(key)
    if not isinstance(value, int) or isinstance(value, bool):
        raise ResponseError(f"{key} missing from the answer")
    return value


def _hex_int(obj: Mapping[str, Any], key: str) -> int:
    value = obj.get(key)
    if not isinstance(value, str):
        raise ResponseError(f"{key} missing from the answer")
    try:
        return int(value, 16)
    except ValueError as e:
        raise ResponseError(f"{key} is not hex") from e


@dataclass(frozen=True)
class SpendOptions:
    """The spending options of ``send``, ``sendmany`` and ``createpslt`` (docs/WALLET.md)."""

    inputs: Sequence[str] = ()
    add_inputs: Optional[bool] = None
    allow_uneconomic: bool = False
    allow_high_fee: bool = False
    max_fee_rate: Optional[int] = None
    #: The highest fee for this payment, units or a decimal string of LTR.
    max_fee: Optional[AmountInput] = None

    def named(self) -> Dict[str, Any]:
        out: Dict[str, Any] = {}
        if self.inputs:
            out["inputs"] = list(self.inputs)
        if self.add_inputs is not None:
            out["add_inputs"] = self.add_inputs
        if self.allow_uneconomic:
            out["allow_uneconomic"] = True
        if self.allow_high_fee:
            out["allow_high_fee"] = True
        if self.max_fee_rate is not None:
            out["max_fee_rate"] = self.max_fee_rate
        if self.max_fee is not None:
            out["max_fee"] = format_ltr(to_units(self.max_fee))
        return out


class WalletClient:
    """``ltr-walletd``'s API (docs/WALLET.md), with named parameters. Amounts go in as ``int`` units
    or decimal strings of LTR and are sent as decimal strings, never as bare numbers (which the
    service would read as whole LTR)."""

    def __init__(self, rpc: JsonRpcClient, network: str) -> None:
        self.rpc = rpc
        self.network = network

    def call(self, method: str, params: Optional[Mapping[str, Any]] = None) -> Any:
        return self.rpc.call(method, dict(params or {}))

    def get_wallet_info(self) -> Dict[str, Any]:
        return self.call("getwalletinfo")

    def get_balances(self) -> Dict[str, int]:
        """``confirmed``, ``unconfirmed``, ``immature`` and ``total``, in units (both forms checked)."""
        b = self.call("getbalances")
        return {k: read_amount(b, k) for k in ("confirmed", "unconfirmed", "immature", "total")}

    def get_new_address(self, label: Optional[str] = None) -> str:
        return self.call("getnewaddress", {"label": label} if label else {})

    def list_transactions(self, count: int = 100, skip: int = 0) -> List[Dict[str, Any]]:
        return self.call("listtransactions", {"count": count, "skip": skip})

    def get_transaction(self, txid: str) -> Dict[str, Any]:
        return self.call("gettransaction", {"txid": txid})

    def list_unspent(self) -> List[Dict[str, Any]]:
        return self.call("listunspent")

    def estimate_fees(self) -> Dict[str, Any]:
        return self.call("estimatefees")

    def send(
        self, address: str, amount: AmountInput, fee_rate: Optional[int] = None, options: SpendOptions = SpendOptions()
    ) -> Dict[str, Any]:
        """Pay one address. The address is checked for this network first."""
        params: Dict[str, Any] = {
            "address": parse_address(address, self.network).address,
            "amount": format_ltr(to_positive_units(amount)),
        }
        if fee_rate is not None:
            params["fee_rate"] = fee_rate
        params.update(options.named())
        return self.call("send", params)

    def send_many(
        self,
        outputs: Iterable[Tuple[str, AmountInput]],
        fee_rate: Optional[int] = None,
        options: SpendOptions = SpendOptions(),
    ) -> Dict[str, Any]:
        """Pay several addresses in one transaction (``sendmany``). The service takes an object keyed
        by address, so an address may appear once: two payments to one address are refused here
        rather than silently merged or dropped."""
        out: Dict[str, str] = {}
        for address, amount in outputs:
            a = parse_address(address, self.network).address
            if a in out:
                raise ValueError(f"{a} appears twice: sendmany pays each address once; add the amounts")
            out[a] = format_ltr(to_positive_units(amount))
        if not out:
            raise ValueError("no outputs")
        params: Dict[str, Any] = {"outputs": out}
        if fee_rate is not None:
            params["fee_rate"] = fee_rate
        params.update(options.named())
        return self.call("sendmany", params)

    def create_invoice(
        self, amount: AmountInput, label: Optional[str] = None, message: Optional[str] = None, expires_in: Optional[int] = None
    ) -> Dict[str, Any]:
        params: Dict[str, Any] = {"amount": format_ltr(to_positive_units(amount))}
        if label is not None:
            params["label"] = label
        if message is not None:
            params["message"] = message
        if expires_in is not None:
            params["expires_in"] = expires_in
        return self.call("createinvoice", params)

    def get_invoice(self, invoice_id: int) -> Dict[str, Any]:
        return self.call("getinvoice", {"id": invoice_id})
