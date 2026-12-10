"""Every error the SDK raises is a ``LtrError``, one subclass per kind of failure.

The ``reason`` strings are the same as the TypeScript SDK's (``packages/sdk/src/errors.ts``), so the
shared vectors in ``packages/sdk/vectors/wal8.json`` name one reason for both.
"""

from __future__ import annotations

from typing import Optional


class LtrError(Exception):
    """The base class of every error the SDK raises."""


class AmountError(LtrError, ValueError):
    """An amount the services would refuse. ``reason``: type, syntax, precision, range or zero."""

    def __init__(self, reason: str, message: str) -> None:
        super().__init__(message)
        self.reason = reason


class AddressError(LtrError, ValueError):
    """An invalid address ([ADDR-1]). ``reason``: encoding, case, variant, checksum, version,
    inactive (a savings address the caller did not say is active, ADR 0020), padding, length, prefix
    or network."""

    def __init__(self, reason: str, message: str, expected: Optional[str] = None, found: Optional[str] = None) -> None:
        super().__init__(message)
        self.reason = reason
        self.expected = expected
        self.found = found


class TextError(LtrError, ValueError):
    """A label or message the services would refuse ([WAL-8]). ``reason``: length or characters."""

    def __init__(self, reason: str, field: str, message: str) -> None:
        super().__init__(message)
        self.reason = reason
        self.field = field


class PaymentUriError(LtrError, ValueError):
    """A ``lataris:`` link the wallets refuse ([WAL-8]). ``reason``: scheme, length, address,
    parameter, required, duplicate, encoding, amount or text. ``key`` names the parameter."""

    def __init__(self, reason: str, message: str, key: Optional[str] = None) -> None:
        super().__init__(message)
        self.reason = reason
        self.key = key


class CredentialsError(LtrError):
    """A cookie file that is missing or does not hold one ``user:password`` line."""


class TransportError(LtrError):
    """The service could not be reached, or did not answer in time (``timed_out``)."""

    def __init__(self, url: str, message: str, timed_out: bool = False) -> None:
        super().__init__(message)
        self.url = url
        self.timed_out = timed_out


class HttpError(LtrError):
    """An HTTP status other than 200. ``body`` holds the start of the answer."""

    def __init__(self, status: int, message: str, body: str = "") -> None:
        super().__init__(message)
        self.status = status
        self.body = body


class AuthError(HttpError):
    """401: the credentials were refused (after re-reading the cookie once, when it is a file)."""


class ResponseError(LtrError):
    """An answer that is not a well-formed JSON-RPC response, or whose amounts disagree."""


class RpcError(LtrError):
    """A JSON-RPC error answer: ``code`` and ``message`` as the service sent them (docs/RPC.md,
    docs/WALLET.md). Subclasses name the wallet codes a caller usually handles."""

    def __init__(self, code: int, message: str, method: str = "") -> None:
        super().__init__(f"{method}: {message} ({code})" if method else f"{message} ({code})")
        self.code = code
        self.rpc_message = message
        self.method = method


class InsufficientFundsError(RpcError):
    """-6: the wallet does not hold enough to pay this."""


class WalletLockedError(RpcError):
    """-13: the wallet must be unlocked first."""


class WrongPasswordError(RpcError):
    """-14: wrong wallet password."""


class NoWalletError(RpcError):
    """-18: the wallet service has no wallet loaded."""


class FeeCapError(RpcError):
    """-50: the fee is above the wallet's fee cap (a Lataris code, docs/WALLET.md)."""


class UneconomicOutputError(RpcError):
    """-51: an output is worth less than spending it would cost (a Lataris code)."""


_BY_CODE = {
    -6: InsufficientFundsError,
    -13: WalletLockedError,
    -14: WrongPasswordError,
    -18: NoWalletError,
    -50: FeeCapError,
    -51: UneconomicOutputError,
}


def rpc_error(code: int, message: str, method: str = "") -> RpcError:
    """The ``RpcError`` (or subclass) for a JSON-RPC error."""
    return _BY_CODE.get(code, RpcError)(code, message, method)
