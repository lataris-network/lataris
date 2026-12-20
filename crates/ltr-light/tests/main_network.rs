//! The light client on the main network (docs/LIGHT.md, "The main network"): what it starts from at launch and
//! what keeps its files and its keys apart from the testnet's. The Android app runs on main by default.
//!
//! No peer is needed: every test starts the client with no seed and no address.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use ltr_consensus::params::params;
use ltr_consensus::pow::U256;
use ltr_consensus::seed::SeedTracker;
use ltr_light::headers::HeaderChain;
use ltr_light::{Light, LightConfig, powcheck::Verification};
use ltr_primitives::Network;

/// The launch block's hash (docs/GENESIS.md).
const MAIN_GENESIS: &str = "75f5b57a0d93c2923dcaae0871db05f7d66de283978a38fb13a77ddd51df3278";

#[test]
fn main_connects_through_the_three_dns_seeds_on_its_own_port() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = LightConfig::new(Network::Main, dir.path());
    assert_eq!(
        cfg.dns_seeds,
        [
            "seed1.lataris.com",
            "seed2.lataris.com",
            "seed3.lataris.com"
        ]
    );
    // The seed server's own address on main's port, compiled into ltr-p2p.
    assert_eq!(cfg.fixed_seeds, ltr_p2p::seeds::fixed_seeds(Network::Main));
    assert!(cfg.fixed_seeds.iter().any(|a| a.port() == 47_333));
    assert!(cfg.connect.is_empty() && cfg.addnode.is_empty());
    // A node dials a seed's answer on the network's own P2P port.
    assert_eq!(cfg.network.default_p2p_port(), 47_333);
    assert_ne!(cfg.network.magic(), Network::Devnet.magic());
    assert_eq!(cfg.min_filter_peers, 2);
}

/// The release check of main's pinned seeds (docs/LIGHT.md, "Who it trusts"): an app released with
/// none authenticates no node on main. Run before an Android release (release-android.yml):
/// `cargo test -p ltr-light --test main_network -- --ignored main_pins_at_least_one_seed`. It fails
/// until `MAIN_PINNED_SEEDS` in `crates/ltr-light/src/pins.rs` holds the seed's fingerprint.
#[test]
#[ignore = "release check: fails while main pins no seed (crates/ltr-light/src/pins.rs)"]
fn main_pins_at_least_one_seed() {
    // covers: [P2P-16]
    let entries = ltr_light::pins::pinned_seed_entries(Network::Main);
    assert!(
        !entries.is_empty(),
        "MAIN_PINNED_SEEDS in crates/ltr-light/src/pins.rs is empty: put the seed's p2p_fingerprint \
         (getnetworkinfo on the seed's main node) there before releasing the Android apps"
    );
    let dir = tempfile::tempdir().unwrap();
    let cfg = LightConfig::new(Network::Main, dir.path());
    assert_eq!(cfg.pinned.len(), entries.len(), "every entry parses");
    // At least one pin by address, so the seed is authenticated even when DNS fails (the fixed seed).
    let port = Network::Main.default_p2p_port();
    assert!(
        cfg.pinned
            .iter()
            .filter_map(|p| p.literal(port))
            .any(|a| cfg.fixed_seeds.contains(&a)),
        "pin the fixed seed's address too: {:?}",
        cfg.fixed_seeds
    );
}

#[test]
fn main_and_the_testnet_take_their_own_pinned_seeds() {
    // covers: [P2P-16]
    let dir = tempfile::tempdir().unwrap();
    for net in [Network::Main, Network::Devnet, Network::Regtest] {
        let cfg = LightConfig::new(net, dir.path());
        assert_eq!(cfg.pinned, ltr_light::pins::pinned_seeds(net), "{net:?}");
    }
    assert_eq!(
        LightConfig::new(Network::Regtest, dir.path()).pinned.len(),
        0
    );
}

#[test]
fn main_has_no_checkpoint_and_the_minimum_chain_work_of_block_2500() {
    let p = params(Network::Main);
    assert_eq!(p.light_checkpoint, None, "only genesis");
    // The chain work of block 2,500 (docs/LAUNCH.md, step 10).
    assert_eq!(p.minimum_chain_work, U256::from(818_247_582u64));
    let dir = tempfile::tempdir().unwrap();
    let cfg = LightConfig::new(Network::Main, dir.path());
    assert_eq!(cfg.min_chain_work, p.minimum_chain_work);
    // Without a checkpoint nothing is stale: the chain from genesis is verified by its window and samples.
    let chain = HeaderChain::open(dir.path(), Network::Main).unwrap();
    assert_eq!(chain.verification(2_000_000_000), Verification::Verified);
}

#[test]
fn the_header_chain_of_main_starts_at_the_launch_block() {
    let dir = tempfile::tempdir().unwrap();
    let chain = HeaderChain::open(dir.path(), Network::Main).unwrap();
    assert_eq!(chain.tip().height, 0);
    assert_eq!(chain.tip().hash.to_string(), MAIN_GENESIS);
    assert_eq!(
        chain.params().genesis_hash,
        params(Network::Main).genesis_hash
    );
    assert_ne!(
        params(Network::Main).genesis_hash,
        params(Network::Devnet).genesis_hash
    );
}

#[test]
fn main_checks_proof_of_work_under_its_own_key_schedule() {
    // [POW-2]: a key about every 2.8 days on main (4,096 blocks, a lag of 128), not the testnet's 2,048 and 64.
    let main = params(Network::Main);
    let test = params(Network::Devnet);
    assert_eq!((main.randomx_epoch, main.randomx_lag), (4_096, 128));
    assert_ne!(
        (main.randomx_epoch, main.randomx_lag),
        (test.randomx_epoch, test.randomx_lag)
    );
    // Genesis keys the first epoch and its lag; the block after that is keyed by the block of height 4,096.
    assert_eq!(main.seed_height(1), 0);
    assert_eq!(main.seed_height(4_096 + 128), 0);
    assert_eq!(main.seed_height(4_096 + 128 + 1), 4_096);
    assert_eq!(test.seed_height(2_048 + 64 + 1), 2_048);
    assert_ne!(main.seed_height(2_048 + 64 + 1), 2_048);
    // The walk of a new header chain keys with the launch block until the first change.
    let walk = SeedTracker::new(main);
    assert_eq!(walk.key_for(1), Some(main.genesis_hash));
    assert_eq!(walk.key_for(4_096 + 128), Some(main.genesis_hash));
}

#[test]
fn the_files_of_one_network_are_never_opened_as_another() {
    let dir = tempfile::tempdir().unwrap();
    drop(HeaderChain::open(dir.path(), Network::Main).unwrap());
    assert!(HeaderChain::open(dir.path(), Network::Devnet).is_err());
    let other = tempfile::tempdir().unwrap();
    drop(HeaderChain::open(other.path(), Network::Devnet).unwrap());
    assert!(HeaderChain::open(other.path(), Network::Main).is_err());
}

#[test]
fn a_light_client_on_main_starts_at_the_launch_block_and_names_main() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = LightConfig::new(Network::Main, dir.path());
    cfg.dns_seeds.clear();
    cfg.fixed_seeds.clear();
    let light = Light::start(cfg).unwrap();
    let status = light.status();
    let tip = status.tip.expect("the launch block is the tip");
    assert_eq!(tip.height, 0);
    assert_eq!(tip.hash.to_string(), MAIN_GENESIS);
    assert_eq!(status.verification, Verification::Verified);
    assert_eq!(light.config().network, Network::Main);
    light.shutdown();
}
