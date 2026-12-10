"""Networks, their address prefixes ([ADDR-1]) and the services' default ports.

Values from ``crates/ltr-primitives/src/network.rs`` and SPEC §6.1.
"""

from __future__ import annotations

NETWORKS = ("main", "devnet", "regtest")

#: Address human-readable parts by network (SPEC [ADDR-1]).
HRP = {"main": "lt", "devnet": "tlt", "regtest": "rlt"}

#: The node's default JSON-RPC port (``Network::default_rpc_port``).
DEFAULT_RPC_PORT = {"main": 47332, "devnet": 47432, "regtest": 47532}

#: ``ltr-walletd``'s default port: the node's RPC port plus two (docs/WALLET.md).
DEFAULT_WALLET_PORT = {name: port + 2 for name, port in DEFAULT_RPC_PORT.items()}

#: Target seconds between blocks (SPEC §6.1).
TARGET_SPACING = {"main": 60, "devnet": 30, "regtest": 600}


def check_network(name: object) -> str:
    """``name`` when it is a network's name; ``ValueError`` otherwise."""
    if not isinstance(name, str) or name not in NETWORKS:
        raise ValueError(f"unknown network {name!r}: one of {', '.join(NETWORKS)}")
    return name
