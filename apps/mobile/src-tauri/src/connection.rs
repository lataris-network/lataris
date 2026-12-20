//! What the app shows of its connection (Settings, "Network"; docs/ANDROID.md): the peers the light client is
//! connected to, each with its network group and whether it proved the identity pinned for its address ([P2P-16]),
//! how the scan decides blocks, and whether the chain is backed by an authenticated seed (docs/LIGHT.md, "Who it
//! trusts"). Read-only: the page asks, nothing here changes the light client.

use std::collections::BTreeSet;

use ltr_light::{Light, PeerInfo, PinnedSeed, ScanMode, Status, Trust};
use ltr_primitives::BlockHash;
use serde::Serialize;

/// One connected peer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Peer {
    /// `ip:port`.
    pub address: String,
    /// It proved its pinned identity.
    pub authenticated: bool,
    /// Its network group (an IPv4 /16, an IPv6 /32), as the filter cross-check counts them.
    pub group: String,
}

/// How the scan decides blocks now ([`ScanMode`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scan {
    /// From filters that nodes in two network groups agree on.
    Filters,
    /// From whole blocks: too few filter peers for the cross-check.
    Blocks,
    /// Waiting for filter peers.
    WaitingForFilterPeers,
    /// Waiting for the header chain to reach the scan checkpoint.
    WaitingForCheckpoint,
}

impl From<ScanMode> for Scan {
    fn from(m: ScanMode) -> Self {
        match m {
            ScanMode::Filters => Self::Filters,
            ScanMode::Blocks => Self::Blocks,
            ScanMode::WaitingForFilterPeers => Self::WaitingForFilterPeers,
            ScanMode::WaitingForCheckpoint => Self::WaitingForCheckpoint,
        }
    }
}

/// Whether an authenticated seed backs the chain ([`Trust`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// A connected pinned seed proved its identity, and its newest block is on the client's chain.
    Verified,
    /// None: the wallet shows the payments it receives as not yet verified.
    Unverified,
    /// No light client runs (the wallet did not start), so there is nothing to tell.
    NotRunning,
}

impl From<Trust> for State {
    fn from(t: Trust) -> Self {
        match t {
            Trust::Verified => Self::Verified,
            Trust::Unverified => Self::Unverified,
        }
    }
}

/// The connection, as `window.__LATARIS_NETWORK__.connection()` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Connection {
    /// The connected peers, authenticated ones first.
    pub peers: Vec<Peer>,
    /// How blocks are decided.
    pub scan: Scan,
    /// `verified` or `unverified`.
    pub state: State,
    /// The highest block an authenticated seed has shown on the client's chain: a received payment at or below it
    /// is verified, one above it is not yet.
    pub verified_height: Option<u32>,
    /// The client's header tip.
    pub tip: Option<u32>,
    /// How many seed servers this build pins on its network, counted by identity (a name and an address of one
    /// server are one; 0: none can be authenticated).
    pub pinned_seeds: usize,
    /// The wallet's last block is the light client's block at that height (true while the wallet has none): a
    /// payment recorded on a branch the header chain has left is not verified, whatever its height, until the
    /// wallet rolls back.
    pub wallet_on_chain: bool,
    /// Why there is no light client to ask (the wallet did not start), if there is none.
    pub error: Option<String>,
}

/// Seed servers among `pinned`: distinct identities.
pub fn servers(pinned: &[PinnedSeed]) -> usize {
    pinned
        .iter()
        .map(|p| p.fingerprint)
        .collect::<BTreeSet<_>>()
        .len()
}

/// Whether the wallet's last block `tip` is the block `hash_at` its height of the light client's chain.
pub fn on_chain(
    tip: Option<(u32, BlockHash)>,
    hash_at: impl FnOnce(u32) -> Option<BlockHash>,
) -> bool {
    tip.is_none_or(|(height, hash)| hash_at(height) == Some(hash))
}

/// The connection from the light client's `status` and `peers`, with `pinned_seeds` seed servers pinned.
pub fn of(
    status: &Status,
    peers: &[PeerInfo],
    pinned_seeds: usize,
    wallet_on_chain: bool,
) -> Connection {
    let mut list: Vec<Peer> = peers
        .iter()
        .map(|p| Peer {
            address: p.addr.to_string(),
            authenticated: p.authenticated,
            group: p.group.clone(),
        })
        .collect();
    list.sort_by(|a, b| {
        b.authenticated
            .cmp(&a.authenticated)
            .then_with(|| a.address.cmp(&b.address))
    });
    Connection {
        peers: list,
        scan: status.scan.into(),
        state: status.trust.into(),
        verified_height: status.verified_height,
        tip: status.tip.map(|t| t.height),
        pinned_seeds,
        wallet_on_chain,
        error: status.error.clone(),
    }
}

/// The connection of `light` now, for the wallet whose last block is `wallet_tip`. The state, the verified height,
/// the peers and whether the wallet's block is on the chain come from one query of the engine, so they are of one
/// moment (a reorganisation between two reads cannot pair a payment with another moment's verified height). A
/// client that does not answer is not verified.
pub fn read(light: &Light, wallet_tip: Option<(u32, BlockHash)>) -> Connection {
    let pinned = servers(&light.config().pinned);
    let moment = light.query(move |e| {
        let follows = on_chain(wallet_tip, |h| e.hash_at(h));
        (e.status(), e.peer_info(), follows)
    });
    match moment {
        Ok((status, peers, follows)) => of(&status, &peers, pinned, follows),
        Err(e) => Connection {
            state: State::Unverified,
            verified_height: None,
            error: Some(e.to_string()),
            ..of(&light.status(), &[], pinned, false)
        },
    }
}

/// The answer when no light client runs (`why`: the wallet did not start), on a build that pins `pinned_seeds`
/// seed servers on its network.
pub fn none(why: &str, pinned_seeds: usize) -> Connection {
    Connection {
        peers: Vec::new(),
        scan: Scan::WaitingForFilterPeers,
        state: State::NotRunning,
        verified_height: None,
        tip: None,
        pinned_seeds,
        wallet_on_chain: false,
        error: Some(why.to_owned()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn peer(addr: &str, authenticated: bool) -> PeerInfo {
        let addr = addr.parse().unwrap();
        PeerInfo {
            addr,
            authenticated,
            pinned: authenticated,
            group: ltr_light::addrbook::netgroup_name(&addr),
            filters: true,
            best: 10,
        }
    }

    #[test]
    fn the_page_is_told_the_peers_the_scan_and_whether_a_seed_backs_the_chain() {
        let status = Status {
            scan: ScanMode::Blocks,
            trust: Trust::Verified,
            verified_height: Some(9),
            ..Status::default()
        };
        let c = of(
            &status,
            &[
                peer("203.0.113.9:47333", false),
                peer("169.58.90.29:47333", true),
            ],
            1,
            true,
        );
        assert_eq!(
            c.peers[0].address, "169.58.90.29:47333",
            "authenticated first"
        );
        assert!(c.peers[0].authenticated && !c.peers[1].authenticated);
        assert_eq!(c.peers[0].group, "169.58.0.0/16");
        let json = serde_json::to_value(&c).unwrap();
        assert_eq!(json["scan"], "blocks");
        assert_eq!(json["state"], "verified");
        assert_eq!(json["verified_height"], 9);
        assert_eq!(json["pinned_seeds"], 1);
        assert_eq!(json["peers"][0]["authenticated"], true);

        let c = of(&Status::default(), &[], 0, true);
        let json = serde_json::to_value(&c).unwrap();
        assert_eq!(json["state"], "unverified");
        assert_eq!(json["scan"], "filters");
        assert_eq!(json["verified_height"], serde_json::Value::Null);
        assert_eq!(json["wallet_on_chain"], true);
    }

    #[test]
    fn a_light_client_that_is_not_running_is_not_mistaken_for_a_build_without_seeds() {
        // The wallet did not start: no answer about the chain, which says nothing about the seeds this build pins.
        let c = none("no room", 1);
        let json = serde_json::to_value(&c).unwrap();
        assert_eq!(json["state"], "not_running");
        assert_eq!(json["pinned_seeds"], 1);
        assert_eq!(json["error"], "no room");
        assert_eq!(json["wallet_on_chain"], false);
    }

    #[test]
    fn a_light_client_that_does_not_answer_reads_unverified() {
        // Status, peers and the wallet's block are read in one query of the engine, so they are of one moment;
        // a client that does not answer is not verified, whatever its last published status said.
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ltr_light::LightConfig::new(ltr_primitives::Network::Regtest, dir.path());
        cfg.connect = vec!["127.0.0.1:9".parse().unwrap()];
        let light = Light::start(cfg).unwrap();
        let c = read(&light, None);
        assert_eq!(c.error, None);
        assert!(c.wallet_on_chain, "no wallet block yet");
        light.shutdown();
        let c = read(&light, None);
        assert_eq!(c.state, State::Unverified);
        assert_eq!(c.verified_height, None);
        assert!(
            !c.wallet_on_chain,
            "no answer: nothing is known to be on the chain"
        );
        assert!(c.error.is_some());
    }

    #[test]
    fn pinned_seeds_counts_servers_not_entries() {
        // Main pins one server by its name and its fixed address: one seed.
        let fp = [7u8; 32];
        let pins = [
            PinnedSeed::new("seed1.lataris.com", fp),
            PinnedSeed::new("169.58.90.29:47333", fp),
        ];
        assert_eq!(servers(&pins), 1);
        assert_eq!(
            servers(&[PinnedSeed::new("a", fp), PinnedSeed::new("b", [8; 32])]),
            2
        );
        assert_eq!(servers(&[]), 0);
        assert_eq!(
            servers(&ltr_light::pins::pinned_seeds(
                ltr_primitives::Network::Main
            )),
            1
        );
    }

    #[test]
    fn payments_are_verified_only_while_the_wallet_is_on_the_light_client_s_chain() {
        // A payment recorded on a branch the header chain has left must not read as verified by its height alone
        // until the wallet rolls back: the wallet's last block must be the light client's block at that height.
        let ours = BlockHash(ltr_crypto::Hash256::from_bytes([1; 32]));
        let other = BlockHash(ltr_crypto::Hash256::from_bytes([2; 32]));
        let chain = |h: u32| (h == 10).then_some(ours);
        assert!(
            on_chain(None, chain),
            "no wallet block yet: nothing recorded on another branch"
        );
        assert!(on_chain(Some((10, ours)), chain));
        assert!(
            !on_chain(Some((10, other)), chain),
            "a branch the chain left"
        );
        assert!(
            !on_chain(Some((11, ours)), chain),
            "above the light client's chain"
        );
        let status = Status {
            trust: Trust::Verified,
            verified_height: Some(10),
            ..Status::default()
        };
        assert_eq!(
            serde_json::to_value(of(&status, &[], 1, false)).unwrap()["wallet_on_chain"],
            false
        );
    }
}
