//! Networks, their address prefixes ([ADDR-1]) and the services' default ports (docs/RPC.md,
//! docs/WALLET.md). The values come from `ltr-primitives`, the node's own definitions.

pub use ltr_primitives::Network;

/// Every network.
pub const NETWORKS: [Network; 3] = Network::ALL;

/// The address human-readable part of `network`: `lt`, `tlt` or `rlt`.
pub const fn hrp(network: Network) -> &'static str {
    network.hrp()
}

/// The node's default JSON-RPC port.
pub const fn default_rpc_port(network: Network) -> u16 {
    network.default_rpc_port()
}

/// `ltr-walletd`'s default port: the node's RPC port plus two (docs/WALLET.md).
pub const fn default_wallet_port(network: Network) -> u16 {
    network.default_rpc_port() + 2
}

/// Target seconds between blocks (SPEC §6.1).
pub const fn target_spacing(network: Network) -> u64 {
    match network {
        Network::Main => 60,
        Network::Devnet => 30,
        Network::Regtest => 600,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_prefixes_match_the_other_sdks() {
        // packages/sdk/src/network.ts and packages/sdk-python/lataris_sdk/network.py
        let rpc: Vec<u16> = NETWORKS.iter().map(|n| default_rpc_port(*n)).collect();
        let wallet: Vec<u16> = NETWORKS.iter().map(|n| default_wallet_port(*n)).collect();
        let hrps: Vec<&str> = NETWORKS.iter().map(|n| hrp(*n)).collect();
        assert_eq!(rpc, [47_332, 47_432, 47_532]);
        assert_eq!(wallet, [47_334, 47_434, 47_534]);
        assert_eq!(hrps, ["lt", "tlt", "rlt"]);
    }
}
