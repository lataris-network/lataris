"""Lataris SDK for Python: addresses, ``lataris:`` payment links, exact amounts, and a JSON-RPC client
for ``latarisd`` and ``ltr-walletd``. Pure Python 3, standard library only.

Lataris is pre-launch and unaudited; so is this SDK. Do not secure real value with it.
"""

from .address import ParsedAddress, encode_address, is_valid_address, parse_address
from .amount import (
    DUST_LIMIT,
    MAX_MONEY,
    UNITS_PER_LTR,
    format_ltr,
    format_ltr_fixed,
    parse_ltr,
    read_amount,
    to_positive_units,
    to_units,
)
from .clients import NodeClient, SpendOptions, WalletClient, block_work, target_from_compact
from .errors import (
    AddressError,
    AmountError,
    AuthError,
    CredentialsError,
    FeeCapError,
    HttpError,
    InsufficientFundsError,
    LtrError,
    NoWalletError,
    PaymentUriError,
    ResponseError,
    RpcError,
    TextError,
    TransportError,
    UneconomicOutputError,
    WalletLockedError,
    WrongPasswordError,
)
from .network import DEFAULT_RPC_PORT, DEFAULT_WALLET_PORT, HRP, NETWORKS, TARGET_SPACING
from .rpc import (
    Credentials,
    JsonRpcClient,
    cookie_auth,
    node_client,
    node_cookie_path,
    parse_cookie,
    read_cookie,
    wallet_client,
    wallet_cookie_path,
)
from .uri import PaymentRequest, check_text, format_payment_uri, is_payment_uri, parse_payment_uri

__version__ = "0.1.0"

__all__ = [name for name in dir() if not name.startswith("_")]
