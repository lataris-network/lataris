//! The legal gate, the demo maker's testnet-only lock, and the kill switch (design §1, §5.2).

use std::path::Path;

use ltr_primitives::Network;
use ltr_swap::{Result, SwapError};

/// The demo maker runs only where every coin is worthless: the Lataris genesis must be devnet's
/// or regtest's and `bitcoind` must report `signet` or `regtest`. No flag overrides it.
pub fn demo_guard(lataris_genesis: &[u8; 32], core_chain: &str) -> Result<()> {
    let test_genesis = [Network::Devnet, Network::Regtest]
        .iter()
        .any(|n| ltr_wallet::genesis_hash(*n).as_bytes() == lataris_genesis);
    if !test_genesis {
        return Err(SwapError::Network(
            "the demo maker runs only on the Lataris testnet or regtest".into(),
        ));
    }
    if !matches!(core_chain, "signet" | "regtest") {
        return Err(SwapError::Network(format!(
            "the demo maker runs only on Bitcoin signet or regtest, not {core_chain}"
        )));
    }
    Ok(())
}

/// The demo maker's Ethereum side runs only on Sepolia (11155111) or a local anvil (31337). No
/// flag overrides it; USDT is refused there by the deployment check (main only).
pub fn demo_guard_evm(chain_id: u64) -> Result<()> {
    if matches!(chain_id, 11_155_111 | 31_337) {
        Ok(())
    } else {
        Err(SwapError::Network(format!(
            "the demo maker runs only on Sepolia or a local chain, not chain {chain_id}"
        )))
    }
}

/// Whether the kill switch is on.
pub fn paused(kill_switch: &Path) -> bool {
    kill_switch.exists()
}

/// Turn the kill switch on: no quotes and no new locks; open swaps finish or refund.
pub fn pause(kill_switch: &Path) -> Result<()> {
    std::fs::write(kill_switch, b"paused\n")
        .map_err(|e| SwapError::Config(format!("{}: {e}", kill_switch.display())))
}

/// Turn the kill switch off.
pub fn resume(kill_switch: &Path) -> Result<()> {
    match std::fs::remove_file(kill_switch) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(SwapError::Config(format!("{}: {e}", kill_switch.display()))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn genesis(n: Network) -> [u8; 32] {
        *ltr_wallet::genesis_hash(n).as_bytes()
    }

    #[test]
    fn demo_refuses_main_and_other_bitcoin_networks() {
        assert!(demo_guard(&genesis(Network::Main), "regtest").is_err());
        assert!(demo_guard(&genesis(Network::Devnet), "main").is_err());
        assert!(
            demo_guard(&genesis(Network::Devnet), "test").is_err(),
            "testnet3 is not the demo's"
        );
        assert!(
            demo_guard(&[7; 32], "signet").is_err(),
            "an unknown genesis"
        );
    }

    #[test]
    fn demo_accepts_regtest_and_signet() {
        assert!(demo_guard(&genesis(Network::Regtest), "regtest").is_ok());
        assert!(demo_guard(&genesis(Network::Devnet), "signet").is_ok());
    }

    #[test]
    fn demo_guard_refuses_other_chain_ids() {
        assert!(demo_guard_evm(31_337).is_ok());
        assert!(demo_guard_evm(11_155_111).is_ok());
        assert!(demo_guard_evm(1).is_err(), "main");
        assert!(demo_guard_evm(17_000).is_err(), "another testnet");
    }

    #[test]
    fn kill_switch_file() {
        let dir = tempfile::tempdir().unwrap();
        let k = dir.path().join("PAUSED");
        assert!(!paused(&k));
        pause(&k).unwrap();
        assert!(paused(&k));
        resume(&k).unwrap();
        resume(&k).unwrap();
        assert!(!paused(&k));
    }
}
